use leptos::prelude::*;

use crate::protocol::ProjectDto;

#[server(ListProjects, "/api")]
pub async fn list_projects() -> Result<Vec<ProjectDto>, ServerFnError> {
    use axum::http::HeaderMap;

    use crate::{db, state::AppState};

    let state = expect_context::<AppState>();
    let headers = leptos_axum::extract::<HeaderMap>().await?;
    state
        .auth
        .require_authenticated(&headers)
        .map_err(|e| e.into_server_fn_error())?;

    let rows = db::projects::list_with_counts(&state.db, 200)
        .await
        .map_err(|e| e.into_server_fn_error())?;

    let workspace = state.workspace.clone();
    let dtos = tokio::task::spawn_blocking(move || {
        rows.into_iter()
            .map(|r| {
                let stats = workspace.compute_dir_stats(&r.dir_name);
                ProjectDto {
                    id: r.id,
                    dir_name: r.dir_name,
                    name: r.name,
                    size_bytes: stats.size_bytes,
                    file_count: stats.file_count,
                    last_modified: stats
                        .last_modified
                        .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string()),
                    created_at: r.created_at.format("%Y-%m-%d %H:%M:%S").to_string(),
                    session_count: r.session_count,
                    job_count: r.job_count,
                    active_session_count: r.active_session_count,
                    active_job_count: r.active_job_count,
                    dir_missing: stats.dir_missing,
                }
            })
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|e| ServerFnError::new(format!("Gagal menghitung statistik project: {e}")))?;

    Ok(dtos)
}

#[server(RenameProject, "/api")]
pub async fn rename_project(id: u64, new_name: String) -> Result<(), ServerFnError> {
    use axum::http::HeaderMap;

    use crate::{db, error::AppError, state::AppState};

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

    let trimmed = new_name.trim();
    if trimmed.is_empty() {
        return Err(AppError::BadRequest("Nama project tidak boleh kosong".into()).into_server_fn_error());
    }
    if trimmed.chars().count() > 255 {
        return Err(
            AppError::BadRequest("Nama project maksimal 255 karakter".into()).into_server_fn_error(),
        );
    }

    let affected = db::projects::rename(&state.db, id, trimmed)
        .await
        .map_err(|e| e.into_server_fn_error())?;
    if affected == 0 {
        return Err(AppError::NotFound("Project tidak ditemukan".into()).into_server_fn_error());
    }

    Ok(())
}

#[server(DeleteProject, "/api")]
pub async fn delete_project(id: u64) -> Result<(), ServerFnError> {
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
        .workspace
        .delete_project_safe(id)
        .await
        .map_err(|e| e.into_server_fn_error())
}
