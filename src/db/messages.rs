use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, MySqlPool, QueryBuilder};

use crate::error::AppError;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct SessionMessageRecord {
    pub id: u64,
    pub session_id: String,
    pub seq: u64,
    pub direction: String,
    pub content: Option<String>,
    pub payload: Option<Vec<u8>>,
    pub created_at: NaiveDateTime,
}

#[derive(Debug, Clone)]
pub struct NewSessionMessage {
    pub session_id: String,
    pub seq: u64,
    pub direction: &'static str,
    pub content: Option<String>,
    pub payload: Option<Vec<u8>>,
}

pub async fn insert_batch(
    pool: &MySqlPool,
    messages: &[NewSessionMessage],
) -> Result<(), AppError> {
    if messages.is_empty() {
        return Ok(());
    }

    let mut qb = QueryBuilder::new(
        "INSERT INTO session_messages (session_id, seq, direction, content, payload) ",
    );
    qb.push_values(messages, |mut b, msg| {
        b.push_bind(&msg.session_id)
            .push_bind(msg.seq)
            .push_bind(msg.direction)
            .push_bind(&msg.content)
            .push_bind(&msg.payload);
    });
    qb.build().execute(pool).await?;
    Ok(())
}

pub async fn list_after_seq(
    pool: &MySqlPool,
    session_id: &str,
    after_seq: u64,
    limit: i64,
) -> Result<Vec<SessionMessageRecord>, AppError> {
    let rows = sqlx::query_as::<_, SessionMessageRecord>(
        "SELECT id, session_id, seq, direction, content, payload, created_at
         FROM session_messages
         WHERE session_id = ? AND seq > ?
         ORDER BY seq ASC
         LIMIT ?",
    )
    .bind(session_id)
    .bind(after_seq)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn max_seq(pool: &MySqlPool, session_id: &str) -> Result<u64, AppError> {
    let seq: Option<u64> = sqlx::query_scalar(
        "SELECT MAX(seq) FROM session_messages WHERE session_id = ?",
    )
    .bind(session_id)
    .fetch_one(pool)
    .await?;
    Ok(seq.unwrap_or(0))
}

pub async fn total_stored_bytes(pool: &MySqlPool, session_id: &str) -> Result<u64, AppError> {
    let total: Option<i64> = sqlx::query_scalar(
        "SELECT CAST(COALESCE(SUM(COALESCE(OCTET_LENGTH(payload), OCTET_LENGTH(content), 0)), 0) AS SIGNED)
         FROM session_messages
         WHERE session_id = ?",
    )
    .bind(session_id)
    .fetch_one(pool)
    .await?;
    Ok(total.unwrap_or(0).max(0) as u64)
}

/// Menghitung nilai `after_seq` awal agar replay tail tidak melebihi `max_bytes`.
pub async fn tail_after_seq_for_budget(
    pool: &MySqlPool,
    session_id: &str,
    max_bytes: usize,
) -> Result<u64, AppError> {
    if max_bytes == 0 {
        return Ok(0);
    }

    let rows: Vec<(u64, i64)> = sqlx::query_as(
        "SELECT seq, CAST(COALESCE(OCTET_LENGTH(payload), OCTET_LENGTH(content), 0) AS SIGNED) AS sz
         FROM session_messages
         WHERE session_id = ?
         ORDER BY seq DESC",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?;

    let mut acc: usize = 0;
    let mut oldest_included: Option<u64> = None;

    for (seq, sz) in rows {
        let len = sz.max(0) as usize;
        if oldest_included.is_some() && acc + len > max_bytes {
            break;
        }
        acc += len;
        oldest_included = Some(seq);
    }

    Ok(oldest_included.map(|s| s.saturating_sub(1)).unwrap_or(0))
}

/// Menghapus baris riwayat terlama hingga total ukuran byte <= `target_bytes`.
/// Nilai `seq` baris baru tetap melanjutkan secara monoton tanpa di-reset.
pub async fn prune_oldest_to_budget(
    pool: &MySqlPool,
    session_id: &str,
    target_bytes: usize,
) -> Result<u64, AppError> {
    let cutoff = tail_after_seq_for_budget(pool, session_id, target_bytes).await?;
    if cutoff == 0 {
        return Ok(0);
    }

    let res = sqlx::query(
        "DELETE FROM session_messages
         WHERE session_id = ? AND seq <= ?",
    )
    .bind(session_id)
    .bind(cutoff)
    .execute(pool)
    .await?;

    Ok(res.rows_affected())
}

/// Menghapus pesan sesi lama secara bertahap hanya untuk sesi yang sudah `CLOSED`
/// lebih lama dari `retention_days` dan tidak terkait dengan job aktif (`PENDING`/`PROCESSING`).
pub async fn delete_expired_closed_messages(
    pool: &MySqlPool,
    retention_days: u32,
    batch_limit: i64,
) -> Result<u64, AppError> {
    let days = retention_days.max(1) as i64;
    let limit = batch_limit.clamp(100, 10_000);

    let res = sqlx::query(
        "DELETE sm FROM session_messages sm
         INNER JOIN (
             SELECT m.id
             FROM session_messages m
             INNER JOIN sessions s ON s.id = m.session_id
             WHERE s.status = 'CLOSED'
               AND s.closed_at IS NOT NULL
               AND s.closed_at < DATE_SUB(UTC_TIMESTAMP(3), INTERVAL ? DAY)
               AND NOT EXISTS (
                   SELECT 1 FROM jobs j
                   WHERE j.session_id = s.id
                     AND j.status IN ('PENDING', 'PROCESSING')
               )
             ORDER BY m.id ASC
             LIMIT ?
         ) expired ON expired.id = sm.id",
    )
    .bind(days)
    .bind(limit)
    .execute(pool)
    .await?;

    Ok(res.rows_affected())
}
