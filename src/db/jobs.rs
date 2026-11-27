use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, MySqlPool};
use uuid::Uuid;

use crate::error::AppError;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct JobRecord {
    pub id: String,
    pub session_id: Option<String>,
    pub project_id: Option<u64>,
    pub project_name: Option<String>,
    pub project_dir_name: Option<String>,
    pub prompt: String,
    pub status: String,
    pub attempts: u32,
    pub max_attempts: u32,
    pub output_path: Option<String>,
    pub auto_pin_output: bool,
    pub error: Option<String>,
    pub created_at: NaiveDateTime,
    pub started_at: Option<NaiveDateTime>,
    pub finished_at: Option<NaiveDateTime>,
}

const JOB_SELECT: &str = "
    SELECT
        j.id,
        j.session_id,
        j.project_id,
        p.name AS project_name,
        p.dir_name AS project_dir_name,
        j.prompt,
        j.status,
        j.attempts,
        j.max_attempts,
        j.output_path,
        j.auto_pin_output,
        j.error,
        j.created_at,
        j.started_at,
        j.finished_at
    FROM jobs j
    LEFT JOIN projects p ON p.id = j.project_id
";

pub async fn create(
    pool: &MySqlPool,
    prompt: &str,
    max_attempts: u32,
    project_id: Option<u64>,
    auto_pin_output: bool,
) -> Result<JobRecord, AppError> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO jobs (id, project_id, prompt, status, attempts, max_attempts, auto_pin_output)
         VALUES (?, ?, ?, 'PENDING', 0, ?, ?)",
    )
    .bind(&id)
    .bind(project_id)
    .bind(prompt)
    .bind(max_attempts)
    .bind(auto_pin_output)
    .execute(pool)
    .await?;

    get_by_id(pool, &id)
        .await?
        .ok_or_else(|| AppError::Internal("Job baru tidak ditemukan setelah insert".into()))
}

pub async fn get_by_id(pool: &MySqlPool, id: &str) -> Result<Option<JobRecord>, AppError> {
    let sql = format!("{JOB_SELECT} WHERE j.id = ?");
    let row = sqlx::query_as::<_, JobRecord>(&sql)
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row)
}

pub async fn list(
    pool: &MySqlPool,
    status_filter: Option<&str>,
    limit: i64,
) -> Result<Vec<JobRecord>, AppError> {
    let rows = if let Some(status) = status_filter {
        let sql = format!("{JOB_SELECT} WHERE j.status = ? ORDER BY j.created_at DESC LIMIT ?");
        sqlx::query_as::<_, JobRecord>(&sql)
            .bind(status)
            .bind(limit)
            .fetch_all(pool)
            .await?
    } else {
        let sql = format!("{JOB_SELECT} ORDER BY j.created_at DESC LIMIT ?");
        sqlx::query_as::<_, JobRecord>(&sql)
            .bind(limit)
            .fetch_all(pool)
            .await?
    };
    Ok(rows)
}

pub async fn claim_next_pending(pool: &MySqlPool) -> Result<Option<JobRecord>, AppError> {
    let mut tx = pool.begin().await?;
    let next_id: Option<String> = sqlx::query_scalar(
        "SELECT id
         FROM jobs
         WHERE status = 'PENDING'
         ORDER BY created_at ASC
         LIMIT 1
         FOR UPDATE SKIP LOCKED",
    )
    .fetch_optional(&mut *tx)
    .await?;

    let Some(job_id) = next_id else {
        tx.commit().await?;
        return Ok(None);
    };

    sqlx::query(
        "UPDATE jobs
         SET status = 'PROCESSING',
             attempts = attempts + 1,
             started_at = CURRENT_TIMESTAMP(3),
             finished_at = NULL,
             error = NULL
         WHERE id = ?",
    )
    .bind(&job_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    get_by_id(pool, &job_id).await
}

pub async fn attach_session(
    pool: &MySqlPool,
    job_id: &str,
    session_id: &str,
) -> Result<(), AppError> {
    sqlx::query("UPDATE jobs SET session_id = ? WHERE id = ?")
        .bind(session_id)
        .bind(job_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn mark_completed(
    pool: &MySqlPool,
    job_id: &str,
    output_path: Option<&str>,
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE jobs
         SET status = 'COMPLETED',
             output_path = ?,
             error = NULL,
             finished_at = CURRENT_TIMESTAMP(3)
         WHERE id = ? AND status = 'PROCESSING'",
    )
    .bind(output_path)
    .bind(job_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn mark_failed(pool: &MySqlPool, job_id: &str, error_msg: &str) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE jobs
         SET status = 'FAILED',
             error = ?,
             finished_at = CURRENT_TIMESTAMP(3)
         WHERE id = ? AND status = 'PROCESSING'",
    )
    .bind(error_msg)
    .bind(job_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn requeue_for_retry(
    pool: &MySqlPool,
    job_id: &str,
    last_error: &str,
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE jobs
         SET status = 'PENDING',
             error = ?,
             finished_at = NULL
         WHERE id = ? AND status = 'PROCESSING'",
    )
    .bind(last_error)
    .bind(job_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn mark_cancelled(pool: &MySqlPool, job_id: &str) -> Result<u64, AppError> {
    let res = sqlx::query(
        "UPDATE jobs
         SET status = 'CANCELLED',
             finished_at = CURRENT_TIMESTAMP(3)
         WHERE id = ? AND status IN ('PENDING', 'PROCESSING')",
    )
    .bind(job_id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

pub async fn clear_output_path(pool: &MySqlPool, job_id: &str) -> Result<(), AppError> {
    sqlx::query("UPDATE jobs SET output_path = NULL WHERE id = ?")
        .bind(job_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Memulihkan job `PROCESSING` yatim saat server restart dalam satu transaksi:
/// - Jika `attempts < max_attempts`: kembalikan ke `PENDING` tanpa menambah `attempts`.
/// - Jika `attempts >= max_attempts`: tandai `FAILED` agar `max_attempts` tetap dihormati.
pub async fn recover_orphaned_processing(pool: &MySqlPool) -> Result<(u64, u64), AppError> {
    let mut tx = pool.begin().await?;

    let failed = sqlx::query(
        "UPDATE jobs
         SET status = 'FAILED',
             finished_at = CURRENT_TIMESTAMP(3),
             error = 'Job terhenti saat server restart dan mencapai batas max_attempts'
         WHERE status = 'PROCESSING' AND attempts >= max_attempts",
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();

    let requeued = sqlx::query(
        "UPDATE jobs
         SET status = 'PENDING',
             started_at = NULL,
             finished_at = NULL,
             error = 'Dipulihkan ke antrean setelah server restart'
         WHERE status = 'PROCESSING' AND attempts < max_attempts",
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();

    tx.commit().await?;
    Ok((requeued, failed))
}

pub async fn reset_for_manual_retry(pool: &MySqlPool, job_id: &str) -> Result<u64, AppError> {
    let res = sqlx::query(
        "UPDATE jobs
         SET status = 'PENDING',
             attempts = 0,
             output_path = NULL,
             error = NULL,
             started_at = NULL,
             finished_at = NULL
         WHERE id = ? AND status IN ('FAILED', 'CANCELLED')",
    )
    .bind(job_id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}
