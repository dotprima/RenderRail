use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, MySqlPool};
use uuid::Uuid;

use crate::error::AppError;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct JobRecord {
    pub id: String,
    pub session_id: Option<String>,
    pub prompt: String,
    pub status: String,
    pub attempts: u32,
    pub max_attempts: u32,
    pub output_path: Option<String>,
    pub error: Option<String>,
    pub created_at: NaiveDateTime,
    pub started_at: Option<NaiveDateTime>,
    pub finished_at: Option<NaiveDateTime>,
}

pub async fn create(
    pool: &MySqlPool,
    prompt: &str,
    max_attempts: u32,
) -> Result<JobRecord, AppError> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO jobs (id, prompt, status, attempts, max_attempts)
         VALUES (?, ?, 'PENDING', 0, ?)",
    )
    .bind(&id)
    .bind(prompt)
    .bind(max_attempts)
    .execute(pool)
    .await?;

    get_by_id(pool, &id)
        .await?
        .ok_or_else(|| AppError::Internal("Job baru tidak ditemukan setelah insert".into()))
}

pub async fn get_by_id(pool: &MySqlPool, id: &str) -> Result<Option<JobRecord>, AppError> {
    let row = sqlx::query_as::<_, JobRecord>(
        "SELECT id, session_id, prompt, status, attempts, max_attempts, output_path, error,
                created_at, started_at, finished_at
         FROM jobs
         WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn list(pool: &MySqlPool, limit: i64) -> Result<Vec<JobRecord>, AppError> {
    let rows = sqlx::query_as::<_, JobRecord>(
        "SELECT id, session_id, prompt, status, attempts, max_attempts, output_path, error,
                created_at, started_at, finished_at
         FROM jobs
         ORDER BY created_at DESC
         LIMIT ?",
    )
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn claim_next_pending(pool: &MySqlPool) -> Result<Option<JobRecord>, AppError> {
    let mut tx = pool.begin().await?;
    let next = sqlx::query_as::<_, JobRecord>(
        "SELECT id, session_id, prompt, status, attempts, max_attempts, output_path, error,
                created_at, started_at, finished_at
         FROM jobs
         WHERE status = 'PENDING'
         ORDER BY created_at ASC
         LIMIT 1
         FOR UPDATE SKIP LOCKED",
    )
    .fetch_optional(&mut *tx)
    .await?;

    let Some(mut job) = next else {
        tx.commit().await?;
        return Ok(None);
    };

    sqlx::query(
        "UPDATE jobs
         SET status = 'PROCESSING',
             attempts = attempts + 1,
             started_at = CURRENT_TIMESTAMP(3),
             error = NULL
         WHERE id = ?",
    )
    .bind(&job.id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    job.status = "PROCESSING".to_string();
    job.attempts += 1;
    Ok(Some(job))
}
