use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

use sqlx::MySqlPool;
use tokio::sync::broadcast;

use crate::{
    config::AppConfig,
    db::{self, sessions::SessionRecord},
    error::AppError,
    pty::{
        session::{LiveSession, SessionEvent},
        tmux,
    },
    workspace::ProjectWorkspace,
};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SessionRecoveryReport {
    pub reattached: usize,
    pub disconnected: usize,
    pub closed_job_sessions: u64,
}

pub struct SessionManager {
    sessions: Arc<RwLock<HashMap<String, Arc<LiveSession>>>>,
    readonly_streams: Arc<RwLock<HashMap<String, broadcast::Sender<SessionEvent>>>>,
    db: MySqlPool,
    config: Arc<AppConfig>,
    workspace: Arc<ProjectWorkspace>,
}

impl SessionManager {
    pub fn new(db: MySqlPool, config: Arc<AppConfig>, workspace: Arc<ProjectWorkspace>) -> Self {
        Self {
            sessions: Arc::new(RwLock::new(HashMap::new())),
            readonly_streams: Arc::new(RwLock::new(HashMap::new())),
            db,
            config,
            workspace,
        }
    }

    pub fn active_interactive_count(&self) -> usize {
        self.sessions
            .read()
            .expect("session map lock poisoned")
            .values()
            .filter(|s| s.kind == "INTERACTIVE")
            .count()
    }

    pub fn register_live(&self, session_id: String, live: Arc<LiveSession>) {
        self.sessions
            .write()
            .expect("session map lock poisoned")
            .insert(session_id, live);
    }

    pub fn unregister_live(&self, session_id: &str) {
        if let Ok(mut guard) = self.sessions.write() {
            guard.remove(session_id);
        }
    }

    pub async fn create_interactive_session(
        &self,
        name: Option<String>,
        existing_project_id: Option<u64>,
    ) -> Result<SessionRecord, AppError> {
        let max_sessions = self.config.pty.max_active_sessions;
        if max_sessions > 0 && self.active_interactive_count() >= max_sessions {
            return Err(AppError::BadRequest(format!(
                "Batas maksimal sesi interaktif aktif ({max_sessions}) tercapai. Tutup sesi lama terlebih dahulu."
            )));
        }

        let trimmed_name = name
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty());

        if let Some(ref n) = trimmed_name {
            if n.chars().count() > 255 {
                return Err(AppError::BadRequest(
                    "Nama sesi maksimal 255 karakter".into(),
                ));
            }
        }

        // Alur wajib v2: alokasi project baru (DB -> folder project-N) atau pakai project yang sudah ada.
        let (project, project_dir) = match existing_project_id {
            Some(pid) => self.workspace.resolve_project_by_id(pid).await?,
            None => self.workspace.allocate_new_project(trimmed_name.as_deref()).await?,
        };

        let clean_name = trimmed_name.unwrap_or_else(|| project.dir_name.clone());

        let use_tmux = self.config.agy.use_tmux && tmux::is_tmux_available();
        let record = db::sessions::create(
            &self.db,
            &clean_name,
            "INTERACTIVE",
            None,
            Some(project.id),
        )
        .await?;

        let tmux_name = if use_tmux {
            let tname = tmux::deterministic_tmux_name(&record.id);
            sqlx::query("UPDATE sessions SET tmux_name = ? WHERE id = ?")
                .bind(&tname)
                .bind(&record.id)
                .execute(&self.db)
                .await?;
            Some(tname)
        } else {
            None
        };

        let effective_binary = crate::installer::resolve_effective_binary(&self.db, &self.config).await;

        let map_ref = self.sessions.clone();
        let live = match LiveSession::spawn_interactive(
            record.id.clone(),
            &effective_binary,
            tmux_name.clone(),
            &project_dir,
            self.db.clone(),
            self.config.clone(),
            move |sid| {
                if let Ok(mut guard) = map_ref.write() {
                    guard.remove(&sid);
                }
            },
        )
        .await
        {
            Ok(session) => session,
            Err(err) => {
                if let Some(ref tname) = tmux_name {
                    tmux::kill_session(tname);
                }
                let _ = db::sessions::update_status(&self.db, &record.id, "CLOSED", true).await;
                return Err(err);
            }
        };

        self.sessions
            .write()
            .expect("session map lock poisoned")
            .insert(record.id.clone(), live);

        let mut updated = record;
        updated.tmux_name = tmux_name;
        Ok(updated)
    }

    /// Melanjutkan sesi interaktif `CLOSED`/`DISCONNECTED` pada baris sesi yang sama:
    /// - Klaim atomik DB agar klik ganda/dua tab tidak memicu dua proses.
    /// - Menyisipkan reset terminal (`ESC c`) + penanda waktu lewat batcher (penulis seq tunggal).
    /// - Menjalankan `agy` dengan `config.agy.resume_args` di folder project sesi itu
    ///   (atau reattach ke tmux jika sesi tmux deterministik masih hidup).
    pub async fn resume_interactive_session(&self, id: &str) -> Result<SessionRecord, AppError> {
        let existing = db::sessions::get_by_id(&self.db, id)
            .await?
            .ok_or_else(|| AppError::NotFound("Sesi tidak ditemukan".into()))?;

        if existing.kind == "INSTALL" {
            return Err(AppError::BadRequest(
                "Sesi instalasi tidak dapat dilanjutkan".into(),
            ));
        }
        if existing.kind != "INTERACTIVE" {
            return Err(AppError::BadRequest(
                "Hanya sesi interaktif yang dapat dilanjutkan langsung".into(),
            ));
        }
        if existing.status == "OPEN" {
            return Err(AppError::BadRequest("Sesi masih dalam status OPEN".into()));
        }
        if existing.status != "CLOSED" && existing.status != "DISCONNECTED" {
            return Err(AppError::BadRequest(format!(
                "Status sesi '{}' tidak dapat dilanjutkan",
                existing.status
            )));
        }

        let Some(project_id) = existing.project_id else {
            return Err(AppError::BadRequest(
                "Sesi tidak dapat dilanjutkan karena project sudah dihapus".into(),
            ));
        };
        let (_, project_dir) = self.workspace.resolve_project_by_id(project_id).await?;

        let max_sessions = self.config.pty.max_active_sessions;
        if max_sessions > 0 && self.active_interactive_count() >= max_sessions {
            return Err(AppError::BadRequest(format!(
                "Batas maksimal sesi interaktif aktif ({max_sessions}) tercapai. Tutup sesi lain terlebih dahulu."
            )));
        }

        let affected = db::sessions::claim_for_resume(&self.db, id).await?;
        if affected == 0 {
            return Err(AppError::BadRequest(
                "Sesi sedang dilanjutkan atau sudah terbuka di permintaan lain".into(),
            ));
        }

        let use_tmux = self.config.agy.use_tmux && tmux::is_tmux_available();
        let tmux_name = if use_tmux {
            let tname = existing
                .tmux_name
                .clone()
                .unwrap_or_else(|| tmux::deterministic_tmux_name(&existing.id));
            if existing.tmux_name.as_deref() != Some(tname.as_str()) {
                let _ = sqlx::query("UPDATE sessions SET tmux_name = ? WHERE id = ?")
                    .bind(&tname)
                    .bind(&existing.id)
                    .execute(&self.db)
                    .await;
            }
            Some(tname)
        } else {
            None
        };

        let now_str = chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let marker = build_resume_marker(&now_str);

        #[allow(unused_mut)]
        let mut live_opt: Option<Arc<LiveSession>> = None;

        #[cfg(all(unix, feature = "tmux"))]
        if let Some(ref tname) = tmux_name {
            if tmux::has_session(tname) {
                let map_ref = self.sessions.clone();
                match LiveSession::reattach_tmux_with_marker(
                    existing.id.clone(),
                    tname.clone(),
                    Some(marker.clone()),
                    self.db.clone(),
                    self.config.clone(),
                    move |sid| {
                        if let Ok(mut guard) = map_ref.write() {
                            guard.remove(&sid);
                        }
                    },
                )
                .await
                {
                    Ok(live) => {
                        tracing::info!(
                            session_id = %existing.id,
                            tmux_name = %tname,
                            "Melanjutkan sesi via reattach tmux yang masih hidup"
                        );
                        live_opt = Some(live);
                    }
                    Err(err) => {
                        let _ = db::sessions::revert_resume_claim(
                            &self.db,
                            &existing.id,
                            &existing.status,
                            existing.closed_at,
                            existing.last_resumed_at,
                        )
                        .await;
                        return Err(err);
                    }
                }
            }
        }

        let live = match live_opt {
            Some(l) => l,
            None => {
                let effective_binary =
                    crate::installer::resolve_effective_binary(&self.db, &self.config).await;
                let resume_args = self.config.agy.resume_args.clone();
                let map_ref = self.sessions.clone();
                match LiveSession::spawn_interactive_with_args(
                    existing.id.clone(),
                    &effective_binary,
                    &resume_args,
                    tmux_name.clone(),
                    &project_dir,
                    Some(marker),
                    self.db.clone(),
                    self.config.clone(),
                    move |sid| {
                        if let Ok(mut guard) = map_ref.write() {
                            guard.remove(&sid);
                        }
                    },
                )
                .await
                {
                    Ok(session) => session,
                    Err(err) => {
                        if let Some(ref tname) = tmux_name {
                            tmux::kill_session(tname);
                        }
                        let _ = db::sessions::revert_resume_claim(
                            &self.db,
                            &existing.id,
                            &existing.status,
                            existing.closed_at,
                            existing.last_resumed_at,
                        )
                        .await;
                        return Err(err);
                    }
                }
            }
        };

        self.sessions
            .write()
            .expect("session map lock poisoned")
            .insert(existing.id.clone(), live);

        db::sessions::get_by_id(&self.db, &existing.id)
            .await?
            .ok_or_else(|| AppError::NotFound("Sesi tidak ditemukan setelah dilanjutkan".into()))
    }

    /// Membuat sesi interaktif baru di project yang sama untuk melanjutkan percakapan dari sesi JOB
    /// menggunakan `-r <agy_conversation_id>`.
    pub async fn continue_job_in_new_session(
        &self,
        job_session_id: &str,
    ) -> Result<SessionRecord, AppError> {
        let job_sess = db::sessions::get_by_id(&self.db, job_session_id)
            .await?
            .ok_or_else(|| AppError::NotFound("Sesi job tidak ditemukan".into()))?;

        if job_sess.kind != "JOB" {
            return Err(AppError::BadRequest(
                "Hanya sesi JOB yang mendukung 'Lanjutkan di sesi baru'".into(),
            ));
        }

        let conv_id = job_sess
            .agy_conversation_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AppError::BadRequest(
                    "Sesi job ini tidak memiliki conversation_id untuk dilanjutkan".into(),
                )
            })?
            .to_string();

        let Some(project_id) = job_sess.project_id else {
            return Err(AppError::BadRequest(
                "Tidak dapat melanjutkan karena project sesi job sudah dihapus".into(),
            ));
        };
        let (project, project_dir) = self.workspace.resolve_project_by_id(project_id).await?;

        let max_sessions = self.config.pty.max_active_sessions;
        if max_sessions > 0 && self.active_interactive_count() >= max_sessions {
            return Err(AppError::BadRequest(format!(
                "Batas maksimal sesi interaktif aktif ({max_sessions}) tercapai. Tutup sesi lama terlebih dahulu."
            )));
        }

        let mut new_name = format!("Lanjutan {}", job_sess.name);
        if new_name.chars().count() > 255 {
            new_name = new_name.chars().take(255).collect();
        }

        let use_tmux = self.config.agy.use_tmux && tmux::is_tmux_available();
        let record = db::sessions::create_with_conversation(
            &self.db,
            &new_name,
            "INTERACTIVE",
            None,
            Some(project.id),
            Some(&conv_id),
        )
        .await?;

        let tmux_name = if use_tmux {
            let tname = tmux::deterministic_tmux_name(&record.id);
            sqlx::query("UPDATE sessions SET tmux_name = ? WHERE id = ?")
                .bind(&tname)
                .bind(&record.id)
                .execute(&self.db)
                .await?;
            Some(tname)
        } else {
            None
        };

        let mut args = self.config.agy.default_args.clone();
        args.push("-r".to_string());
        args.push(conv_id);

        let effective_binary =
            crate::installer::resolve_effective_binary(&self.db, &self.config).await;

        let map_ref = self.sessions.clone();
        let live = match LiveSession::spawn_interactive_with_args(
            record.id.clone(),
            &effective_binary,
            &args,
            tmux_name.clone(),
            &project_dir,
            None,
            self.db.clone(),
            self.config.clone(),
            move |sid| {
                if let Ok(mut guard) = map_ref.write() {
                    guard.remove(&sid);
                }
            },
        )
        .await
        {
            Ok(session) => session,
            Err(err) => {
                if let Some(ref tname) = tmux_name {
                    tmux::kill_session(tname);
                }
                let _ = db::sessions::update_status(&self.db, &record.id, "CLOSED", true).await;
                return Err(err);
            }
        };

        self.sessions
            .write()
            .expect("session map lock poisoned")
            .insert(record.id.clone(), live);

        let mut updated = record;
        updated.tmux_name = tmux_name;
        Ok(updated)
    }

    /// Dipanggil saat server startup:
    /// - Menutup sesi `JOB` yang tertinggal `OPEN`.
    /// - Reattach ke sesi tmux yang masih hidup dan cocok dengan sesi `OPEN` di DB.
    /// - Menandai sesi `OPEN` yang tidak bisa dipulihkan sebagai `DISCONNECTED`.
    pub async fn recover_on_startup(&self) -> Result<SessionRecoveryReport, AppError> {
        let closed_job_sessions = db::sessions::close_orphaned_job_sessions(&self.db).await?;
        let open_interactive = db::sessions::list_open_by_kind(&self.db, "INTERACTIVE").await?;

        let mut report = SessionRecoveryReport {
            reattached: 0,
            disconnected: 0,
            closed_job_sessions,
        };

        let tmux_ready = self.config.agy.use_tmux && tmux::is_tmux_available();

        for sess in open_interactive {
            #[allow(unused_mut)]
            let mut recovered = false;

            #[cfg(all(unix, feature = "tmux"))]
            if tmux_ready {
                if let Some(ref tname) = sess.tmux_name {
                    if tmux::has_session(tname) {
                        let map_ref = self.sessions.clone();
                        match LiveSession::reattach_tmux(
                            sess.id.clone(),
                            tname.clone(),
                            self.db.clone(),
                            self.config.clone(),
                            move |sid| {
                                if let Ok(mut guard) = map_ref.write() {
                                    guard.remove(&sid);
                                }
                            },
                        )
                        .await
                        {
                            Ok(live) => {
                                self.sessions
                                    .write()
                                    .expect("session map lock poisoned")
                                    .insert(sess.id.clone(), live);
                                tracing::info!(
                                    session_id = %sess.id,
                                    tmux_name = %tname,
                                    "Berhasil reattach ke sesi tmux"
                                );
                                report.reattached += 1;
                                recovered = true;
                            }
                            Err(err) => {
                                tracing::warn!(
                                    session_id = %sess.id,
                                    tmux_name = %tname,
                                    error = %err,
                                    "Gagal reattach sesi tmux, menandai DISCONNECTED"
                                );
                            }
                        }
                    }
                }
            }

            #[cfg(not(all(unix, feature = "tmux")))]
            let _ = tmux_ready;

            if !recovered {
                db::sessions::update_status(&self.db, &sess.id, "DISCONNECTED", false).await?;
                report.disconnected += 1;
            }
        }

        if report.reattached > 0 || report.disconnected > 0 || report.closed_job_sessions > 0 {
            tracing::info!(
                reattached = report.reattached,
                disconnected = report.disconnected,
                closed_job_sessions = report.closed_job_sessions,
                "Pemulihan sesi saat startup selesai"
            );
        }

        Ok(report)
    }

    pub fn get_live(&self, id: &str) -> Option<Arc<LiveSession>> {
        self.sessions
            .read()
            .expect("session map lock poisoned")
            .get(id)
            .cloned()
    }

    pub fn register_readonly_stream(
        &self,
        session_id: String,
        capacity: usize,
    ) -> broadcast::Sender<SessionEvent> {
        let (tx, _) = broadcast::channel(capacity.max(32));
        self.readonly_streams
            .write()
            .expect("readonly streams lock poisoned")
            .insert(session_id, tx.clone());
        tx
    }

    pub fn unregister_readonly_stream(&self, session_id: &str) {
        self.readonly_streams
            .write()
            .expect("readonly streams lock poisoned")
            .remove(session_id);
    }

    pub fn subscribe_any(&self, session_id: &str) -> Option<broadcast::Receiver<SessionEvent>> {
        if let Some(live) = self.get_live(session_id) {
            return Some(live.subscribe());
        }
        self.readonly_streams
            .read()
            .expect("readonly streams lock poisoned")
            .get(session_id)
            .map(|tx| tx.subscribe())
    }

    pub async fn close_session(&self, id: &str) -> Result<(), AppError> {
        let live = self.get_live(id);
        if let Some(session) = live {
            session.close().await;
            self.sessions
                .write()
                .expect("session map lock poisoned")
                .remove(id);
            return Ok(());
        }

        let existing = db::sessions::get_by_id(&self.db, id)
            .await?
            .ok_or_else(|| AppError::NotFound("Sesi tidak ditemukan".into()))?;

        if let Some(ref tname) = existing.tmux_name {
            tmux::kill_session(tname);
        }
        if existing.status != "CLOSED" {
            db::sessions::update_status(&self.db, id, "CLOSED", true).await?;
        }
        Ok(())
    }

    /// Graceful shutdown server: flush semua batcher aktif dan detach klien tmux
    /// tanpa menandai sesi tmux sebagai CLOSED di DB.
    pub async fn shutdown_graceful(&self) {
        let active: Vec<Arc<LiveSession>> = self
            .sessions
            .read()
            .expect("session map lock poisoned")
            .values()
            .cloned()
            .collect();

        for session in active {
            session.detach_for_shutdown().await;
        }
    }
}

/// Membuat byte penanda pemisah resume: reset terminal (`ESC c`) diikuti garis penanda waktu.
pub fn build_resume_marker(timestamp_utc: &str) -> Vec<u8> {
    format!("\x1bc\r\n\x1b[90m— sesi dilanjutkan {timestamp_utc} UTC —\x1b[0m\r\n").into_bytes()
}
