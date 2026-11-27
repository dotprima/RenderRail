use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, MySqlPool};

use crate::error::AppError;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ProjectRecord {
    pub id: u64,
    pub dir_name: String,
    pub name: String,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

#[derive(Debug, Clone, FromRow)]
pub struct ProjectSummaryRow {
    pub id: u64,
    pub dir_name: String,
    pub name: String,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
    pub session_count: i64,
    pub job_count: i64,
    pub active_session_count: i64,
    pub active_job_count: i64,
}

pub async fn insert_placeholder(pool: &MySqlPool, temp_dir_name: &str) -> Result<u64, AppError> {
    let res = sqlx::query("INSERT INTO projects (dir_name, name) VALUES (?, ?)")
        .bind(temp_dir_name)
        .bind(temp_dir_name)
        .execute(pool)
        .await?;
    Ok(res.last_insert_id())
}

pub async fn finalize_allocation(
    pool: &MySqlPool,
    id: u64,
    dir_name: &str,
    name: &str,
) -> Result<(), AppError> {
    sqlx::query("UPDATE projects SET dir_name = ?, name = ? WHERE id = ?")
        .bind(dir_name)
        .bind(name)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn get_by_id(pool: &MySqlPool, id: u64) -> Result<Option<ProjectRecord>, AppError> {
    let row = sqlx::query_as::<_, ProjectRecord>(
        "SELECT id, dir_name, name, created_at, updated_at
         FROM projects
         WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn list_all(pool: &MySqlPool) -> Result<Vec<ProjectRecord>, AppError> {
    let rows = sqlx::query_as::<_, ProjectRecord>(
        "SELECT id, dir_name, name, created_at, updated_at
         FROM projects
         ORDER BY id DESC",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn list_with_counts(
    pool: &MySqlPool,
    limit: i64,
) -> Result<Vec<ProjectSummaryRow>, AppError> {
    let rows = sqlx::query_as::<_, ProjectSummaryRow>(
        "SELECT
             p.id,
             p.dir_name,
             p.name,
             p.created_at,
             p.updated_at,
             (SELECT COUNT(*) FROM sessions s WHERE s.project_id = p.id) AS session_count,
             (SELECT COUNT(*) FROM jobs j WHERE j.project_id = p.id) AS job_count,
             (SELECT COUNT(*) FROM sessions s WHERE s.project_id = p.id AND s.status = 'OPEN') AS active_session_count,
             (SELECT COUNT(*) FROM jobs j WHERE j.project_id = p.id AND j.status IN ('PENDING', 'PROCESSING')) AS active_job_count
         FROM projects p
         ORDER BY p.id DESC
         LIMIT ?",
    )
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn rename(pool: &MySqlPool, id: u64, new_name: &str) -> Result<u64, AppError> {
    let res = sqlx::query("UPDATE projects SET name = ? WHERE id = ?")
        .bind(new_name)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected())
}

pub async fn count_active_work(pool: &MySqlPool, project_id: u64) -> Result<(i64, i64), AppError> {
    let active_sessions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sessions WHERE project_id = ? AND status = 'OPEN'",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await?;

    let active_jobs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM jobs WHERE project_id = ? AND status IN ('PENDING', 'PROCESSING')",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await?;

    Ok((active_sessions, active_jobs))
}

pub async fn delete_by_id(pool: &MySqlPool, id: u64) -> Result<u64, AppError> {
    let res = sqlx::query("DELETE FROM projects WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected())
}
