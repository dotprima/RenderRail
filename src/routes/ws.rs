use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, Query, State,
    },
    http::HeaderMap,
    response::Response,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::broadcast;

use crate::{
    db::{self, messages::SessionMessageRecord, sessions::SessionRecord},
    error::AppError,
    protocol::{ClientWsMessage, ServerWsMessage},
    pty::SessionEvent,
    state::AppState,
};

const REPLAY_PAGE_LIMIT: i64 = 64;

#[derive(Debug, Deserialize)]
pub struct WsQuery {
    #[serde(default)]
    pub last_seq: u64,
}

pub async fn session_ws(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Query(query): Query<WsQuery>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, AppError> {
    state.auth.require_authenticated(&headers)?;
    state.auth.require_origin(&headers)?;

    let session = db::sessions::get_by_id(&state.db, &session_id)
        .await?
        .ok_or_else(|| AppError::NotFound("Sesi tidak ditemukan".into()))?;

    let max_ws_bytes = state.config.server.max_ws_message_bytes;

    Ok(ws
        .max_message_size(max_ws_bytes)
        .max_frame_size(max_ws_bytes)
        .on_upgrade(move |socket| handle_socket(socket, state, session, query.last_seq)))
}

async fn handle_socket(
    socket: WebSocket,
    state: AppState,
    session: SessionRecord,
    initial_last_seq: u64,
) {
    let max_ws_bytes = state.config.server.max_ws_message_bytes;
    let (mut ws_tx, mut ws_rx) = socket.split();

    let live = state.sessions.get_live(&session.id);
    let mut live_rx = live.as_ref().map(|s| s.subscribe());

    let mut sent_seq = match send_replay(
        &mut ws_tx,
        &state,
        &session.id,
        initial_last_seq,
        &session.status,
        &session.kind,
        max_ws_bytes,
    )
    .await
    {
        Ok(seq) => seq,
        Err(()) => return,
    };

    if session.status != "OPEN" || live.is_none() {
        let status = if session.status == "OPEN" {
            "DISCONNECTED".to_string()
        } else {
            session.status.clone()
        };
        let _ = send_json(&mut ws_tx, &ServerWsMessage::Closed { status }, max_ws_bytes).await;
    }

    loop {
        tokio::select! {
            live_evt = recv_live(&mut live_rx), if live_rx.is_some() => {
                match live_evt {
                    Ok(SessionEvent::Message(msg)) => {
                        if msg.seq <= sent_seq {
                            continue;
                        }
                        if send_json(
                            &mut ws_tx,
                            &ServerWsMessage::Message {
                                seq: msg.seq,
                                direction: msg.direction,
                                content: msg.content,
                                data_b64: msg.data_b64,
                                created_at: msg.created_at,
                                replay: false,
                            },
                            max_ws_bytes,
                        ).await.is_err() {
                            break;
                        }
                        sent_seq = msg.seq;
                    }
                    Ok(SessionEvent::Closed { status }) => {
                        let _ = send_json(&mut ws_tx, &ServerWsMessage::Closed { status }, max_ws_bytes).await;
                        live_rx = None;
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(session_id = %session.id, skipped, "WS klien tertinggal, mengirim resync_required");
                        if send_json(
                            &mut ws_tx,
                            &ServerWsMessage::ResyncRequired { reason: "lagged".into() },
                            max_ws_bytes,
                        ).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        let _ = send_json(
                            &mut ws_tx,
                            &ServerWsMessage::Closed { status: "CLOSED".into() },
                            max_ws_bytes,
                        ).await;
                        live_rx = None;
                    }
                }
            }
            incoming = ws_rx.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        if text.len() > max_ws_bytes {
                            let _ = send_json(
                                &mut ws_tx,
                                &ServerWsMessage::Error { message: "Frame WebSocket melebihi batas ukuran".into() },
                                max_ws_bytes,
                            ).await;
                            continue;
                        }
                        let parsed = match serde_json::from_str::<ClientWsMessage>(&text) {
                            Ok(cmd) => cmd,
                            Err(_) => {
                                let _ = send_json(
                                    &mut ws_tx,
                                    &ServerWsMessage::Error { message: "Format pesan WebSocket tidak valid".into() },
                                    max_ws_bytes,
                                ).await;
                                continue;
                            }
                        };

                        match parsed {
                            ClientWsMessage::Sync { last_seq } => {
                                let current_status = db::sessions::get_by_id(&state.db, &session.id)
                                    .await
                                    .ok()
                                    .flatten()
                                    .map(|s| s.status)
                                    .unwrap_or_else(|| session.status.clone());
                                match send_replay(
                                    &mut ws_tx,
                                    &state,
                                    &session.id,
                                    last_seq,
                                    &current_status,
                                    &session.kind,
                                    max_ws_bytes,
                                ).await {
                                    Ok(replayed) => {
                                        sent_seq = sent_seq.max(replayed);
                                    }
                                    Err(()) => break,
                                }
                            }
                            ClientWsMessage::Input { data } => {
                                if session.kind != "INTERACTIVE" {
                                    let _ = send_json(
                                        &mut ws_tx,
                                        &ServerWsMessage::Error { message: "Sesi job bersifat read-only".into() },
                                        max_ws_bytes,
                                    ).await;
                                    continue;
                                }
                                if data.len() > max_ws_bytes {
                                    let _ = send_json(
                                        &mut ws_tx,
                                        &ServerWsMessage::Error { message: "Input melebihi batas ukuran".into() },
                                        max_ws_bytes,
                                    ).await;
                                    continue;
                                }
                                match state.sessions.get_live(&session.id) {
                                    Some(active) => {
                                        if let Err(err) = active.send_input(data).await {
                                            let _ = send_json(
                                                &mut ws_tx,
                                                &ServerWsMessage::Error { message: err.to_string() },
                                                max_ws_bytes,
                                            ).await;
                                        }
                                    }
                                    None => {
                                        let _ = send_json(
                                            &mut ws_tx,
                                            &ServerWsMessage::Error { message: "Sesi sudah tidak aktif".into() },
                                            max_ws_bytes,
                                        ).await;
                                    }
                                }
                            }
                            ClientWsMessage::Resize { cols, rows } => {
                                if session.kind == "INTERACTIVE" {
                                    if let Some(active) = state.sessions.get_live(&session.id) {
                                        let _ = active.resize(cols, rows).await;
                                    }
                                }
                            }
                            ClientWsMessage::Ping => {
                                if send_json(&mut ws_tx, &ServerWsMessage::Pong, max_ws_bytes).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if ws_tx.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
        }
    }
}

async fn recv_live(
    opt_rx: &mut Option<broadcast::Receiver<SessionEvent>>,
) -> Result<SessionEvent, broadcast::error::RecvError> {
    match opt_rx.as_mut() {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

async fn send_replay(
    ws_tx: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    state: &AppState,
    session_id: &str,
    from_seq: u64,
    status: &str,
    kind: &str,
    max_ws_bytes: usize,
) -> Result<u64, ()> {
    // Saat koneksi awal (`from_seq == 0`) pada sesi interaktif panjang, batasi replay ke tail
    // `replay_max_bytes` agar browser tidak hang.
    let start_after = if from_seq == 0 && kind == "INTERACTIVE" && state.config.pty.replay_max_bytes > 0 {
        db::messages::tail_after_seq_for_budget(
            &state.db,
            session_id,
            state.config.pty.replay_max_bytes,
        )
        .await
        .unwrap_or(0)
    } else {
        from_seq
    };

    send_json(
        ws_tx,
        &ServerWsMessage::ReplayStart {
            from_seq: start_after,
            status: status.to_string(),
            kind: kind.to_string(),
        },
        max_ws_bytes,
    )
    .await?;

    let mut cursor = start_after;
    loop {
        let rows = match db::messages::list_after_seq(&state.db, session_id, cursor, REPLAY_PAGE_LIMIT).await {
            Ok(rows) => rows,
            Err(err) => {
                tracing::error!(session_id, error = %err, "Gagal membaca replay dari MySQL");
                let _ = send_json(
                    ws_tx,
                    &ServerWsMessage::Error {
                        message: "Gagal memuat riwayat sesi".into(),
                    },
                    max_ws_bytes,
                )
                .await;
                return Err(());
            }
        };

        if rows.is_empty() {
            break;
        }

        for row in rows {
            send_record(ws_tx, &row, kind, max_ws_bytes).await?;
            cursor = row.seq;
        }
    }

    send_json(ws_tx, &ServerWsMessage::ReplayEnd { last_seq: cursor }, max_ws_bytes).await?;
    Ok(cursor)
}

async fn send_record(
    ws_tx: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    row: &SessionMessageRecord,
    kind: &str,
    max_ws_bytes: usize,
) -> Result<(), ()> {
    let created_at = row.created_at.format("%Y-%m-%d %H:%M:%S%.3f").to_string();

    if kind == "INTERACTIVE" {
        let raw_bytes: &[u8] = if let Some(ref p) = row.payload {
            p.as_slice()
        } else if let Some(ref c) = row.content {
            c.as_bytes()
        } else {
            &[]
        };

        let encoded = BASE64.encode(raw_bytes);
        let msg = ServerWsMessage::Message {
            seq: row.seq,
            direction: row.direction.clone(),
            content: None,
            data_b64: Some(encoded),
            created_at,
            replay: true,
        };
        send_json(ws_tx, &msg, max_ws_bytes).await
    } else {
        let msg = ServerWsMessage::Message {
            seq: row.seq,
            direction: row.direction.clone(),
            content: row.content.clone(),
            data_b64: None,
            created_at,
            replay: true,
        };
        send_json(ws_tx, &msg, max_ws_bytes).await
    }
}

async fn send_json(
    ws_tx: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    payload: &ServerWsMessage,
    max_ws_bytes: usize,
) -> Result<(), ()> {
    let json = serde_json::to_string(payload).map_err(|_| ())?;
    if json.len() > max_ws_bytes {
        tracing::warn!(
            len = json.len(),
            max_ws_bytes,
            "Frame keluar melebihi batas ukuran WS"
        );
        return Err(());
    }
    ws_tx.send(Message::Text(json.into())).await.map_err(|_| ())
}
