use leptos::prelude::*;

#[server(CheckAuth, "/api")]
pub async fn check_auth() -> Result<bool, ServerFnError> {
    use axum::http::HeaderMap;

    use crate::state::AppState;

    let state = expect_context::<AppState>();
    let headers = leptos_axum::extract::<HeaderMap>().await?;
    Ok(state.auth.validate_headers(&headers))
}

#[server(Login, "/api")]
pub async fn login(password: String) -> Result<(), ServerFnError> {
    use axum::http::{header::SET_COOKIE, HeaderMap, HeaderValue};
    use leptos_axum::ResponseOptions;

    use crate::{auth::ClientIp, state::AppState};

    let state = expect_context::<AppState>();
    let client_ip = expect_context::<ClientIp>();
    let headers = leptos_axum::extract::<HeaderMap>().await?;
    let response = expect_context::<ResponseOptions>();

    state
        .auth
        .require_origin(&headers)
        .map_err(|e| e.into_server_fn_error())?;

    let set_cookie = state
        .auth
        .login(client_ip.0, password)
        .await
        .map_err(|e| e.into_server_fn_error())?;
    let header_val = HeaderValue::from_str(&set_cookie)
        .map_err(|e| ServerFnError::new(format!("Header cookie tidak valid: {e}")))?;
    response.insert_header(SET_COOKIE, header_val);
    Ok(())
}

#[server(Logout, "/api")]
pub async fn logout() -> Result<(), ServerFnError> {
    use axum::http::{header::SET_COOKIE, HeaderMap, HeaderValue};
    use leptos_axum::ResponseOptions;

    use crate::state::AppState;

    let state = expect_context::<AppState>();
    let headers = leptos_axum::extract::<HeaderMap>().await?;
    let response = expect_context::<ResponseOptions>();

    state
        .auth
        .require_origin(&headers)
        .map_err(|e| e.into_server_fn_error())?;

    let clear_cookie = state.auth.logout_cookie(&headers);
    let header_val = HeaderValue::from_str(&clear_cookie)
        .map_err(|e| ServerFnError::new(format!("Header cookie tidak valid: {e}")))?;
    response.insert_header(SET_COOKIE, header_val);
    Ok(())
}
