use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

use chrono::Utc;
use sqlx::MySqlPool;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    sync::{broadcast, mpsc, oneshot, watch, Notify},
    task::JoinHandle,
    time::{self, MissedTickBehavior},
};

use crate::{
    agy_check::AgyHealthMonitor,
    config::AppConfig,
    db::{self, jobs::JobRecord, messages::NewSessionMessage},
    error::AppError,
    protocol::SessionMessageDto,
    pty::{SessionEvent, SessionManager},
    worker::detector::{
        build_detector, parse_stream_json_line, resolve_safe_output_path, snapshot_output_dir,
        CompletionDetector, CompletionOutcome, DetectionContext, FileSnapshotEntry,
    },
    workspace::ProjectWorkspace,
};

struct StreamMetaUpdate {
    conversation_id: Option<String>,
    output_path: Option<String>,
    error_message: Option<String>,
    result_failed: bool,
}

pub struct JobWorker {
    db: MySqlPool,
    config: Arc<AppConfig>,
    workspace: Arc<ProjectWorkspace>,
    sessions: Arc<SessionManager>,
    agy_health: Arc<AgyHealthMonitor>,
    detector: Arc<dyn CompletionDetector>,
    active_cancels: Arc<RwLock<HashMap<String, oneshot::Sender<()>>>>,
    wake_notify: Arc<Notify>,
    shutdown_tx: watch::Sender<bool>,
    handles: Mutex<Vec<JoinHandle<()>>>,
}

impl JobWorker {
    pub fn new(
        db: MySqlPool,
        config: Arc<AppConfig>,
        workspace: Arc<ProjectWorkspace>,
        sessions: Arc<SessionManager>,
        agy_health: Arc<AgyHealthMonitor>,
    ) -> Self {
        let detector = build_detector(&config.worker);
        let (shutdown_tx, _) = watch::channel(false);
        Self {
            db,
            config,
            workspace,
            sessions,
            agy_health,
            detector,
            active_cancels: Arc::new(RwLock::new(HashMap::new())),
            wake_notify: Arc::new(Notify::new()),
            shutdown_tx,
            handles: Mutex::new(Vec::new()),
        }
    }

    pub async fn recover_on_startup(&self) -> Result<(u64, u64), AppError> {
        let (requeued, failed) = db::jobs::recover_orphaned_processing(&self.db).await?;
        if requeued > 0 || failed > 0 {
            tracing::info!(
                requeued,
                failed,
                "Pemulihan job PROCESSING yatim saat startup selesai"
            );
        }
        Ok((requeued, failed))
    }

    pub fn start(self: &Arc<Self>) {
        let concurrency = self.config.worker.concurrency.max(1);
        let mut handles = self.handles.lock().expect("worker handles lock poisoned");

        for worker_idx in 0..concurrency {
            let this = self.clone();
            let mut shutdown_rx = self.shutdown_tx.subscribe();
            let handle = tokio::spawn(async move {
                tracing::info!(worker_idx, "JobWorker dimulai");
                let poll = Duration::from_millis(this.config.worker.poll_interval_ms.max(100));

                loop {
                    if *shutdown_rx.borrow() {
                        break;
                    }

                    // Tahan eksekusi antrean selama cek login agy gagal.
                    if !this.agy_health.is_worker_allowed() {
                        tokio::select! {
                            _ = time::sleep(poll) => {}
                            _ = this.wake_notify.notified() => {}
                            _ = shutdown_rx.changed() => {}
                        }
                        continue;
                    }

                    match db::jobs::claim_next_pending(&this.db).await {
                        Ok(Some(job)) => {
                            let need_backoff = this.execute_job(job, &mut shutdown_rx).await;
                            if need_backoff && !*shutdown_rx.borrow() {
                                let backoff =
                                    Duration::from_secs(this.config.worker.retry_backoff_secs);
                                tokio::select! {
                                    _ = time::sleep(backoff) => {}
                                    _ = shutdown_rx.changed() => {}
                                }
                            }
                        }
                        Ok(None) => {
                            tokio::select! {
                                _ = time::sleep(poll) => {}
                                _ = this.wake_notify.notified() => {}
                                _ = shutdown_rx.changed() => {}
                            }
                        }
                        Err(err) => {
                            tracing::error!(worker_idx, error = %err, "Gagal mengambil job PENDING");
                            tokio::select! {
                                _ = time::sleep(poll) => {}
                                _ = shutdown_rx.changed() => {}
                            }
                        }
                    }
                }

                tracing::info!(worker_idx, "JobWorker berhenti");
            });
            handles.push(handle);
        }
    }

    pub fn notify_new_job(&self) {
        self.wake_notify.notify_waiters();
    }

    pub async fn cancel_job(&self, job_id: &str) -> Result<(), AppError> {
        let affected = db::jobs::mark_cancelled(&self.db, job_id).await?;
        let cancel_tx = self
            .active_cancels
            .write()
            .expect("cancel map poisoned")
            .remove(job_id);
        if let Some(tx) = cancel_tx {
            let _ = tx.send(());
        }
        if affected == 0 {
            let existing = db::jobs::get_by_id(&self.db, job_id)
                .await?
                .ok_or_else(|| AppError::NotFound("Job tidak ditemukan".into()))?;
            return Err(AppError::BadRequest(format!(
                "Job dengan status {} tidak dapat dibatalkan",
                existing.status
            )));
        }
        Ok(())
    }

    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        self.wake_notify.notify_waiters();
    }

    pub async fn shutdown_and_wait(&self) {
        self.shutdown();
        let handles: Vec<JoinHandle<()>> = {
            let mut guard = self.handles.lock().expect("worker handles lock poisoned");
            std::mem::take(&mut *guard)
        };
        for h in handles {
            let _ = h.await;
        }
    }

    async fn execute_job(&self, job: JobRecord, shutdown_rx: &mut watch::Receiver<bool>) -> bool {
        let job_id = job.id.clone();
        tracing::info!(
            job_id = %job_id,
            attempt = job.attempts,
            max_attempts = job.max_attempts,
            "Menjalankan job headless"
        );

        // Tentukan folder kerja & output: project milik job (wajib di v2), fallback ke output_dir untuk data lama.
        let work_dir = match job.project_id {
            Some(pid) => match self.workspace.resolve_project_by_id(pid).await {
                Ok((_, dir)) => dir,
                Err(err) => {
                    let msg = format!("Folder project #{pid} tidak tersedia: {err}");
                    return self.handle_failure(&job, &msg).await;
                }
            },
            None => {
                let legacy = self.config.worker.output_dir.clone();
                if let Err(err) = fs::create_dir_all(&legacy) {
                    let msg = format!("Gagal menyiapkan direktori output: {err}");
                    return self.handle_failure(&job, &msg).await;
                }
                legacy
            }
        };

        // Bersihkan file output sisa percobaan sebelumnya agar tidak dianggap hasil baru.
        if let Some(ref stale) = job.output_path {
            remove_safe_file(&work_dir, Path::new(stale));
            let _ = db::jobs::clear_output_path(&self.db, &job_id).await;
        }

        let baseline_files = snapshot_output_dir(&work_dir);

        let short_id = &job_id[..job_id.len().min(8)];
        let session_name = job
            .project_dir_name
            .as_deref()
            .map(|d| format!("Job {d} (#{})", job.attempts))
            .unwrap_or_else(|| format!("Job {short_id} (#{})", job.attempts));
        let session =
            match db::sessions::create(&self.db, &session_name, "JOB", None, job.project_id).await {
                Ok(s) => s,
                Err(err) => {
                    let msg = format!("Gagal membuat sesi job: {err}");
                    return self.handle_failure(&job, &msg).await;
                }
            };
        let _ = db::jobs::attach_session(&self.db, &job_id, &session.id).await;

        let events_tx = self
            .sessions
            .register_readonly_stream(session.id.clone(), self.config.pty.broadcast_capacity);

        let (log_tx, log_handle) = spawn_text_batcher(
            session.id.clone(),
            self.db.clone(),
            events_tx.clone(),
            self.config.pty.flush_interval_ms,
        );

        let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();
        self.active_cancels
            .write()
            .expect("cancel map poisoned")
            .insert(job_id.clone(), cancel_tx);

        let effective_binary =
            crate::installer::resolve_effective_binary(&self.db, &self.config).await;

        let mut cmd = Command::new(&effective_binary);
        cmd.args(&self.config.agy.job_args);
        cmd.arg("-p").arg(&job.prompt);
        cmd.current_dir(&work_dir);
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        cmd.kill_on_drop(true);
        // Tempatkan proses job di process group tersendiri agar cancel/timeout memutus seluruh anak proses.
        #[cfg(unix)]
        cmd.process_group(0);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(err) => {
                self.remove_cancel(&job_id);
                let msg = format!("Gagal menjalankan '{effective_binary}': {err}");
                let _ = log_tx.send(format!("[error] {msg}")).await;
                drop(log_tx);
                let _ = log_handle.await;
                self.close_job_session(&session.id, &events_tx).await;
                return self.handle_failure(&job, &msg).await;
            }
        };

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let (meta_tx, mut meta_rx) = mpsc::channel::<StreamMetaUpdate>(64);

        let stdout_task = stdout.map(|out| {
            let log_tx = log_tx.clone();
            let meta_tx = meta_tx.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(out).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let parsed = parse_stream_json_line(&line);
                    if parsed.conversation_id.is_some()
                        || parsed.output_path.is_some()
                        || parsed.error_message.is_some()
                        || parsed.result_failed
                    {
                        let _ = meta_tx
                            .send(StreamMetaUpdate {
                                conversation_id: parsed.conversation_id,
                                output_path: parsed.output_path,
                                error_message: parsed.error_message,
                                result_failed: parsed.result_failed,
                            })
                            .await;
                    }
                    let _ = log_tx.send(line).await;
                }
            })
        });

        let stderr_task = stderr.map(|err_pipe| {
            let log_tx = log_tx.clone();
            let meta_tx = meta_tx.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(err_pipe).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !line.trim().is_empty() {
                        let _ = meta_tx
                            .send(StreamMetaUpdate {
                                conversation_id: None,
                                output_path: None,
                                error_message: Some(line.clone()),
                                result_failed: false,
                            })
                            .await;
                    }
                    let _ = log_tx.send(format!("[stderr] {line}")).await;
                }
            })
        });

        drop(meta_tx);

        let timeout_secs = self.config.worker.job_timeout_secs;
        let timeout_fut = async move {
            if timeout_secs > 0 {
                time::sleep(Duration::from_secs(timeout_secs)).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::pin!(timeout_fut);

        let close_timeout = Duration::from_secs(self.config.agy.close_timeout_secs.max(1));
        let mut cancelled = false;
        let mut timed_out = false;
        let mut shutting_down = false;

        let exit_code: Option<i32> = tokio::select! {
            status = child.wait() => {
                status.ok().and_then(|s| s.code())
            }
            _ = &mut cancel_rx => {
                cancelled = true;
                terminate_process_tree(&mut child, close_timeout).await;
                None
            }
            _ = &mut timeout_fut => {
                timed_out = true;
                terminate_process_tree(&mut child, close_timeout).await;
                None
            }
            _ = shutdown_rx.changed() => {
                shutting_down = true;
                terminate_process_tree(&mut child, Duration::from_secs(2)).await;
                None
            }
        };

        self.remove_cancel(&job_id);

        if let Some(t) = stdout_task {
            let _ = t.await;
        }
        if let Some(t) = stderr_task {
            let _ = t.await;
        }

        let mut detected_conversation_id: Option<String> = None;
        let mut reported_output_path: Option<String> = None;
        let mut stream_result_error: Option<String> = None;
        let mut last_error: Option<String> = None;
        while let Ok(update) = meta_rx.try_recv() {
            if detected_conversation_id.is_none() && update.conversation_id.is_some() {
                detected_conversation_id = update.conversation_id;
            }
            if update.output_path.is_some() {
                reported_output_path = update.output_path;
            }
            if update.result_failed {
                stream_result_error = update
                    .error_message
                    .clone()
                    .or_else(|| Some("Event result melaporkan status ERROR".into()));
            }
            if update.error_message.is_some() {
                last_error = update.error_message;
            }
        }

        if let Some(ref conv_id) = detected_conversation_id {
            let _ = db::sessions::set_conversation_id(&self.db, &session.id, conv_id).await;
        }

        if timed_out {
            let _ = log_tx
                .send(format!("[timeout] Job dihentikan setelah {timeout_secs} detik"))
                .await;
        }

        drop(log_tx);
        let _ = log_handle.await;
        self.close_job_session(&session.id, &events_tx).await;

        if cancelled {
            cleanup_partial_outputs(&work_dir, &baseline_files, reported_output_path.as_deref());
            let _ = db::jobs::mark_cancelled(&self.db, &job_id).await;
            tracing::info!(job_id = %job_id, "Job dibatalkan");
            return false;
        }

        if shutting_down {
            cleanup_partial_outputs(&work_dir, &baseline_files, reported_output_path.as_deref());
            // Hormati max_attempts: hanya requeue jika belum habis, tanpa mengubah attempts.
            if job.attempts < job.max_attempts {
                let _ = db::jobs::requeue_for_retry(
                    &self.db,
                    &job_id,
                    "Server dihentikan saat job berjalan",
                )
                .await;
            } else {
                let _ = db::jobs::mark_failed(
                    &self.db,
                    &job_id,
                    "Server dihentikan saat percobaan terakhir berjalan",
                )
                .await;
            }
            return false;
        }

        if timed_out {
            cleanup_partial_outputs(&work_dir, &baseline_files, reported_output_path.as_deref());
            let msg = format!("Job melebihi batas waktu maksimum ({timeout_secs} detik)");
            return self.handle_failure(&job, &msg).await;
        }

        let ctx = DetectionContext {
            exit_code,
            reported_output_path: reported_output_path.clone(),
            stream_result_error,
            last_error,
            output_dir: work_dir.clone(),
            baseline_files: baseline_files.clone(),
            observed_text: None,
        };

        match self.detector.evaluate(&ctx).await {
            CompletionOutcome::Completed { output_path } => {
                if let Err(err) =
                    db::jobs::mark_completed(&self.db, &job_id, output_path.as_deref()).await
                {
                    tracing::error!(job_id = %job_id, error = %err, "Gagal update status COMPLETED");
                } else {
                    tracing::info!(job_id = %job_id, ?output_path, "Job selesai (COMPLETED)");
                    if job.auto_pin_output {
                        self.try_auto_pin_output(&job, &work_dir, output_path.as_deref())
                            .await;
                    }
                }
                false
            }
            CompletionOutcome::Failed { reason } => {
                cleanup_partial_outputs(
                    &work_dir,
                    &baseline_files,
                    reported_output_path.as_deref(),
                );
                self.handle_failure(&job, &reason).await
            }
        }
    }

    async fn try_auto_pin_output(
        &self,
        job: &JobRecord,
        project_dir: &Path,
        output_path: Option<&str>,
    ) {
        let (Some(project_id), Some(raw_output)) = (job.project_id, output_path) else {
            return;
        };
        let rel_path = match crate::workspace::rel_path_within_root(project_dir, Path::new(raw_output))
        {
            Ok(rel) => rel,
            Err(err) => {
                tracing::warn!(
                    job_id = %job.id,
                    project_id,
                    output_path = %raw_output,
                    error = %err,
                    "Auto-pin dilewati: output berada di luar folder project atau gagal lolos path jail"
                );
                return;
            }
        };

        let is_dir = fs::metadata(project_dir.join(&rel_path))
            .map(|m| m.is_dir())
            .unwrap_or(false);

        if let Err(err) =
            db::drive::pin_idempotent(&self.db, project_id, &rel_path, is_dir, None).await
        {
            tracing::warn!(
                job_id = %job.id,
                project_id,
                rel_path = %rel_path,
                error = %err,
                "Gagal auto-pin output job ke Drive"
            );
        } else {
            tracing::info!(
                job_id = %job.id,
                project_id,
                rel_path = %rel_path,
                "Output job di-pin otomatis ke Drive"
            );
        }
    }

    async fn handle_failure(&self, job: &JobRecord, reason: &str) -> bool {
        if job.attempts < job.max_attempts {
            tracing::warn!(
                job_id = %job.id,
                attempt = job.attempts,
                max_attempts = job.max_attempts,
                reason,
                "Job gagal, dijadwalkan retry"
            );
            let _ = db::jobs::requeue_for_retry(&self.db, &job.id, reason).await;
            true
        } else {
            tracing::error!(
                job_id = %job.id,
                attempt = job.attempts,
                reason,
                "Job gagal permanen (FAILED)"
            );
            let _ = db::jobs::mark_failed(&self.db, &job.id, reason).await;
            false
        }
    }

    async fn close_job_session(
        &self,
        session_id: &str,
        events_tx: &broadcast::Sender<SessionEvent>,
    ) {
        let _ = db::sessions::update_status(&self.db, session_id, "CLOSED", true).await;
        let _ = events_tx.send(SessionEvent::Closed {
            status: "CLOSED".into(),
        });
        self.sessions.unregister_readonly_stream(session_id);
    }

    fn remove_cancel(&self, job_id: &str) {
        self.active_cancels
            .write()
            .expect("cancel map poisoned")
            .remove(job_id);
    }
}

fn remove_safe_file(output_dir: &Path, candidate: &Path) {
    if let Ok(safe) = resolve_safe_output_path(output_dir, candidate) {
        let _ = fs::remove_file(safe);
    }
}

/// Menghapus file setengah jadi yang dibuat oleh percobaan job yang gagal/dibatalkan/timeout.
fn cleanup_partial_outputs(
    output_dir: &Path,
    baseline: &HashMap<PathBuf, FileSnapshotEntry>,
    reported: Option<&str>,
) {
    if let Some(p) = reported {
        remove_safe_file(output_dir, Path::new(p));
    }
    let current = snapshot_output_dir(output_dir);
    for (path, _info) in current {
        if !baseline.contains_key(&path) {
            remove_safe_file(output_dir, &path);
        }
    }
}

fn spawn_text_batcher(
    session_id: String,
    db: MySqlPool,
    events_tx: broadcast::Sender<SessionEvent>,
    flush_interval_ms: u64,
) -> (mpsc::Sender<String>, JoinHandle<()>) {
    let (tx, mut rx) = mpsc::channel::<String>(512);
    let interval_ms = flush_interval_ms.clamp(25, 250);

    let handle = tokio::spawn(async move {
        let mut next_seq: u64 = 1;
        let mut pending: Vec<String> = Vec::new();
        let mut ticker = time::interval(Duration::from_millis(interval_ms));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    if !pending.is_empty() {
                        flush_text_batch(&db, &session_id, &events_tx, &mut next_seq, &mut pending).await;
                    }
                }
                maybe = rx.recv() => {
                    match maybe {
                        Some(line) => {
                            pending.push(line);
                            if pending.len() >= 32 {
                                flush_text_batch(&db, &session_id, &events_tx, &mut next_seq, &mut pending).await;
                            }
                        }
                        None => {
                            flush_text_batch(&db, &session_id, &events_tx, &mut next_seq, &mut pending).await;
                            break;
                        }
                    }
                }
            }
        }
    });

    (tx, handle)
}

async fn flush_text_batch(
    db: &MySqlPool,
    session_id: &str,
    events_tx: &broadcast::Sender<SessionEvent>,
    next_seq: &mut u64,
    pending: &mut Vec<String>,
) {
    if pending.is_empty() {
        return;
    }
    let lines = std::mem::take(pending);
    let now_str = Utc::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string();

    let mut rows = Vec::with_capacity(lines.len());
    let mut dtos = Vec::with_capacity(lines.len());
    let start_seq = *next_seq;

    for line in lines {
        let seq = *next_seq;
        *next_seq += 1;
        dtos.push(SessionMessageDto {
            seq,
            direction: "out".into(),
            content: Some(line.clone()),
            data_b64: None,
            created_at: now_str.clone(),
        });
        rows.push(NewSessionMessage {
            session_id: session_id.to_string(),
            seq,
            direction: "out",
            content: Some(line),
            payload: None,
        });
    }

    if let Err(err) = db::messages::insert_batch(db, &rows).await {
        tracing::error!(session_id, error = %err, "Gagal menyimpan log job ke session_messages");
        *next_seq = start_seq;
        return;
    }

    for dto in dtos {
        let _ = events_tx.send(SessionEvent::Message(dto));
    }
}

/// Memutus proses job beserta seluruh proses anaknya agar tidak ada proses `agy`/ffmpeg yatim.
async fn terminate_process_tree(child: &mut Child, timeout: Duration) {
    #[cfg(unix)]
    {
        if let Some(pid) = child.id() {
            let pgid = -(pid as i32);
            unsafe {
                libc::kill(pgid, libc::SIGTERM);
            }
            if time::timeout(timeout, child.wait()).await.is_ok() {
                // Pastikan sisa anak di process group sudah berhenti.
                unsafe {
                    libc::kill(pgid, libc::SIGKILL);
                }
                return;
            }
            unsafe {
                libc::kill(pgid, libc::SIGKILL);
            }
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
    }

    #[cfg(windows)]
    {
        let _ = timeout;
        if let Some(pid) = child.id() {
            let _ = Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}
