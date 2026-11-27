use leptos::prelude::*;

use crate::protocol::SystemStatusDto;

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
