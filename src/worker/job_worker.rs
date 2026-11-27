use std::{
    collections::HashMap,
    fs,
    path::Path,
    process::Stdio,
    sync::{Arc, RwLock},
    time::Duration,
};

use chrono::Utc;
use sqlx::MySqlPool;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    sync::{broadcast, mpsc, oneshot, watch, Notify},
    time::{self, MissedTickBehavior},
};

use crate::{
    config::AppConfig,
    db::{self, jobs::JobRecord, messages::NewSessionMessage},
    error::AppError,
    protocol::SessionMessageDto,
    pty::{SessionEvent, SessionManager},
    worker::detector::{
        build_detector, parse_stream_json_line, snapshot_output_dir, CompletionDetector,
        CompletionOutcome, DetectionContext,
    },
};

pub struct JobWorker {
    db: MySqlPool,
    config: Arc<AppConfig>,
    sessions: Arc<SessionManager>,
    detector: Arc<dyn CompletionDetector>,
    active_cancels: Arc<RwLock<HashMap<String, oneshot::Sender<()>>>>,
    wake_notify: Arc<Notify>,
    shutdown_tx: watch::Sender<bool>,
}

impl JobWorker {
    pub fn new(db: MySqlPool, config: Arc<AppConfig>, sessions: Arc<SessionManager>) -> Self {
        let detector = build_detector(&config.worker);
        let (shutdown_tx, _) = watch::channel(false);
        Self {
            db,
            config,
            sessions,
            detector,
            active_cancels: Arc::new(RwLock::new(HashMap::new())),
            wake_notify: Arc::new(Notify::new()),
            shutdown_tx,
        }
    }

    pub fn start(self: &Arc<Self>) {
        let concurrency = self.config.worker.concurrency.max(1);
        for worker_idx in 0..concurrency {
            let this = self.clone();
            let mut shutdown_rx = self.shutdown_tx.subscribe();
            tokio::spawn(async move {
                tracing::info!(worker_idx, "JobWorker dimulai");
                let poll = Duration::from_millis(this.config.worker.poll_interval_ms.max(100));

                loop {
                    if *shutdown_rx.borrow() {
                        break;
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
        }
    }

    pub fn notify_new_job(&self) {
        self.wake_notify.notify_one();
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

    /// Mengembalikan `true` bila job di-requeue untuk retry sehingga worker perlu backoff.
    async fn execute_job(&self, job: JobRecord, shutdown_rx: &mut watch::Receiver<bool>) -> bool {
        let job_id = job.id.clone();
        tracing::info!(
            job_id = %job_id,
            attempt = job.attempts,
            max_attempts = job.max_attempts,
            "Menjalankan job headless"
        );

        let output_dir = &self.config.worker.output_dir;
        if let Err(err) = fs::create_dir_all(output_dir) {
            let msg = format!("Gagal menyiapkan direktori output: {err}");
            return self.handle_failure(&job, &msg).await;
        }
        let baseline_files = snapshot_output_dir(output_dir);

        // Buat sesi read-only (kind = 'JOB') untuk menyimpan dan menyiarkan log/event stream-json.
        let short_id = &job_id[..job_id.len().min(8)];
        let session_name = format!("Job {short_id} (#{})", job.attempts);
        let session = match db::sessions::create(&self.db, &session_name, "JOB", None).await {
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

        // Spawn langsung binary `agy` tanpa shell; flag diambil dari config, prompt lewat arg `-p`.
        let mut cmd = Command::new(&self.config.agy.binary);
        cmd.args(&self.config.agy.job_args);
        cmd.arg("-p").arg(&job.prompt);
        if Path::new(&self.config.agy.working_dir).exists() {
            cmd.current_dir(&self.config.agy.working_dir);
        }
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        cmd.kill_on_drop(true);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(err) => {
                self.remove_cancel(&job_id);
                let msg = format!("Gagal menjalankan '{}': {err}", self.config.agy.binary);
                let _ = log_tx.send(format!("[error] {msg}")).await;
                drop(log_tx);
                let _ = log_handle.await;
                self.close_job_session(&session.id, &events_tx).await;
                return self.handle_failure(&job, &msg).await;
            }
        };

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let (meta_tx, mut meta_rx) = mpsc::channel::<(Option<String>, Option<String>)>(64);

        let stdout_task = stdout.map(|out| {
            let log_tx = log_tx.clone();
            let meta_tx = meta_tx.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(out).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let parsed = parse_stream_json_line(&line);
                    if parsed.output_path.is_some() || parsed.error_message.is_some() {
                        let _ = meta_tx
                            .send((parsed.output_path, parsed.error_message))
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
                        let _ = meta_tx.send((None, Some(line.clone()))).await;
                    }
                    let _ = log_tx.send(format!("[stderr] {line}")).await;
                }
            })
        });

        drop(meta_tx);

        let mut cancelled = false;
        let mut shutting_down = false;
        let exit_code: Option<i32> = tokio::select! {
            status = child.wait() => {
                status.ok().and_then(|s| s.code())
            }
            _ = &mut cancel_rx => {
                cancelled = true;
                terminate_tokio_child(&mut child, Duration::from_secs(self.config.agy.close_timeout_secs.max(1))).await;
                None
            }
            _ = shutdown_rx.changed() => {
                shutting_down = true;
                terminate_tokio_child(&mut child, Duration::from_secs(2)).await;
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

        let mut reported_output_path: Option<String> = None;
        let mut last_error: Option<String> = None;
        while let Ok((out_p, err_m)) = meta_rx.try_recv() {
            if out_p.is_some() {
                reported_output_path = out_p;
            }
            if err_m.is_some() {
                last_error = err_m;
            }
        }

        drop(log_tx);
        let _ = log_handle.await;
        self.close_job_session(&session.id, &events_tx).await;

        if cancelled {
            let _ = db::jobs::mark_cancelled(&self.db, &job_id).await;
            tracing::info!(job_id = %job_id, "Job dibatalkan");
            return false;
        }

        if shutting_down {
            // Kembalikan ke PENDING saat server shutdown agar dipulihkan saat start ulang.
            let _ = db::jobs::requeue_for_retry(&self.db, &job_id, "Server dihentikan saat job berjalan").await;
            return false;
        }

        let ctx = DetectionContext {
            exit_code,
            reported_output_path,
            last_error,
            output_dir: output_dir.clone(),
            baseline_files,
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
                }
                false
            }
            CompletionOutcome::Failed { reason } => self.handle_failure(&job, &reason).await,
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

fn spawn_text_batcher(
    session_id: String,
    db: MySqlPool,
    events_tx: broadcast::Sender<SessionEvent>,
    flush_interval_ms: u64,
) -> (mpsc::Sender<String>, tokio::task::JoinHandle<()>) {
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

async fn terminate_tokio_child(child: &mut Child, timeout: Duration) {
    #[cfg(unix)]
    {
        if let Some(pid) = child.id() {
            unsafe {
                libc::kill(pid as i32, libc::SIGTERM);
            }
            if time::timeout(timeout, child.wait()).await.is_ok() {
                return;
            }
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
    }

    #[cfg(not(unix))]
    {
        let _ = timeout;
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}
