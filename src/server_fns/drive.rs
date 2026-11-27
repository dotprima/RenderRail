use leptos::prelude::*;

use crate::protocol::DriveItemDto;

#[cfg(feature = "ssr")]
fn hydrate_drive_item(
    row: crate::db::drive::DriveItemRecord,
    workspace: &crate::workspace::ProjectWorkspace,
) -> DriveItemDto {
    use std::{fs, path::Path};

    use chrono::{DateTime, Utc};

    use crate::workspace::{fs::classify_viewer_kind, resolve_existing_in_root};

    let project_root = workspace.root().join(&row.project_dir_name);
    let name = Path::new(&row.rel_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&row.rel_path)
        .to_string();
    let ext = Path::new(&row.rel_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let live_meta = resolve_existing_in_root(&project_root, &row.rel_path)
        .ok()
        .and_then(|safe| fs::metadata(safe).ok());

    let (missing, is_dir, size_bytes, modified_at) = match live_meta {
        Some(meta) => {
            let dir = meta.is_dir();
            let size = if dir { 0 } else { meta.len() };
            let mtime = meta.modified().ok().map(|t| {
                let dt: DateTime<Utc> = t.into();
                dt.format("%Y-%m-%d %H:%M:%S").to_string()
            });
            (false, dir, size, mtime)
        }
        None => (true, row.is_dir, 0, None),
    };

    let viewer_kind = classify_viewer_kind(is_dir, &ext).to_string();

    DriveItemDto {
        id: row.id,
        project_id: row.project_id,
        project_name: row.project_name,
        project_dir_name: row.project_dir_name,
        rel_path: row.rel_path,
        name,
        label: row.label,
        is_dir,
        missing,
        size_bytes,
        modified_at,
        viewer_kind,
        ext,
        created_at: row.created_at.format("%Y-%m-%d %H:%M:%S").to_string(),
    }
}

#[server(ListDriveItems, "/api")]
pub async fn list_drive_items() -> Result<Vec<DriveItemDto>, ServerFnError> {
    use axum::http::HeaderMap;

    use crate::{db, state::AppState};

    let state = expect_context::<AppState>();
    let headers = leptos_axum::extract::<HeaderMap>().await?;
    state
        .auth
        .require_authenticated(&headers)
        .map_err(|e| e.into_server_fn_error())?;

    let rows = db::drive::list_all(&state.db)
        .await
        .map_err(|e| e.into_server_fn_error())?;

    let ws = state.workspace.clone();
    let hydrated = tokio::task::spawn_blocking(move || {
        rows.into_iter()
            .map(|r| hydrate_drive_item(r, &ws))
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|e| ServerFnError::new(format!("Gagal membaca status disk Drive: {e}")))?;

    Ok(hydrated)
}

#[server(ListProjectPinnedPaths, "/api")]
pub async fn list_project_pinned_paths(project_id: u64) -> Result<Vec<String>, ServerFnError> {
    use axum::http::HeaderMap;

    use crate::{db, state::AppState};

    let state = expect_context::<AppState>();
    let headers = leptos_axum::extract::<HeaderMap>().await?;
    state
        .auth
        .require_authenticated(&headers)
        .map_err(|e| e.into_server_fn_error())?;

    db::drive::list_paths_for_project(&state.db, project_id)
        .await
        .map_err(|e| e.into_server_fn_error())
}

#[server(PinDriveItem, "/api")]
pub async fn pin_drive_item(
    project_id: u64,
    rel_path: String,
    label: Option<String>,
) -> Result<DriveItemDto, ServerFnError> {
    use std::fs;

    use axum::http::HeaderMap;

    use crate::{
        db,
        error::AppError,
        state::AppState,
        workspace::{resolve_existing_in_root, validate_relative_path},
    };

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

    let normalized = validate_relative_path(&rel_path).map_err(|e| e.into_server_fn_error())?;
    let (_, project_root) = state
        .workspace
        .resolve_project_by_id(project_id)
        .await
        .map_err(|e| e.into_server_fn_error())?;

    let safe_path =
        resolve_existing_in_root(&project_root, &normalized).map_err(|e| e.into_server_fn_error())?;
    let meta = fs::metadata(&safe_path)
        .map_err(|_| AppError::NotFound("Path target tidak ditemukan di disk".into()).into_server_fn_error())?;
    let is_dir = meta.is_dir();

    if let Some(ref lbl) = label {
        if lbl.trim().chars().count() > 255 {
            return Err(
                AppError::BadRequest("Label maksimal 255 karakter".into()).into_server_fn_error()
            );
        }
    }

    let rec = db::drive::pin_idempotent(
        &state.db,
        project_id,
        &normalized,
        is_dir,
        label.as_deref(),
    )
    .await
    .map_err(|e| e.into_server_fn_error())?;

    Ok(hydrate_drive_item(rec, &state.workspace))
}

#[server(UnpinDriveItem, "/api")]
pub async fn unpin_drive_item(id: u64) -> Result<(), ServerFnError> {
    use axum::http::HeaderMap;

    use crate::{db, state::AppState};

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

    db::drive::unpin_by_id(&state.db, id)
        .await
        .map_err(|e| e.into_server_fn_error())?;
    Ok(())
}

#[server(UnpinDriveItemByPath, "/api")]
pub async fn unpin_drive_item_by_path(
    project_id: u64,
    rel_path: String,
) -> Result<(), ServerFnError> {
    use axum::http::HeaderMap;

    use crate::{db, state::AppState, workspace::validate_relative_path};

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

    let normalized = validate_relative_path(&rel_path).map_err(|e| e.into_server_fn_error())?;
    db::drive::unpin_by_path(&state.db, project_id, &normalized)
        .await
        .map_err(|e| e.into_server_fn_error())?;
    Ok(())
}
