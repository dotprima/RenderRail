pub mod drive;
pub mod jobs;
pub mod messages;
pub mod projects;
pub mod sessions;
pub mod settings;

use std::time::Duration;

use sqlx::{mysql::MySqlPoolOptions, MySqlPool};

use crate::{config::DatabaseConfig, error::AppError};

pub async fn connect_and_migrate(cfg: &DatabaseConfig) -> Result<MySqlPool, AppError> {
    let pool = MySqlPoolOptions::new()
        .max_connections(cfg.max_connections)
        .acquire_timeout(Duration::from_secs(10))
        .connect(&cfg.url)
        .await?;

    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .map_err(|e| AppError::Internal(format!("Gagal menjalankan migrasi DB: {e}")))?;

    Ok(pool)
}

pub async fn health_check(pool: &MySqlPool) -> Result<(), AppError> {
    sqlx::query_scalar::<_, i64>("SELECT 1")
        .fetch_one(pool)
        .await?;
    Ok(())
}
