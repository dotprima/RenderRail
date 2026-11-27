use std::sync::Arc;

use axum::extract::FromRef;
use leptos::config::LeptosOptions;
use sqlx::MySqlPool;

use crate::{
    agy_check::AgyHealthMonitor, auth::AuthService, config::AppConfig, installer::AgyInstaller,
    pty::SessionManager, worker::JobWorker, workspace::{ProjectWatcherHub, ProjectWorkspace},
};

#[derive(Clone, FromRef)]
pub struct AppState {
    pub leptos_options: LeptosOptions,
    pub config: Arc<AppConfig>,
    pub db: MySqlPool,
    pub auth: Arc<AuthService>,
    pub agy_health: Arc<AgyHealthMonitor>,
    pub workspace: Arc<ProjectWorkspace>,
    pub watchers: Arc<ProjectWatcherHub>,
    pub sessions: Arc<SessionManager>,
    pub worker: Arc<JobWorker>,
    pub installer: Arc<AgyInstaller>,
}
