use std::{
    io::{Read, Write},
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
#[cfg(unix)]
use std::time::Instant;

use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use sqlx::MySqlPool;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::{
    config::AppConfig,
    db,
    error::AppError,
    protocol::SessionMessageDto,
    pty::{
        batcher::{spawn_batcher, BatchInput},
        tmux,
    },
};

const DSR_QUERY: &[u8] = b"\x1b[6n";
const DSR_REPLY: &[u8] = b"\x1b[1;1R";

#[derive(Debug, Clone)]
pub enum SessionEvent {
    Message(SessionMessageDto),
    Closed { status: String },
}

pub enum SessionCommand {
    Write(Vec<u8>),
    /// Balasan kontrol terminal internal saat probe DSR awal atau belum ada klien xterm.
    WriteRaw(Vec<u8>),
    Resize { cols: u16, rows: u16 },
    Close(oneshot::Sender<()>),
    /// Melepas klien PTY tmux saat server restart tanpa mematikan sesi tmux di belakangnya.
    Detach(oneshot::Sender<()>),
    ForceKill,
    NaturalExit,
}

pub struct LiveSession {
    pub id: String,
    pub kind: String,
    pub tmux_name: Option<String>,
    cmd_tx: mpsc::Sender<SessionCommand>,
    batch_tx: mpsc::Sender<BatchInput>,
    events_tx: broadcast::Sender<SessionEvent>,
    closed: Arc<AtomicBool>,
    detaching: Arc<AtomicBool>,
    cleanup_done_rx: watch::Receiver<bool>,
}

impl LiveSession {
    pub async fn spawn_interactive(
        session_id: String,
        binary: &str,
        tmux_name: Option<String>,
        working_dir: &Path,
        db: MySqlPool,
        config: Arc<AppConfig>,
        on_closed: impl FnOnce(String) + Send + 'static,
    ) -> Result<Arc<Self>, AppError> {
        let args = config.agy.default_args.clone();
        Self::spawn_interactive_with_args(
            session_id,
            binary,
            &args,
            tmux_name,
            working_dir,
            None,
            db,
            config,
            on_closed,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn spawn_interactive_with_args(
        session_id: String,
        binary: &str,
        args: &[String],
        tmux_name: Option<String>,
        working_dir: &Path,
        initial_marker: Option<Vec<u8>>,
        db: MySqlPool,
        config: Arc<AppConfig>,
        on_closed: impl FnOnce(String) + Send + 'static,
    ) -> Result<Arc<Self>, AppError> {
        let cmd = build_spawn_command(binary, args, tmux_name.as_deref(), working_dir);
        let live = Self::spawn_with_command(
            session_id,
            "INTERACTIVE".to_string(),
            tmux_name.clone(),
            cmd,
            initial_marker,
            db,
            config,
            move |sid, _exit_code| on_closed(sid),
        )
        .await?;

        #[cfg(all(unix, feature = "tmux"))]
        if let Some(tname) = tmux_name {
            let _ = tokio::task::spawn_blocking(move || {
                tmux::wait_until_session_ready(&tname, Duration::from_secs(2))
            })
            .await;
        }

        Ok(live)
    }

    pub async fn spawn_install(
        session_id: String,
        cmd: CommandBuilder,
        db: MySqlPool,
        config: Arc<AppConfig>,
        on_finished: impl FnOnce(String, Option<i32>) + Send + 'static,
    ) -> Result<Arc<Self>, AppError> {
        Self::spawn_with_command(
            session_id,
            "INSTALL".to_string(),
            None,
            cmd,
            None,
            db,
            config,
            on_finished,
        )
        .await
    }

    #[cfg(all(unix, feature = "tmux"))]
    pub async fn reattach_tmux(
        session_id: String,
        tmux_name: String,
        db: MySqlPool,
        config: Arc<AppConfig>,
        on_closed: impl FnOnce(String) + Send + 'static,
    ) -> Result<Arc<Self>, AppError> {
        Self::reattach_tmux_with_marker(session_id, tmux_name, None, db, config, on_closed).await
    }

    #[cfg(all(unix, feature = "tmux"))]
    pub async fn reattach_tmux_with_marker(
        session_id: String,
        tmux_name: String,
        initial_marker: Option<Vec<u8>>,
        db: MySqlPool,
        config: Arc<AppConfig>,
        on_closed: impl FnOnce(String) + Send + 'static,
    ) -> Result<Arc<Self>, AppError> {
        let cmd = tmux::build_attach_command(&tmux_name);
        Self::spawn_with_command(
            session_id,
            "INTERACTIVE".to_string(),
            Some(tmux_name),
            cmd,
            initial_marker,
            db,
            config,
            move |sid, _exit_code| on_closed(sid),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn spawn_with_command(
        session_id: String,
        kind: String,
        tmux_name: Option<String>,
        cmd: CommandBuilder,
        initial_marker: Option<Vec<u8>>,
        db: MySqlPool,
        config: Arc<AppConfig>,
        on_closed: impl FnOnce(String, Option<i32>) + Send + 'static,
    ) -> Result<Arc<Self>, AppError> {
        let pty_system = native_pty_system();
        let initial_cols = config.pty.initial_cols.clamp(20, 300);
        let initial_rows = config.pty.initial_rows.clamp(5, 120);

        let pair = pty_system
            .openpty(PtySize {
                rows: initial_rows,
                cols: initial_cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| AppError::Internal(format!("Gagal membuka PTY: {e}")))?;

        let child = pair.slave.spawn_command(cmd).map_err(|e| {
            AppError::Internal(format!("Gagal menjalankan proses PTY: {e}"))
        })?;
        drop(pair.slave);

        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| AppError::Internal(format!("Gagal membuka PTY reader: {e}")))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| AppError::Internal(format!("Gagal membuka PTY writer: {e}")))?;

        let (events_tx, _) = broadcast::channel(config.pty.broadcast_capacity.max(32));
        let max_chunk_bytes = (config.server.max_ws_message_bytes / 2).max(1024);

        let batcher = spawn_batcher(
            session_id.clone(),
            db.clone(),
            events_tx.clone(),
            config.pty.flush_interval_ms,
            config.pty.flush_max_bytes,
            max_chunk_bytes,
            config.pty.reader_channel_capacity,
            config.pty.max_history_bytes,
        )
        .await?;

        // Sisipkan penanda pemisah (mis. ESC c + garis resume) lewat penulis tunggal batcher
        // sebelum reader PTY mulai membaca output proses baru.
        if let Some(marker_bytes) = initial_marker {
            if !marker_bytes.is_empty() {
                let _ = batcher.tx.send(BatchInput::Output(marker_bytes)).await;
                let (flush_tx, flush_rx) = oneshot::channel();
                if batcher.tx.send(BatchInput::Flush(flush_tx)).await.is_ok() {
                    let _ = flush_rx.await;
                }
            }
        }

        let (cmd_tx, cmd_rx) = mpsc::channel::<SessionCommand>(128);
        let (actor_done_tx, actor_done_rx) = oneshot::channel::<Option<i32>>();
        let (cleanup_done_tx, cleanup_done_rx) = watch::channel(false);
        let closed = Arc::new(AtomicBool::new(false));
        let detaching = Arc::new(AtomicBool::new(false));

        spawn_pty_reader(
            session_id.clone(),
            reader,
            batcher.tx.clone(),
            batcher.dropped_bytes.clone(),
            events_tx.clone(),
            cmd_tx.clone(),
        );

        spawn_command_actor(
            session_id.clone(),
            tmux_name.clone(),
            pair.master,
            writer,
            child,
            cmd_rx,
            Duration::from_secs(config.agy.close_timeout_secs.max(1)),
            actor_done_tx,
        );

        let batch_tx_cleanup = batcher.tx.clone();
        let closed_cleanup = closed.clone();
        let detaching_cleanup = detaching.clone();
        let sid_cleanup = session_id.clone();

        tokio::spawn(async move {
            let exit_code = actor_done_rx.await.ok().flatten();
            closed_cleanup.store(true, Ordering::Release);

            if detaching_cleanup.load(Ordering::Acquire) {
                // Server restart dengan sesi tmux: flush batcher tanpa menandai sesi CLOSED di DB.
                let (flush_done_tx, flush_done_rx) = oneshot::channel();
                if batch_tx_cleanup
                    .send(BatchInput::Flush(flush_done_tx))
                    .await
                    .is_ok()
                {
                    let _ = flush_done_rx.await;
                }
            } else {
                if let Err(err) =
                    db::sessions::update_status(&db, &sid_cleanup, "CLOSED", true).await
                {
                    tracing::error!(
                        session_id = %sid_cleanup,
                        error = %err,
                        "Gagal memperbarui status sesi menjadi CLOSED"
                    );
                }

                let (flush_done_tx, flush_done_rx) = oneshot::channel();
                if batch_tx_cleanup
                    .send(BatchInput::CloseAndFlush {
                        status: "CLOSED".to_string(),
                        done: flush_done_tx,
                    })
                    .await
                    .is_ok()
                {
                    let _ = flush_done_rx.await;
                }
            }

            on_closed(sid_cleanup, exit_code);
            let _ = cleanup_done_tx.send(true);
        });

        Ok(Arc::new(Self {
            id: session_id,
            kind,
            tmux_name,
            cmd_tx,
            batch_tx: batcher.tx,
            events_tx,
            closed,
            detaching,
            cleanup_done_rx,
        }))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SessionEvent> {
        self.events_tx.subscribe()
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub async fn send_input(&self, data: String) -> Result<(), AppError> {
        if self.is_closed() {
            return Err(AppError::BadRequest("Sesi sudah ditutup".into()));
        }
        if data.is_empty() {
            return Ok(());
        }

        let _ = self
            .batch_tx
            .send(BatchInput::Input(data.as_bytes().to_vec()))
            .await;

        #[cfg(windows)]
        let wire_bytes = data.replace("\r\n", "\r").replace('\n', "\r").into_bytes();
        #[cfg(not(windows))]
        let wire_bytes = data.into_bytes();

        self.cmd_tx
            .send(SessionCommand::Write(wire_bytes))
            .await
            .map_err(|_| AppError::BadRequest("Sesi sudah tidak aktif".into()))
    }

    pub async fn resize(&self, cols: u16, rows: u16) -> Result<(), AppError> {
        if self.is_closed() {
            return Ok(());
        }
        let _ = self.cmd_tx.send(SessionCommand::Resize { cols, rows }).await;
        Ok(())
    }

    pub async fn flush(&self) {
        let (tx, rx) = oneshot::channel();
        if self.batch_tx.send(BatchInput::Flush(tx)).await.is_ok() {
            let _ = rx.await;
        }
    }

    /// Penutupan eksplisit oleh user: menghentikan proses/sesi tmux, memperbarui DB ke CLOSED,
    /// dan memastikan batcher menyelesaikan flush terakhir sebelum kembali ke pemanggil.
    pub async fn close(&self) {
        if !self.is_closed() {
            let (done_tx, done_rx) = oneshot::channel();
            if self.cmd_tx.send(SessionCommand::Close(done_tx)).await.is_ok() {
                let _ = done_rx.await;
            }
        }
        let mut rx = self.cleanup_done_rx.clone();
        if !*rx.borrow() {
            let _ = tokio::time::timeout(Duration::from_secs(5), async {
                let _ = rx.wait_for(|done| *done).await;
            })
            .await;
        }
    }

    /// Graceful shutdown server: flush batcher terlebih dahulu, lalu lepas klien PTY.
    /// Jika sesi memakai tmux, sesi tmux dibiarkan tetap hidup dan status DB tetap OPEN
    /// agar bisa di-reattach saat server hidup kembali.
    pub async fn detach_for_shutdown(&self) {
        if self.is_closed() {
            return;
        }
        self.flush().await;
        if self.tmux_name.is_some() {
            self.detaching.store(true, Ordering::Release);
            let (done_tx, done_rx) = oneshot::channel();
            if self
                .cmd_tx
                .send(SessionCommand::Detach(done_tx))
                .await
                .is_ok()
            {
                let _ = tokio::time::timeout(Duration::from_secs(2), done_rx).await;
            }
        } else {
            self.detaching.store(true, Ordering::Release);
            let _ = self.cmd_tx.try_send(SessionCommand::ForceKill);
        }
    }
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        if !self.is_closed() && !self.detaching.load(Ordering::Acquire) {
            if self.tmux_name.is_some() {
                self.detaching.store(true, Ordering::Release);
                let (tx, _rx) = oneshot::channel();
                let _ = self.cmd_tx.try_send(SessionCommand::Detach(tx));
            } else {
                let _ = self.cmd_tx.try_send(SessionCommand::ForceKill);
            }
        }
    }
}

fn build_spawn_command(
    binary: &str,
    args: &[String],
    tmux_name: Option<&str>,
    working_dir: &Path,
) -> CommandBuilder {
    #[cfg(all(unix, feature = "tmux"))]
    if let Some(tname) = tmux_name {
        return tmux::build_new_session_command(tname, binary, args, working_dir);
    }

    #[cfg(not(all(unix, feature = "tmux")))]
    let _ = tmux_name;

    let mut cmd = CommandBuilder::new(binary);
    cmd.args(args);
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    if working_dir.exists() {
        cmd.cwd(working_dir);
    }
    cmd
}

fn spawn_pty_reader(
    session_id: String,
    mut reader: Box<dyn Read + Send>,
    batch_tx: mpsc::Sender<BatchInput>,
    dropped_bytes: Arc<AtomicUsize>,
    events_tx: broadcast::Sender<SessionEvent>,
    cmd_tx: mpsc::Sender<SessionCommand>,
) {
    tokio::task::spawn_blocking(move || {
        let mut buf = [0u8; 4096];
        let mut initial_dsr_handled = false;

        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let raw = buf[..n].to_vec();
                    let dsr_hits = count_subslice(&raw, DSR_QUERY);
                    if dsr_hits > 0 && (events_tx.receiver_count() == 0 || !initial_dsr_handled) {
                        initial_dsr_handled = true;
                        for _ in 0..dsr_hits {
                            let _ = cmd_tx.try_send(SessionCommand::WriteRaw(DSR_REPLY.to_vec()));
                        }
                    }

                    let byte_len = raw.len();
                    match batch_tx.try_send(BatchInput::Output(raw)) {
                        Ok(()) => {}
                        Err(mpsc::error::TrySendError::Full(_)) => {
                            dropped_bytes.fetch_add(byte_len, Ordering::Relaxed);
                        }
                        Err(mpsc::error::TrySendError::Closed(_)) => break,
                    }
                }
                Err(err) => {
                    tracing::debug!(session_id = %session_id, error = %err, "PTY reader selesai");
                    break;
                }
            }
        }

        let _ = cmd_tx.try_send(SessionCommand::NaturalExit);
    });
}

#[allow(clippy::too_many_arguments)]
fn spawn_command_actor(
    session_id: String,
    tmux_name: Option<String>,
    master: Box<dyn MasterPty + Send>,
    mut writer: Box<dyn Write + Send>,
    mut child: Box<dyn Child + Send + Sync>,
    mut cmd_rx: mpsc::Receiver<SessionCommand>,
    close_timeout: Duration,
    actor_done_tx: oneshot::Sender<Option<i32>>,
) {
    tokio::task::spawn_blocking(move || {
        let child_pid = child.process_id();
        let mut reply_slot: Option<oneshot::Sender<()>> = None;
        let mut exit_code: Option<i32> = None;

        let rt_handle = tokio::runtime::Handle::current();
        loop {
            match rt_handle.block_on(tokio::time::timeout(
                Duration::from_millis(40),
                cmd_rx.recv(),
            )) {
                Ok(Some(cmd)) => match cmd {
                    SessionCommand::Write(bytes) | SessionCommand::WriteRaw(bytes) => {
                        if let Err(err) = writer.write_all(&bytes).and_then(|_| writer.flush()) {
                            tracing::debug!(session_id = %session_id, error = %err, "Gagal menulis ke PTY");
                            break;
                        }
                    }
                    SessionCommand::Resize { cols, rows } => {
                        let size = PtySize {
                            cols: cols.clamp(20, 300),
                            rows: rows.clamp(5, 120),
                            pixel_width: 0,
                            pixel_height: 0,
                        };
                        if let Err(err) = master.resize(size) {
                            tracing::debug!(session_id = %session_id, error = %err, "Gagal resize PTY");
                        }
                    }
                    SessionCommand::Close(reply) => {
                        if let Some(ref tname) = tmux_name {
                            tmux::kill_session(tname);
                        }
                        terminate_child(&mut child, child_pid, close_timeout);
                        reply_slot = Some(reply);
                        break;
                    }
                    SessionCommand::Detach(reply) => {
                        // Lepas klien tmux (SIGHUP/kill pada proses klien tmux) tanpa mematikan server sesi tmux.
                        let _ = child.kill();
                        let _ = child.wait();
                        reply_slot = Some(reply);
                        break;
                    }
                    SessionCommand::ForceKill => {
                        terminate_child(&mut child, child_pid, Duration::from_millis(200));
                        break;
                    }
                    SessionCommand::NaturalExit => {
                        exit_code = child.wait().ok().map(|s| s.exit_code() as i32);
                        break;
                    }
                },
                Ok(None) => {
                    exit_code = child.wait().ok().map(|s| s.exit_code() as i32);
                    break;
                }
                Err(_) => {
                    // Poll exit status anak agar ConPTY Windows yang menahan EOF setelah proses selesai tetap mendeteksi exit.
                    if let Ok(Some(status)) = child.try_wait() {
                        exit_code = Some(status.exit_code() as i32);
                        // Beri waktu singkat agar sisa byte di pipe PTY sempat terbaca reader sebelum master di-drop.
                        std::thread::sleep(Duration::from_millis(120));
                        break;
                    }
                }
            }
        }

        drop(writer);
        drop(master);

        if let Some(reply) = reply_slot {
            let _ = reply.send(());
        }
        let _ = actor_done_tx.send(exit_code);
    });
}

fn terminate_child(child: &mut Box<dyn Child + Send + Sync>, pid: Option<u32>, timeout: Duration) {
    #[cfg(unix)]
    {
        if let Some(raw_pid) = pid {
            unsafe {
                libc::kill(raw_pid as i32, libc::SIGTERM);
            }
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            unsafe {
                libc::kill(raw_pid as i32, libc::SIGKILL);
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    #[cfg(not(unix))]
    {
        let _ = (pid, timeout);
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn count_subslice(haystack: &[u8], needle: &[u8]) -> usize {
    if needle.is_empty() || haystack.len() < needle.len() {
        return 0;
    }
    haystack.windows(needle.len()).filter(|w| *w == needle).count()
}

#[cfg(test)]
mod tests {
    use super::{count_subslice, DSR_QUERY};

    #[test]
    fn detects_dsr_query_in_raw_bytes() {
        assert_eq!(count_subslice(b"abc\x1b[6ndef\x1b[6n", DSR_QUERY), 2);
        assert_eq!(count_subslice(b"\x1b[32mhi", DSR_QUERY), 0);
    }
}
