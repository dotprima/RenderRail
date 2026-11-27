use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

use chrono::Utc;
use sqlx::MySqlPool;
use tokio::sync::broadcast;

use crate::{
    config::AppConfig,
    db::{self, sessions::SessionRecord},
    error::AppError,
    pty::session::{LiveSession, SessionEvent},
};

pub struct SessionManager {
    sessions: Arc<RwLock<HashMap<String, Arc<LiveSession>>>>,
    readonly_streams: Arc<RwLock<HashMap<String, broadcast::Sender<SessionEvent>>>>,
    db: MySqlPool,
    config: Arc<AppConfig>,
}

impl SessionManager {
    pub fn new(db: MySqlPool, config: Arc<AppConfig>) -> Self {
        Self {
            sessions: Arc::new(RwLock::new(HashMap::new())),
            readonly_streams: Arc::new(RwLock::new(HashMap::new())),
            db,
            config,
        }
    }

    pub async fn create_interactive_session(
        &self,
        name: Option<String>,
    ) -> Result<SessionRecord, AppError> {
        let clean_name = name
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("Sesi {}", Utc::now().format("%Y-%m-%d %H:%M:%S")));

        if clean_name.len() > 255 {
            return Err(AppError::BadRequest(
                "Nama sesi maksimal 255 karakter".into(),
            ));
        }

        let record = db::sessions::create(&self.db, &clean_name, "INTERACTIVE", None).await?;
        let map_ref = self.sessions.clone();

        let live = match LiveSession::spawn_interactive(
            record.id.clone(),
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
                let _ = db::sessions::update_status(&self.db, &record.id, "CLOSED", true).await;
                return Err(err);
            }
        };

        self.sessions
            .write()
            .expect("session map lock poisoned")
            .insert(record.id.clone(), live);

        Ok(record)
    }

    pub fn get_live(&self, id: &str) -> Option<Arc<LiveSession>> {
        self.sessions
            .read()
            .expect("session map lock poisoned")
            .get(id)
            .cloned()
    }

    /// Mendaftarkan broadcast stream read-only untuk sesi `JOB` agar bisa ditonton live via WS.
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

        if existing.status != "CLOSED" {
            db::sessions::update_status(&self.db, id, "CLOSED", true).await?;
        }
        Ok(())
    }

    /// Flush semua batcher aktif saat shutdown server agar tidak ada output yang hilang.
    pub async fn shutdown_graceful(&self) {
        let active: Vec<Arc<LiveSession>> = self
            .sessions
            .read()
            .expect("session map lock poisoned")
            .values()
            .cloned()
            .collect();

        for session in active {
            session.flush().await;
        }
    }
}
