use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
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
    Output(Vec<u8>),
    Input(Vec<u8>),
    Flush(oneshot::Sender<()>),
    CloseAndFlush {
        status: String,
        done: oneshot::Sender<()>,
    },
}

struct PendingEntry {
    direction: &'static str,
    bytes: Vec<u8>,
}

pub struct BatcherHandle {
    pub tx: mpsc::Sender<BatchInput>,
    pub dropped_bytes: Arc<AtomicUsize>,
}

/// Penulis `seq` tunggal per sesi interaktif.
/// Menyimpan byte mentah PTY ke kolom `payload` (LONGBLOB) secara batched dan
/// memangkas byte terlama saat melebihi `max_history_bytes`.
#[allow(clippy::too_many_arguments)]
pub async fn spawn_batcher(
    session_id: String,
    db: MySqlPool,
    events_tx: broadcast::Sender<SessionEvent>,
    flush_interval_ms: u64,
    flush_max_bytes: usize,
    max_chunk_bytes: usize,
    channel_capacity: usize,
    max_history_bytes: usize,
) -> Result<BatcherHandle, AppError> {
    let initial_seq = db::messages::max_seq(&db, &session_id).await? + 1;
    let initial_stored = db::messages::total_stored_bytes(&db, &session_id).await? as usize;

    let (tx, mut rx) = mpsc::channel::<BatchInput>(channel_capacity.max(16));
    let dropped_bytes = Arc::new(AtomicUsize::new(0));
    let dropped_ref = dropped_bytes.clone();

    let flush_limit = flush_max_bytes.min(max_chunk_bytes).max(1024);
    let interval_ms = flush_interval_ms.clamp(25, 250);

    tokio::spawn(async move {
        let mut next_seq = initial_seq;
        let mut stored_bytes = initial_stored;
        let mut pending: Vec<PendingEntry> = Vec::new();
        let mut pending_bytes: usize = 0;

        let mut ticker = time::interval(Duration::from_millis(interval_ms));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    append_dropped_notice(&dropped_ref, &mut pending, &mut pending_bytes, flush_limit);
                    if !pending.is_empty() {
                        flush_pending(
                            &db,
                            &session_id,
                            &events_tx,
                            &mut next_seq,
                            &mut stored_bytes,
                            max_history_bytes,
                            &mut pending,
                            &mut pending_bytes,
                        ).await;
                    }
                }
                maybe_item = rx.recv() => {
                    match maybe_item {
                        Some(BatchInput::Output(bytes)) => {
                            append_dropped_notice(&dropped_ref, &mut pending, &mut pending_bytes, flush_limit);
                            push_entry(&mut pending, &mut pending_bytes, "out", bytes, flush_limit);
                            if pending_bytes >= flush_limit {
                                flush_pending(
                                    &db,
                                    &session_id,
                                    &events_tx,
                                    &mut next_seq,
                                    &mut stored_bytes,
                                    max_history_bytes,
                                    &mut pending,
                                    &mut pending_bytes,
                                ).await;
                            }
                        }
                        Some(BatchInput::Input(bytes)) => {
                            append_dropped_notice(&dropped_ref, &mut pending, &mut pending_bytes, flush_limit);
                            push_entry(&mut pending, &mut pending_bytes, "in", bytes, flush_limit);
                            flush_pending(
                                &db,
                                &session_id,
                                &events_tx,
                                &mut next_seq,
                                &mut stored_bytes,
                                max_history_bytes,
                                &mut pending,
                                &mut pending_bytes,
                            ).await;
                        }
                        Some(BatchInput::Flush(done)) => {
                            drain_ready(&mut rx, &dropped_ref, &mut pending, &mut pending_bytes, flush_limit);
                            flush_pending(
                                &db,
                                &session_id,
                                &events_tx,
                                &mut next_seq,
                                &mut stored_bytes,
                                max_history_bytes,
                                &mut pending,
                                &mut pending_bytes,
                            ).await;
                            let _ = done.send(());
                        }
                        Some(BatchInput::CloseAndFlush { status, done }) => {
                            drain_ready(&mut rx, &dropped_ref, &mut pending, &mut pending_bytes, flush_limit);
                            flush_pending(
                                &db,
                                &session_id,
                                &events_tx,
                                &mut next_seq,
                                &mut stored_bytes,
                                max_history_bytes,
                                &mut pending,
                                &mut pending_bytes,
                            ).await;
                            let _ = events_tx.send(SessionEvent::Closed { status });
                            let _ = done.send(());
                            break;
                        }
                        None => {
                            append_dropped_notice(&dropped_ref, &mut pending, &mut pending_bytes, flush_limit);
                            flush_pending(
                                &db,
                                &session_id,
                                &events_tx,
                                &mut next_seq,
                                &mut stored_bytes,
                                max_history_bytes,
                                &mut pending,
                                &mut pending_bytes,
                            ).await;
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
            BatchInput::Output(bytes) => {
                push_entry(pending, pending_bytes, "out", bytes, max_chunk_bytes);
            }
            BatchInput::Input(bytes) => {
                push_entry(pending, pending_bytes, "in", bytes, max_chunk_bytes);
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
        tracing::warn!(
            dropped_bytes = dropped,
            "Buffer reader PTY penuh, sebagian output dilewati"
        );
        let notice = format!("\r\n[renderrail: buffer output penuh, {dropped} byte dilewati]\r\n")
            .into_bytes();
        push_entry(pending, pending_bytes, "out", notice, max_chunk_bytes);
    }
}

fn push_entry(
    pending: &mut Vec<PendingEntry>,
    pending_bytes: &mut usize,
    direction: &'static str,
    bytes: Vec<u8>,
    max_chunk_bytes: usize,
) {
    if bytes.is_empty() {
        return;
    }

    for piece in bytes.chunks(max_chunk_bytes.max(1)) {
        if direction == "out" {
            if let Some(last) = pending.last_mut() {
                if last.direction == "out" && last.bytes.len() + piece.len() <= max_chunk_bytes {
                    last.bytes.extend_from_slice(piece);
                    *pending_bytes += piece.len();
                    continue;
                }
            }
        }
        *pending_bytes += piece.len();
        pending.push(PendingEntry {
            direction,
            bytes: piece.to_vec(),
        });
    }
}

#[allow(clippy::too_many_arguments)]
async fn flush_pending(
    db: &MySqlPool,
    session_id: &str,
    events_tx: &broadcast::Sender<SessionEvent>,
    next_seq: &mut u64,
    stored_bytes: &mut usize,
    max_history_bytes: usize,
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
    let mut added_bytes: usize = 0;

    let start_seq = *next_seq;
    for entry in entries {
        let seq = *next_seq;
        *next_seq += 1;
        added_bytes += entry.bytes.len();

        let encoded = BASE64.encode(&entry.bytes);
        dtos.push(SessionMessageDto {
            seq,
            direction: entry.direction.to_string(),
            content: None,
            data_b64: Some(encoded),
            created_at: now_str.clone(),
        });
        rows.push(NewSessionMessage {
            session_id: session_id.to_string(),
            seq,
            direction: entry.direction,
            content: None,
            payload: Some(entry.bytes),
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
        *next_seq = start_seq;
        return;
    }

    *stored_bytes = stored_bytes.saturating_add(added_bytes);

    for dto in dtos {
        let _ = events_tx.send(SessionEvent::Message(dto));
    }

    if max_history_bytes > 0 && *stored_bytes > max_history_bytes {
        let target = (max_history_bytes * 4) / 5;
        match db::messages::prune_oldest_to_budget(db, session_id, target).await {
            Ok(pruned) => {
                if pruned > 0 {
                    tracing::debug!(session_id, pruned, "Memangkas riwayat sesi lama");
                }
                if let Ok(actual) = db::messages::total_stored_bytes(db, session_id).await {
                    *stored_bytes = actual as usize;
                }
            }
            Err(err) => {
                tracing::warn!(session_id, error = %err, "Gagal memangkas riwayat sesi lama");
            }
        }
    }
}
