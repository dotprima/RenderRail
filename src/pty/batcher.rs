use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use chrono::Utc;
use sqlx::MySqlPool;
use tokio::{
    sync::{broadcast, mpsc, oneshot},
    time::{self, MissedTickBehavior},
};

use crate::{
    db::{self, messages::NewSessionMessage},
    error::AppError,
    protocol::SessionMessageDto,
    pty::session::SessionEvent,
};

pub enum BatchInput {
    Output(String),
    Input(String),
    Flush(oneshot::Sender<()>),
    CloseAndFlush {
        status: String,
        done: oneshot::Sender<()>,
    },
}

struct PendingEntry {
    direction: &'static str,
    content: String,
}

pub struct BatcherHandle {
    pub tx: mpsc::Sender<BatchInput>,
    pub dropped_bytes: Arc<AtomicUsize>,
}

/// Menjalankan satu penulis `seq` tunggal per sesi.
/// Menggabungkan chunk output (coalescing) hingga `flush_interval_ms` atau `flush_max_bytes`,
/// menulis ke MySQL `session_messages`, lalu mem-broadcast event ke klien WebSocket.
pub async fn spawn_batcher(
    session_id: String,
    db: MySqlPool,
    events_tx: broadcast::Sender<SessionEvent>,
    flush_interval_ms: u64,
    flush_max_bytes: usize,
    max_chunk_bytes: usize,
    channel_capacity: usize,
) -> Result<BatcherHandle, AppError> {
    let initial_seq = db::messages::max_seq(&db, &session_id).await? + 1;
    let (tx, mut rx) = mpsc::channel::<BatchInput>(channel_capacity.max(16));
    let dropped_bytes = Arc::new(AtomicUsize::new(0));
    let dropped_ref = dropped_bytes.clone();

    let flush_limit = flush_max_bytes.min(max_chunk_bytes).max(1024);
    let interval_ms = flush_interval_ms.clamp(25, 250);

    tokio::spawn(async move {
        let mut next_seq = initial_seq;
        let mut pending: Vec<PendingEntry> = Vec::new();
        let mut pending_bytes: usize = 0;

        let mut ticker = time::interval(Duration::from_millis(interval_ms));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    append_dropped_notice(&dropped_ref, &mut pending, &mut pending_bytes, flush_limit);
                    if !pending.is_empty() {
                        flush_pending(&db, &session_id, &events_tx, &mut next_seq, &mut pending, &mut pending_bytes).await;
                    }
                }
                maybe_item = rx.recv() => {
                    match maybe_item {
                        Some(BatchInput::Output(text)) => {
                            append_dropped_notice(&dropped_ref, &mut pending, &mut pending_bytes, flush_limit);
                            push_entry(&mut pending, &mut pending_bytes, "out", text, flush_limit);
                            if pending_bytes >= flush_limit {
                                flush_pending(&db, &session_id, &events_tx, &mut next_seq, &mut pending, &mut pending_bytes).await;
                            }
                        }
                        Some(BatchInput::Input(text)) => {
                            append_dropped_notice(&dropped_ref, &mut pending, &mut pending_bytes, flush_limit);
                            push_entry(&mut pending, &mut pending_bytes, "in", text, flush_limit);
                            flush_pending(&db, &session_id, &events_tx, &mut next_seq, &mut pending, &mut pending_bytes).await;
                        }
                        Some(BatchInput::Flush(done)) => {
                            drain_ready(&mut rx, &dropped_ref, &mut pending, &mut pending_bytes, flush_limit);
                            flush_pending(&db, &session_id, &events_tx, &mut next_seq, &mut pending, &mut pending_bytes).await;
                            let _ = done.send(());
                        }
                        Some(BatchInput::CloseAndFlush { status, done }) => {
                            drain_ready(&mut rx, &dropped_ref, &mut pending, &mut pending_bytes, flush_limit);
                            flush_pending(&db, &session_id, &events_tx, &mut next_seq, &mut pending, &mut pending_bytes).await;
                            let _ = events_tx.send(SessionEvent::Closed { status });
                            let _ = done.send(());
                            break;
                        }
                        None => {
                            append_dropped_notice(&dropped_ref, &mut pending, &mut pending_bytes, flush_limit);
                            flush_pending(&db, &session_id, &events_tx, &mut next_seq, &mut pending, &mut pending_bytes).await;
                            break;
                        }
                    }
                }
            }
        }
    });

    Ok(BatcherHandle { tx, dropped_bytes })
}

fn drain_ready(
    rx: &mut mpsc::Receiver<BatchInput>,
    dropped_ref: &AtomicUsize,
    pending: &mut Vec<PendingEntry>,
    pending_bytes: &mut usize,
    max_chunk_bytes: usize,
) {
    append_dropped_notice(dropped_ref, pending, pending_bytes, max_chunk_bytes);
    while let Ok(item) = rx.try_recv() {
        match item {
            BatchInput::Output(text) => {
                push_entry(pending, pending_bytes, "out", text, max_chunk_bytes);
            }
            BatchInput::Input(text) => {
                push_entry(pending, pending_bytes, "in", text, max_chunk_bytes);
            }
            BatchInput::Flush(done) => {
                let _ = done.send(());
            }
            BatchInput::CloseAndFlush { done, .. } => {
                let _ = done.send(());
            }
        }
    }
}

fn append_dropped_notice(
    dropped_ref: &AtomicUsize,
    pending: &mut Vec<PendingEntry>,
    pending_bytes: &mut usize,
    max_chunk_bytes: usize,
) {
    let dropped = dropped_ref.swap(0, Ordering::AcqRel);
    if dropped > 0 {
        tracing::warn!(dropped_bytes = dropped, "Buffer reader PTY penuh, sebagian output dilewati");
        let notice = format!("\n[renderrail: buffer output penuh, {dropped} byte dilewati]\n");
        push_entry(pending, pending_bytes, "out", notice, max_chunk_bytes);
    }
}

fn push_entry(
    pending: &mut Vec<PendingEntry>,
    pending_bytes: &mut usize,
    direction: &'static str,
    text: String,
    max_chunk_bytes: usize,
) {
    if text.is_empty() {
        return;
    }

    for piece in split_utf8_chunks(&text, max_chunk_bytes) {
        if direction == "out" {
            if let Some(last) = pending.last_mut() {
                if last.direction == "out" && last.content.len() + piece.len() <= max_chunk_bytes {
                    last.content.push_str(piece);
                    *pending_bytes += piece.len();
                    continue;
                }
            }
        }
        *pending_bytes += piece.len();
        pending.push(PendingEntry {
            direction,
            content: piece.to_string(),
        });
    }
}

async fn flush_pending(
    db: &MySqlPool,
    session_id: &str,
    events_tx: &broadcast::Sender<SessionEvent>,
    next_seq: &mut u64,
    pending: &mut Vec<PendingEntry>,
    pending_bytes: &mut usize,
) {
    if pending.is_empty() {
        return;
    }

    let entries = std::mem::take(pending);
    *pending_bytes = 0;

    let now_str = Utc::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string();
    let mut rows = Vec::with_capacity(entries.len());
    let mut dtos = Vec::with_capacity(entries.len());

    let start_seq = *next_seq;
    for entry in entries {
        let seq = *next_seq;
        *next_seq += 1;
        dtos.push(SessionMessageDto {
            seq,
            direction: entry.direction.to_string(),
            content: entry.content.clone(),
            created_at: now_str.clone(),
        });
        rows.push(NewSessionMessage {
            session_id: session_id.to_string(),
            seq,
            direction: entry.direction,
            content: entry.content,
        });
    }

    if let Err(err) = db::messages::insert_batch(db, &rows).await {
        tracing::error!(
            session_id,
            start_seq,
            count = rows.len(),
            error = %err,
            "Gagal menyimpan batch session_messages ke MySQL"
        );
        // Kembalikan next_seq agar tidak membuat lompatan permanen bila insert gagal.
        *next_seq = start_seq;
        return;
    }

    for dto in dtos {
        let _ = events_tx.send(SessionEvent::Message(dto));
    }
}

pub fn split_utf8_chunks(s: &str, max_bytes: usize) -> Vec<&str> {
    if s.len() <= max_bytes || max_bytes == 0 {
        return vec![s];
    }

    let mut chunks = Vec::new();
    let mut start = 0;
    while start < s.len() {
        let mut end = (start + max_bytes).min(s.len());
        while end > start && !s.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            // Pastikan maju minimal satu karakter bila max_bytes < ukuran char UTF-8.
            if let Some(ch) = s[start..].chars().next() {
                end = start + ch.len_utf8();
            } else {
                break;
            }
        }
        chunks.push(&s[start..end]);
        start = end;
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::split_utf8_chunks;

    #[test]
    fn splits_multibyte_utf8_on_char_boundaries() {
        let text = "halo✓dunia✓test";
        let chunks = split_utf8_chunks(text, 6);
        assert_eq!(chunks.concat(), text);
        assert!(chunks.iter().all(|c| c.len() <= 6));
    }
}
