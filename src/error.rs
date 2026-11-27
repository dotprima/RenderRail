#[cfg(feature = "ssr")]
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
#[cfg(feature = "ssr")]
use serde_json::json;

#[cfg(feature = "ssr")]
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("Konfigurasi tidak valid: {0}")]
    Config(String),

    #[error("Tidak terautentikasi")]
    Unauthorized,

    #[error("Akses ditolak: {0}")]
    Forbidden(String),

    #[error("Terlalu banyak percobaan, coba lagi dalam {0} detik")]
    RateLimited(u64),

    #[error("Input tidak valid: {0}")]
    BadRequest(String),

    #[error("Data tidak ditemukan: {0}")]
    NotFound(String),

    #[error("Kesalahan database: {0}")]
    Database(#[from] sqlx::Error),

    #[error("Kesalahan internal: {0}")]
    Internal(String),
}

#[cfg(feature = "ssr")]
impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, message) = match &self {
            AppError::Config(msg) => (StatusCode::INTERNAL_SERVER_ERROR, msg.clone()),
            AppError::Unauthorized => (StatusCode::UNAUTHORIZED, self.to_string()),
            AppError::Forbidden(msg) => (StatusCode::FORBIDDEN, msg.clone()),
            AppError::RateLimited(_) => (StatusCode::TOO_MANY_REQUESTS, self.to_string()),
            AppError::BadRequest(msg) => (StatusCode::BAD_REQUEST, msg.clone()),
            AppError::NotFound(msg) => (StatusCode::NOT_FOUND, msg.clone()),
            AppError::Database(err) => {
                tracing::error!(error = %err, "Database error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Terjadi kesalahan database".to_string(),
                )
            }
            AppError::Internal(msg) => {
                tracing::error!(error = %msg, "Internal error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Terjadi kesalahan internal".to_string(),
                )
            }
        };

        (status, Json(json!({ "error": message }))).into_response()
    }
}

#[cfg(feature = "ssr")]
impl AppError {
    pub fn into_server_fn_error(self) -> leptos::prelude::ServerFnError {
        match self {
            AppError::Database(db_err) => {
                tracing::error!(error = %db_err, "ServerFn database error");
                leptos::prelude::ServerFnError::new("Terjadi kesalahan database")
            }
            AppError::Internal(msg) => {
                tracing::error!(error = %msg, "ServerFn internal error");
                leptos::prelude::ServerFnError::new("Terjadi kesalahan internal")
            }
            other => leptos::prelude::ServerFnError::new(other.to_string()),
        }
    }
}
