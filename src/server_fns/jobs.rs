use leptos::prelude::*;

use crate::protocol::JobDto;

#[cfg(feature = "ssr")]
fn to_job_dto(row: crate::db::jobs::JobRecord, full_permission_mode: bool) -> JobDto {
    use std::path::Path;

    let duration_secs = match (row.started_at, row.finished_at) {
        (Some(start), Some(end)) => Some((end - start).num_seconds().max(0)),
        (Some(start), None) => {
            let now = chrono::Utc::now().naive_utc();
            Some((now - start).num_seconds().max(0))
        }
        _ => None,
    };

    let output_filename = row.output_path.as_deref().and_then(|p| {
        Path::new(p)
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToString::to_string)
    });

    JobDto {
        id: row.id,
        session_id: row.session_id,
        project_id: row.project_id,
        project_name: row.project_name,
        project_dir_name: row.project_dir_name,
        prompt: row.prompt,
        status: row.status,
        attempts: row.attempts,
        max_attempts: row.max_attempts,
        has_output: row
            .output_path
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false),
        output_filename,
        auto_pin_output: row.auto_pin_output,
        full_permission_mode,
        error: row.error,
        created_at: row.created_at.format("%Y-%m-%d %H:%M:%S").to_string(),
        started_at: row
            .started_at
            .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string()),
        finished_at: row
            .finished_at
            .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string()),
        duration_secs,
    }
}

#[server(ListJobs, "/api")]
pub async fn list_jobs(status_filter: Option<String>) -> Result<Vec<JobDto>, ServerFnError> {
    use axum::http::HeaderMap;

    use crate::{db, state::AppState};

    let state = expect_context::<AppState>();
    let headers = leptos_axum::extract::<HeaderMap>().await?;
    state
        .auth
        .require_authenticated(&headers)
        .map_err(|e| e.into_server_fn_error())?;

    let normalized = status_filter.as_deref().map(str::trim).filter(|s| {
        matches!(
            *s,
            "PENDING" | "PROCESSING" | "COMPLETED" | "FAILED" | "CANCELLED"
        )
    });

    let rows = db::jobs::list(&state.db, normalized, 100)
        .await
        .map_err(|e| e.into_server_fn_error())?;

    let full_perm = state.config.agy.has_full_permission_flag();
    Ok(rows.into_iter().map(|r| to_job_dto(r, full_perm)).collect())
}

#[server(CreateJob, "/api")]
pub async fn create_job(
    prompt: String,
    name: Option<String>,
    project_id: Option<u64>,
    max_attempts: Option<u32>,
    auto_pin_output: Option<bool>,
) -> Result<JobDto, ServerFnError> {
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

    let trimmed = prompt.trim();
    if trimmed.is_empty() {
        return Err(AppError::BadRequest("Prompt tidak boleh kosong".into()).into_server_fn_error());
    }
    let max_bytes = state.config.server.max_prompt_bytes;
    if trimmed.len() > max_bytes {
        return Err(AppError::BadRequest(format!(
            "Prompt melebihi batas maksimal ({max_bytes} byte)"
        ))
        .into_server_fn_error());
    }

    // Job baru wajib memiliki project_id: alokasi project-N baru atau pakai project yang sudah ada.
    let (project, _dir) = match project_id {
        Some(pid) => state
            .workspace
            .resolve_project_by_id(pid)
            .await
            .map_err(|e| e.into_server_fn_error())?,
        None => state
            .workspace
            .allocate_new_project(name.as_deref())
            .await
            .map_err(|e| e.into_server_fn_error())?,
    };

    let attempts = max_attempts
        .unwrap_or(state.config.worker.default_max_attempts)
        .clamp(1, 10);

    let record = db::jobs::create(
        &state.db,
        trimmed,
        attempts,
        Some(project.id),
        auto_pin_output.unwrap_or(false),
    )
    .await
    .map_err(|e| e.into_server_fn_error())?;
    state.worker.notify_new_job();

    let full_perm = state.config.agy.has_full_permission_flag();
    Ok(to_job_dto(record, full_perm))
}

#[server(CancelJob, "/api")]
pub async fn cancel_job(id: String) -> Result<(), ServerFnError> {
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
        .worker
        .cancel_job(&id)
        .await
        .map_err(|e| e.into_server_fn_error())
}

#[server(RetryJob, "/api")]
pub async fn retry_job(id: String) -> Result<(), ServerFnError> {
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

    let affected = db::jobs::reset_for_manual_retry(&state.db, &id)
        .await
        .map_err(|e| e.into_server_fn_error())?;
    if affected == 0 {
        return Err(
            AppError::BadRequest("Hanya job FAILED atau CANCELLED yang bisa diulang".into())
                .into_server_fn_error(),
        );
    }

    state.worker.notify_new_job();
    Ok(())
}
