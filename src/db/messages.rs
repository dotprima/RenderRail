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
    pub content: String,
    pub created_at: NaiveDateTime,
}

#[derive(Debug, Clone)]
pub struct NewSessionMessage {
    pub session_id: String,
    pub seq: u64,
    pub direction: &'static str,
    pub content: String,
}

pub async fn insert_batch(
    pool: &MySqlPool,
    messages: &[NewSessionMessage],
) -> Result<(), AppError> {
    if messages.is_empty() {
        return Ok(());
    }

    let mut qb = QueryBuilder::new(
        "INSERT INTO session_messages (session_id, seq, direction, content) ",
    );
    qb.push_values(messages, |mut b, msg| {
        b.push_bind(&msg.session_id)
            .push_bind(msg.seq)
            .push_bind(msg.direction)
            .push_bind(&msg.content);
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
        "SELECT id, session_id, seq, direction, content, created_at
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
