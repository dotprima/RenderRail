use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, MySqlPool};
use uuid::Uuid;

use crate::error::AppError;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct SessionRecord {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub status: String,
    pub tmux_name: Option<String>,
    pub project_id: Option<u64>,
    pub agy_conversation_id: Option<String>,
    pub project_name: Option<String>,
    pub project_dir_name: Option<String>,
    pub project_interactive_session_count: i64,
    pub created_at: NaiveDateTime,
    pub closed_at: Option<NaiveDateTime>,
    pub resume_count: i32,
    pub last_resumed_at: Option<NaiveDateTime>,
}

const SESSION_SELECT: &str = "
    SELECT
        s.id,
        s.name,
        s.kind,
        s.status,
        s.tmux_name,
        s.project_id,
        s.agy_conversation_id,
        p.name AS project_name,
        p.dir_name AS project_dir_name,
        COALESCE(
            (SELECT COUNT(*) FROM sessions s2 WHERE s2.project_id = s.project_id AND s2.kind = 'INTERACTIVE'),
            0
        ) AS project_interactive_session_count,
        s.created_at,
        s.closed_at,
        s.resume_count,
        s.last_resumed_at
    FROM sessions s
    LEFT JOIN projects p ON p.id = s.project_id
";

pub async fn create(
    pool: &MySqlPool,
    name: &str,
    kind: &str,
    tmux_name: Option<&str>,
    project_id: Option<u64>,
) -> Result<SessionRecord, AppError> {
    create_with_conversation(pool, name, kind, tmux_name, project_id, None).await
}

pub async fn create_with_conversation(
    pool: &MySqlPool,
    name: &str,
    kind: &str,
    tmux_name: Option<&str>,
    project_id: Option<u64>,
    agy_conversation_id: Option<&str>,
) -> Result<SessionRecord, AppError> {
    let id = Uuid::new_v4().to_string();
    let clean_conv = agy_conversation_id
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().count() <= 64);

    sqlx::query(
        "INSERT INTO sessions (id, name, kind, status, tmux_name, project_id, agy_conversation_id)
         VALUES (?, ?, ?, 'OPEN', ?, ?, ?)",
    )
    .bind(&id)
    .bind(name)
    .bind(kind)
    .bind(tmux_name)
    .bind(project_id)
    .bind(clean_conv)
    .execute(pool)
    .await?;

    get_by_id(pool, &id)
        .await?
        .ok_or_else(|| AppError::Internal("Sesi baru tidak ditemukan setelah insert".into()))
}

pub async fn get_by_id(pool: &MySqlPool, id: &str) -> Result<Option<SessionRecord>, AppError> {
    let sql = format!("{SESSION_SELECT} WHERE s.id = ?");
    let row = sqlx::query_as::<_, SessionRecord>(&sql)
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row)
}

pub async fn list(
    pool: &MySqlPool,
    status_filter: Option<&str>,
    limit: i64,
) -> Result<Vec<SessionRecord>, AppError> {
    let rows = if let Some(status) = status_filter {
        let sql = format!("{SESSION_SELECT} WHERE s.status = ? ORDER BY s.created_at DESC LIMIT ?");
        sqlx::query_as::<_, SessionRecord>(&sql)
            .bind(status)
            .bind(limit)
            .fetch_all(pool)
            .await?
    } else {
        let sql = format!("{SESSION_SELECT} ORDER BY s.created_at DESC LIMIT ?");
        sqlx::query_as::<_, SessionRecord>(&sql)
            .bind(limit)
            .fetch_all(pool)
            .await?
    };
    Ok(rows)
}

pub async fn list_open_by_kind(
    pool: &MySqlPool,
    kind: &str,
) -> Result<Vec<SessionRecord>, AppError> {
    let sql = format!(
        "{SESSION_SELECT} WHERE s.status = 'OPEN' AND s.kind = ? ORDER BY s.created_at ASC"
    );
    let rows = sqlx::query_as::<_, SessionRecord>(&sql)
        .bind(kind)
        .fetch_all(pool)
        .await?;
    Ok(rows)
}

pub async fn close_orphaned_job_sessions(pool: &MySqlPool) -> Result<u64, AppError> {
    let res = sqlx::query(
        "UPDATE sessions
         SET status = 'CLOSED', closed_at = CURRENT_TIMESTAMP(3)
         WHERE status = 'OPEN' AND kind IN ('JOB', 'INSTALL')",
    )
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

pub async fn set_conversation_id(
    pool: &MySqlPool,
    id: &str,
    conversation_id: &str,
) -> Result<u64, AppError> {
    let trimmed = conversation_id.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 64 {
        return Ok(0);
    }
    let res = sqlx::query("UPDATE sessions SET agy_conversation_id = ? WHERE id = ?")
        .bind(trimmed)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected())
}

/// Mengklaim sesi interaktif secara atomik dari `CLOSED`/`DISCONNECTED` menjadi `OPEN`
/// agar klik ganda atau dua tab tidak memicu dua proses PTY bersamaan.
pub async fn claim_for_resume(pool: &MySqlPool, id: &str) -> Result<u64, AppError> {
    let res = sqlx::query(
        "UPDATE sessions
         SET status = 'OPEN',
             closed_at = NULL,
             resume_count = resume_count + 1,
             last_resumed_at = CURRENT_TIMESTAMP(3)
         WHERE id = ?
           AND kind = 'INTERACTIVE'
           AND status IN ('CLOSED', 'DISCONNECTED')",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Mengembalikan baris sesi bila spawn proses PTY gagal setelah klaim atomik.
pub async fn revert_resume_claim(
    pool: &MySqlPool,
    id: &str,
    prev_status: &str,
    prev_closed_at: Option<NaiveDateTime>,
    prev_last_resumed_at: Option<NaiveDateTime>,
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE sessions
         SET status = ?,
             closed_at = ?,
             resume_count = GREATEST(resume_count - 1, 0),
             last_resumed_at = ?
         WHERE id = ?",
    )
    .bind(prev_status)
    .bind(prev_closed_at)
    .bind(prev_last_resumed_at)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn update_status(
    pool: &MySqlPool,
    id: &str,
    status: &str,
    mark_closed: bool,
) -> Result<u64, AppError> {
    let res = if mark_closed {
        sqlx::query(
            "UPDATE sessions
             SET status = ?, closed_at = CURRENT_TIMESTAMP(3)
             WHERE id = ?",
        )
        .bind(status)
        .bind(id)
        .execute(pool)
        .await?
    } else {
        sqlx::query("UPDATE sessions SET status = ? WHERE id = ?")
            .bind(status)
            .bind(id)
            .execute(pool)
            .await?
    };
    Ok(res.rows_affected())
}
