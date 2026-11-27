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
    pub project_name: Option<String>,
    pub project_dir_name: Option<String>,
    pub created_at: NaiveDateTime,
    pub closed_at: Option<NaiveDateTime>,
}

const SESSION_SELECT: &str = "
    SELECT
        s.id,
        s.name,
        s.kind,
        s.status,
        s.tmux_name,
        s.project_id,
        p.name AS project_name,
        p.dir_name AS project_dir_name,
        s.created_at,
        s.closed_at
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
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO sessions (id, name, kind, status, tmux_name, project_id)
         VALUES (?, ?, ?, 'OPEN', ?, ?)",
    )
    .bind(&id)
    .bind(name)
    .bind(kind)
    .bind(tmux_name)
    .bind(project_id)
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
