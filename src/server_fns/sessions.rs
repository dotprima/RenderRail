use leptos::prelude::*;

use crate::protocol::{SessionDto, SessionMessageDto};

#[cfg(feature = "ssr")]
fn to_session_dto(row: crate::db::sessions::SessionRecord, full_permission_mode: bool) -> SessionDto {
    SessionDto {
        id: row.id,
        name: row.name,
        kind: row.kind,
        status: row.status,
        project_id: row.project_id,
        project_name: row.project_name,
        project_dir_name: row.project_dir_name,
        full_permission_mode,
        created_at: row.created_at.format("%Y-%m-%d %H:%M:%S").to_string(),
        closed_at: row
            .closed_at
            .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string()),
    }
}

#[cfg(feature = "ssr")]
fn to_message_dto(row: crate::db::messages::SessionMessageRecord) -> SessionMessageDto {
    use base64::{engine::general_purpose::STANDARD as BASE64, Engine};

    let data_b64 = row.payload.as_ref().map(|p| BASE64.encode(p));
    SessionMessageDto {
        seq: row.seq,
        direction: row.direction,
        content: row.content,
        data_b64,
        created_at: row.created_at.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
    }
}

#[server(ListSessions, "/api")]
pub async fn list_sessions(status_filter: Option<String>) -> Result<Vec<SessionDto>, ServerFnError> {
    use axum::http::HeaderMap;

    use crate::{db, state::AppState};

    let state = expect_context::<AppState>();
    let headers = leptos_axum::extract::<HeaderMap>().await?;
    state
        .auth
        .require_authenticated(&headers)
        .map_err(|e| e.into_server_fn_error())?;

    let normalized = status_filter
        .as_deref()
        .map(str::trim)
        .filter(|s| matches!(*s, "OPEN" | "CLOSED" | "DISCONNECTED"));

    let rows = db::sessions::list(&state.db, normalized, 100)
        .await
        .map_err(|e| e.into_server_fn_error())?;

    let full_perm = state.config.agy.interactive_full_permission();
    Ok(rows.into_iter().map(|r| to_session_dto(r, full_perm)).collect())
}

#[server(GetSession, "/api")]
pub async fn get_session(id: String) -> Result<SessionDto, ServerFnError> {
    use axum::http::HeaderMap;

    use crate::{db, error::AppError, state::AppState};

    let state = expect_context::<AppState>();
    let headers = leptos_axum::extract::<HeaderMap>().await?;
    state
        .auth
        .require_authenticated(&headers)
        .map_err(|e| e.into_server_fn_error())?;

    let row = db::sessions::get_by_id(&state.db, &id)
        .await
        .map_err(|e| e.into_server_fn_error())?
        .ok_or_else(|| AppError::NotFound("Sesi tidak ditemukan".into()).into_server_fn_error())?;

    let full_perm = if row.kind == "JOB" {
        state.config.agy.job_full_permission()
    } else if row.kind == "INTERACTIVE" {
        state.config.agy.interactive_full_permission()
    } else {
        false
    };
    Ok(to_session_dto(row, full_perm))
}

#[server(GetSessionHistory, "/api")]
pub async fn get_session_history(
    session_id: String,
    after_seq: u64,
    limit: Option<i64>,
) -> Result<Vec<SessionMessageDto>, ServerFnError> {
    use axum::http::HeaderMap;

    use crate::{db, state::AppState};

    let state = expect_context::<AppState>();
    let headers = leptos_axum::extract::<HeaderMap>().await?;
    state
        .auth
        .require_authenticated(&headers)
        .map_err(|e| e.into_server_fn_error())?;

    let capped = limit.unwrap_or(200).clamp(1, 500);
    let rows = db::messages::list_after_seq(&state.db, &session_id, after_seq, capped)
        .await
        .map_err(|e| e.into_server_fn_error())?;

    Ok(rows.into_iter().map(to_message_dto).collect())
}

#[server(CreateSession, "/api")]
pub async fn create_session(
    name: Option<String>,
    project_id: Option<u64>,
) -> Result<SessionDto, ServerFnError> {
    use axum::http::HeaderMap;

    use crate::state::AppState;

    let state = expect_context::<AppState>();
    let headers = leptos_axum::extract::<HeaderMap>().await?;
    state
        .auth
        .require_authenticated(&headers)
        .map_err(|e| e.into_server_fn_error())?;
    state
        .auth
        .require_origin(&headers)
        .map_err(|e| e.into_server_fn_error())?;

    let record = state
        .sessions
        .create_interactive_session(name, project_id)
        .await
        .map_err(|e| e.into_server_fn_error())?;

    let full_perm = state.config.agy.interactive_full_permission();
    Ok(to_session_dto(record, full_perm))
}

#[server(CloseSession, "/api")]
pub async fn close_session(id: String) -> Result<(), ServerFnError> {
    use axum::http::HeaderMap;

    use crate::state::AppState;

    let state = expect_context::<AppState>();
    let headers = leptos_axum::extract::<HeaderMap>().await?;
    state
        .auth
        .require_authenticated(&headers)
        .map_err(|e| e.into_server_fn_error())?;
    state
        .auth
        .require_origin(&headers)
        .map_err(|e| e.into_server_fn_error())?;

    state
        .sessions
        .close_session(&id)
        .await
        .map_err(|e| e.into_server_fn_error())?;

    Ok(())
}
