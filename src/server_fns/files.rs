use leptos::prelude::*;

use crate::protocol::{DirListDto, FileEntryDto, TextPreviewDto};

#[server(ListProjectFiles, "/api")]
pub async fn list_project_files(
    project_id: u64,
    rel_dir: Option<String>,
) -> Result<DirListDto, ServerFnError> {
    use axum::http::HeaderMap;

    use crate::{state::AppState, workspace};

    let state = expect_context::<AppState>();
    let headers = leptos_axum::extract::<HeaderMap>().await?;
    state
        .auth
        .require_authenticated(&headers)
        .map_err(|e| e.into_server_fn_error())?;

    let (_, project_root) = state
        .workspace
        .resolve_project_by_id(project_id)
        .await
        .map_err(|e| e.into_server_fn_error())?;

    let dir = rel_dir.unwrap_or_default();
    let ignore = state.config.workspace.watch_ignore.clone();
    let max_entries = state.config.workspace.max_dir_entries;

    tokio::task::spawn_blocking(move || {
        workspace::list_dir_entries(project_id, &project_root, &dir, &ignore, max_entries)
    })
    .await
    .map_err(|e| ServerFnError::new(format!("Gagal membaca daftar file: {e}")))?
    .map_err(|e| e.into_server_fn_error())
}

#[server(StatProjectFile, "/api")]
pub async fn stat_project_file(
    project_id: u64,
    rel_path: String,
) -> Result<FileEntryDto, ServerFnError> {
    use axum::http::HeaderMap;

    use crate::{state::AppState, workspace};

    let state = expect_context::<AppState>();
    let headers = leptos_axum::extract::<HeaderMap>().await?;
    state
        .auth
        .require_authenticated(&headers)
        .map_err(|e| e.into_server_fn_error())?;

    let (_, project_root) = state
        .workspace
        .resolve_project_by_id(project_id)
        .await
        .map_err(|e| e.into_server_fn_error())?;

    tokio::task::spawn_blocking(move || workspace::stat_entry(&project_root, &rel_path))
        .await
        .map_err(|e| ServerFnError::new(format!("Gagal membaca stat file: {e}")))?
        .map_err(|e| e.into_server_fn_error())
}

#[server(ReadProjectTextFile, "/api")]
pub async fn read_project_text_file(
    project_id: u64,
    rel_path: String,
) -> Result<TextPreviewDto, ServerFnError> {
    use axum::http::HeaderMap;

    use crate::{state::AppState, workspace};

    let state = expect_context::<AppState>();
    let headers = leptos_axum::extract::<HeaderMap>().await?;
    state
        .auth
        .require_authenticated(&headers)
        .map_err(|e| e.into_server_fn_error())?;

    let (_, project_root) = state
        .workspace
        .resolve_project_by_id(project_id)
        .await
        .map_err(|e| e.into_server_fn_error())?;

    let max_bytes = state.config.workspace.max_text_preview_bytes;
    tokio::task::spawn_blocking(move || {
        workspace::read_text_preview(&project_root, &rel_path, max_bytes)
    })
    .await
    .map_err(|e| ServerFnError::new(format!("Gagal membaca preview file: {e}")))?
    .map_err(|e| e.into_server_fn_error())
}
