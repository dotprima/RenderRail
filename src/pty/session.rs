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
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::{
    config::AppConfig,
    db,
    error::AppError,
    protocol::SessionMessageDto,
    pty::batcher::{spawn_batcher, BatchInput},
};

#[derive(Debug, Clone)]
pub enum SessionEvent {
    Message(SessionMessageDto),
    Closed { status: String },
}

pub enum SessionCommand {
    Write(Vec<u8>),
    /// Balasan kontrol terminal internal (mis. CPR untuk DSR `\x1b[6n`) tanpa dicatat ke riwayat user.
    WriteRaw(Vec<u8>),
    Resize { cols: u16, rows: u16 },
    Close(oneshot::Sender<()>),
    ForceKill,
    NaturalExit,
}

pub struct LiveSession {
    pub id: String,
    pub kind: String,
    cmd_tx: mpsc::Sender<SessionCommand>,
    batch_tx: mpsc::Sender<BatchInput>,
    events_tx: broadcast::Sender<SessionEvent>,
    closed: Arc<AtomicBool>,
}

impl LiveSession {
    pub async fn spawn_interactive(
        session_id: String,
        db: MySqlPool,
        config: Arc<AppConfig>,
        on_closed: impl FnOnce(String) + Send + 'static,
    ) -> Result<Arc<Self>, AppError> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: 30,
                cols: 100,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| AppError::Internal(format!("Gagal membuka PTY: {e}")))?;

        // Spawn langsung binary dari config tanpa shell.
        let mut cmd = CommandBuilder::new(&config.agy.binary);
        cmd.args(&config.agy.interactive_args);
        if Path::new(&config.agy.working_dir).exists() {
            cmd.cwd(&config.agy.working_dir);
        }

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| AppError::Internal(format!("Gagal menjalankan '{}': {e}", config.agy.binary)))?;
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
        // Bagi 8 agar bahkan ekspansi JSON terburuk (\u001b -> 6 byte) tetap muat 1 frame WS.
        let max_chunk_bytes = (config.server.max_ws_message_bytes / 8).max(1024);

        let batcher = spawn_batcher(
            session_id.clone(),
            db.clone(),
            events_tx.clone(),
            config.pty.flush_interval_ms,
            config.pty.flush_max_bytes,
            max_chunk_bytes,
            config.pty.reader_channel_capacity,
        )
        .await?;

        let (cmd_tx, cmd_rx) = mpsc::channel::<SessionCommand>(128);
        let (actor_done_tx, actor_done_rx) = oneshot::channel::<()>();
        let closed = Arc::new(AtomicBool::new(false));

        spawn_pty_reader(
            session_id.clone(),
            reader,
            batcher.tx.clone(),
            batcher.dropped_bytes.clone(),
            cmd_tx.clone(),
        );

        spawn_command_actor(
            session_id.clone(),
            pair.master,
            writer,
            child,
            cmd_rx,
            Duration::from_secs(config.agy.close_timeout_secs.max(1)),
            actor_done_tx,
        );

        let batch_tx_cleanup = batcher.tx.clone();
        let closed_cleanup = closed.clone();
        let sid_cleanup = session_id.clone();

        tokio::spawn(async move {
            let _ = actor_done_rx.await;
            closed_cleanup.store(true, Ordering::Release);

            if let Err(err) = db::sessions::update_status(&db, &sid_cleanup, "CLOSED", true).await {
                tracing::error!(session_id = %sid_cleanup, error = %err, "Gagal memperbarui status sesi menjadi CLOSED");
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

            on_closed(sid_cleanup);
        });

        Ok(Arc::new(Self {
            id: session_id,
            kind: "INTERACTIVE".to_string(),
            cmd_tx,
            batch_tx: batcher.tx,
            events_tx,
            closed,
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

        // Catat input user melalui batcher tunggal sebelum dikirim ke PTY.
        let _ = self.batch_tx.send(BatchInput::Input(data.clone())).await;

        // Di Windows ConPTY, tombol Enter pada PTY adalah '\r'; di Unix PTY ICRNL menerjemahkan '\r' -> '\n'.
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

    pub async fn close(&self) {
        if self.is_closed() {
            return;
        }
        let (done_tx, done_rx) = oneshot::channel();
        if self.cmd_tx.send(SessionCommand::Close(done_tx)).await.is_ok() {
            let _ = done_rx.await;
        }
        // Tunggu sampai batcher menyelesaikan flush terakhir.
        let mut sub = self.events_tx.subscribe();
        if !self.is_closed() {
            let _ = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    match sub.recv().await {
                        Ok(SessionEvent::Closed { .. }) | Err(broadcast::error::RecvError::Closed) => break,
                        _ => {}
                    }
                }
            })
            .await;
        }
    }
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        if !self.is_closed() {
            let _ = self.cmd_tx.try_send(SessionCommand::ForceKill);
        }
    }
}

fn spawn_pty_reader(
    session_id: String,
    mut reader: Box<dyn Read + Send>,
    batch_tx: mpsc::Sender<BatchInput>,
    dropped_bytes: Arc<AtomicUsize>,
    cmd_tx: mpsc::Sender<SessionCommand>,
) {
    tokio::task::spawn_blocking(move || {
        let mut buf = [0u8; 4096];
        let mut utf8_tail: Vec<u8> = Vec::with_capacity(4);

        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let text = decode_utf8_streaming(&mut utf8_tail, &buf[..n]);
                    if text.is_empty() {
                        continue;
                    }
                    // Jawab permintaan posisi kursor (DSR: ESC[6n) agar ConPTY Windows dan CLI TUI tidak macet.
                    let dsr_count = text.matches("\x1b[6n").count();
                    for _ in 0..dsr_count {
                        let _ = cmd_tx.try_send(SessionCommand::WriteRaw(b"\x1b[1;1R".to_vec()));
                    }
                    let byte_len = text.len();
                    match batch_tx.try_send(BatchInput::Output(text)) {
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

        if !utf8_tail.is_empty() {
            let rem = String::from_utf8_lossy(&utf8_tail).into_owned();
            let _ = batch_tx.try_send(BatchInput::Output(rem));
        }

        let _ = cmd_tx.try_send(SessionCommand::NaturalExit);
    });
}

fn spawn_command_actor(
    session_id: String,
    master: Box<dyn MasterPty + Send>,
    mut writer: Box<dyn Write + Send>,
    mut child: Box<dyn Child + Send + Sync>,
    mut cmd_rx: mpsc::Receiver<SessionCommand>,
    close_timeout: Duration,
    actor_done_tx: oneshot::Sender<()>,
) {
    tokio::task::spawn_blocking(move || {
        let child_pid = child.process_id();
        let mut close_reply: Option<oneshot::Sender<()>> = None;

        while let Some(cmd) = cmd_rx.blocking_recv() {
            match cmd {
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
                    terminate_child(&mut child, child_pid, close_timeout);
                    close_reply = Some(reply);
                    break;
                }
                SessionCommand::ForceKill => {
                    terminate_child(&mut child, child_pid, Duration::from_millis(200));
                    break;
                }
                SessionCommand::NaturalExit => {
                    let _ = child.wait();
                    break;
                }
            }
        }

        // Pastikan handle PTY ditutup segera agar thread reader mendapat EOF.
        drop(writer);
        drop(master);

        if let Some(reply) = close_reply {
            let _ = reply.send(());
        }
        let _ = actor_done_tx.send(());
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

fn decode_utf8_streaming(tail: &mut Vec<u8>, chunk: &[u8]) -> String {
    let mut combined = Vec::with_capacity(tail.len() + chunk.len());
    combined.extend_from_slice(tail);
    combined.extend_from_slice(chunk);
    tail.clear();

    let mut out = String::new();
    let mut slice = combined.as_slice();

    while !slice.is_empty() {
        match std::str::from_utf8(slice) {
            Ok(valid) => {
                out.push_str(valid);
                break;
            }
            Err(err) => {
                let valid_len = err.valid_up_to();
                if valid_len > 0 {
                    out.push_str(std::str::from_utf8(&slice[..valid_len]).unwrap_or_default());
                }
                match err.error_len() {
                    Some(bad_len) => {
                        out.push('\u{FFFD}');
                        slice = &slice[valid_len + bad_len..];
                    }
                    None => {
                        // Incomplete multi-byte UTF-8 di ujung chunk; simpan untuk read berikutnya.
                        tail.extend_from_slice(&slice[valid_len..]);
                        break;
                    }
                }
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::decode_utf8_streaming;

    #[test]
    fn decodes_split_multibyte_utf8_across_reads() {
        let full = "cek ✓ selesai".as_bytes();
        let mut tail = Vec::new();
        // Potong tepat di tengah karakter 3-byte '✓' (E2 9C 93).
        let part1 = decode_utf8_streaming(&mut tail, &full[..5]);
        let part2 = decode_utf8_streaming(&mut tail, &full[5..]);
        assert!(tail.is_empty());
        assert_eq!(format!("{part1}{part2}"), "cek ✓ selesai");
    }
}
