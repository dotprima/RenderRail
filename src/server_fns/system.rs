use leptos::prelude::*;

use crate::protocol::{AgyStatusDto, SessionDto, SystemStatusDto};

#[server(GetSystemStatus, "/api")]
pub async fn get_system_status() -> Result<SystemStatusDto, ServerFnError> {
    use axum::http::HeaderMap;

    use crate::state::AppState;

    let state = expect_context::<AppState>();
    let headers = leptos_axum::extract::<HeaderMap>().await?;
    state
        .auth
        .require_authenticated(&headers)
        .map_err(|e| e.into_server_fn_error())?;

    Ok(state.agy_health.dto())
}

#[server(RecheckAgyAuth, "/api")]
pub async fn recheck_agy_auth() -> Result<SystemStatusDto, ServerFnError> {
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

    let _ = state.agy_health.check_now().await;
    if state.agy_health.is_worker_allowed() {
        state.worker.notify_new_job();
    }

    Ok(state.agy_health.dto())
}

#[server(GetAgyStatus, "/api")]
pub async fn get_agy_status() -> Result<AgyStatusDto, ServerFnError> {
    use axum::http::HeaderMap;

    use crate::state::AppState;

    let state = expect_context::<AppState>();
    let headers = leptos_axum::extract::<HeaderMap>().await?;
    state
        .auth
        .require_authenticated(&headers)
        .map_err(|e| e.into_server_fn_error())?;

    state
        .installer
        .status()
        .await
        .map_err(|e| e.into_server_fn_error())
}

#[server(StartAgyInstall, "/api")]
pub async fn start_agy_install() -> Result<SessionDto, ServerFnError> {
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

    let row = state
        .installer
        .start_install()
        .await
        .map_err(|e| e.into_server_fn_error())?;

    Ok(SessionDto {
        id: row.id,
        name: row.name,
        kind: row.kind,
        status: row.status,
        project_id: row.project_id,
        project_name: row.project_name,
        project_dir_name: row.project_dir_name,
        agy_conversation_id: row.agy_conversation_id,
        resume_count: row.resume_count.max(0) as u32,
        last_resumed_at: row
            .last_resumed_at
            .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string()),
        project_interactive_session_count: row.project_interactive_session_count,
        resume_uses_continue_flag: state.config.agy.resume_uses_continue_flag(),
        full_permission_mode: false,
        created_at: row.created_at.format("%Y-%m-%d %H:%M:%S").to_string(),
        closed_at: row
            .closed_at
            .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string()),
    })
}

#[server(CancelAgyInstall, "/api")]
pub async fn cancel_agy_install() -> Result<(), ServerFnError> {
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
        .installer
        .cancel_install()
        .await
        .map_err(|e| e.into_server_fn_error())
}

#[server(SetAgyBinaryOverride, "/api")]
pub async fn set_agy_binary_override(
    override_path: Option<String>,
) -> Result<AgyStatusDto, ServerFnError> {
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
        .installer
        .set_binary_override(override_path)
        .await
        .map_err(|e| e.into_server_fn_error())
}
