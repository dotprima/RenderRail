use std::time::Duration;

use sqlx::MySqlPool;
use tokio::sync::watch;

use crate::{config::CleanupConfig, db, error::AppError};

const CLEANUP_BATCH_SIZE: i64 = 5_000;

/// Menjalankan satu siklus pembersihan `session_messages` sesi `CLOSED` yang melewati retensi.
pub async fn run_cleanup_once(pool: &MySqlPool, retention_days: u32) -> Result<u64, AppError> {
    let mut total_deleted = 0u64;
    loop {
        let deleted =
            db::messages::delete_expired_closed_messages(pool, retention_days, CLEANUP_BATCH_SIZE)
                .await?;
        total_deleted += deleted;
        if deleted < CLEANUP_BATCH_SIZE as u64 {
            break;
        }
    }
    Ok(total_deleted)
}

pub fn spawn_cleanup_task(
    pool: MySqlPool,
    cfg: CleanupConfig,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    if !cfg.enabled {
        return;
    }

    let interval = Duration::from_secs(cfg.interval_hours.max(1) * 3600);
    let retention_days = cfg.retention_days.max(1);

    tokio::spawn(async move {
        tracing::info!(
            retention_days,
            interval_hours = cfg.interval_hours.max(1),
            "Task pembersih session_messages lama aktif"
        );

        loop {
            match run_cleanup_once(&pool, retention_days).await {
                Ok(deleted) if deleted > 0 => {
                    tracing::info!(deleted, retention_days, "Membersihkan session_messages lama");
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::warn!(error = %err, "Gagal membersihkan session_messages lama");
                }
            }

            tokio::select! {
                _ = tokio::time::sleep(interval) => {}
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
            }
        }
    });
}
