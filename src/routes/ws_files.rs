use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, State,
    },
    http::HeaderMap,
    response::Response,
};
use tokio::sync::broadcast;

use crate::{
    error::AppError,
    protocol::FileWatchServerMsg,
    state::AppState,
    workspace::watcher::ProjectWatchSubscription,
};

pub async fn project_files_ws(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Path(project_id): Path<u64>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    state.auth.require_authenticated(&headers)?;
    state.auth.require_origin(&headers)?;

    let (_, project_root) = state.workspace.resolve_project_by_id(project_id).await?;
    let subscription = state.watchers.subscribe(project_id, &project_root)?;
    let max_frame = state.config.server.max_ws_message_bytes;

    Ok(ws
        .max_message_size(max_frame)
        .max_frame_size(max_frame)
        .on_upgrade(move |socket| handle_files_socket(socket, subscription)))
}

async fn handle_files_socket(mut socket: WebSocket, mut sub: ProjectWatchSubscription) {
    if send_json(
        &mut socket,
        &FileWatchServerMsg::Ready {
            mode: sub.mode.to_string(),
        },
    )
    .await
    .is_err()
    {
        return;
    }

    loop {
        tokio::select! {
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Text(txt))) => {
                        if txt.trim().eq_ignore_ascii_case("ping")
                            || txt.contains("\"ping\"")
                        {
                            if send_json(&mut socket, &FileWatchServerMsg::Pong).await.is_err() {
                                break;
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
            ev = sub.rx.recv() => {
                match ev {
                    Ok(event) => {
                        if send_json(&mut socket, &FileWatchServerMsg::Event { event }).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if send_json(&mut socket, &FileWatchServerMsg::Resync).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
}

async fn send_json(socket: &mut WebSocket, msg: &FileWatchServerMsg) -> Result<(), ()> {
    let payload = serde_json::to_string(msg).map_err(|_| ())?;
    socket
        .send(Message::Text(payload.into()))
        .await
        .map_err(|_| ())
}
