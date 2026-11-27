use std::path::Path;

use axum::{
    body::Body,
    extract::{Path as AxumPath, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use http_range_header::parse_range_header;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};
use tokio_util::io::ReaderStream;

use crate::{
    db,
    error::AppError,
    state::AppState,
    worker::resolve_safe_output_path,
};

pub async fn download_job_output(
    State(state): State<AppState>,
    AxumPath(job_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    state.auth.require_authenticated(&headers)?;

    let job = db::jobs::get_by_id(&state.db, &job_id)
        .await?
        .ok_or_else(|| AppError::NotFound("Job tidak ditemukan".into()))?;

    let raw_output = job
        .output_path
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| AppError::NotFound("Job belum memiliki file output".into()))?;

    let base_dir = match job.project_id {
        Some(pid) => state.workspace.resolve_project_by_id(pid).await?.1,
        None => state.config.worker.output_dir.clone(),
    };

    let safe_path = resolve_safe_output_path(&base_dir, Path::new(raw_output))?;

    let mut file = tokio::fs::File::open(&safe_path)
        .await
        .map_err(|_| AppError::NotFound("File output tidak dapat dibuka".into()))?;
    let total_size = file
        .metadata()
        .await
        .map_err(|e| AppError::Internal(format!("Gagal membaca metadata file: {e}")))?
        .len();

    let filename = safe_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("output.bin")
        .replace('"', "");
    let content_type = guess_content_type(&safe_path);
    let disposition = format!("inline; filename=\"{filename}\"");

    if let Some(range_header) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        let parsed = parse_range_header(range_header).and_then(|ranges| ranges.validate(total_size));
        match parsed {
            Ok(valid_ranges) if !valid_ranges.is_empty() => {
                let first = &valid_ranges[0];
                let start = *first.start();
                let end = *first.end();
                let length = end - start + 1;

                file.seek(SeekFrom::Start(start))
                    .await
                    .map_err(|e| AppError::Internal(format!("Gagal seek file: {e}")))?;

                let stream = ReaderStream::new(file.take(length));
                let body = Body::from_stream(stream);

                let mut resp = Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(header::CONTENT_TYPE, content_type)
                    .header(header::ACCEPT_RANGES, "bytes")
                    .header(header::CONTENT_LENGTH, length.to_string())
                    .header(
                        header::CONTENT_RANGE,
                        format!("bytes {start}-{end}/{total_size}"),
                    )
                    .header(header::CONTENT_DISPOSITION, disposition)
                    .body(body)
                    .map_err(|e| AppError::Internal(e.to_string()))?;
                resp.headers_mut().insert(
                    header::X_CONTENT_TYPE_OPTIONS,
                    HeaderValue::from_static("nosniff"),
                );
                return Ok(resp);
            }
            _ => {
                return Ok((
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    [(header::CONTENT_RANGE, format!("bytes */{total_size}"))],
                )
                    .into_response());
            }
        }
    }

    let stream = ReaderStream::new(file);
    let body = Body::from_stream(stream);
    let resp = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, total_size.to_string())
        .header(header::CONTENT_DISPOSITION, disposition)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(body)
        .map_err(|e| AppError::Internal(e.to_string()))?;

    Ok(resp)
}

fn guess_content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mkv") => "video/x-matroska",
        Some("mov") => "video/quicktime",
        Some("gif") => "image/gif",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        _ => "application/octet-stream",
    }
}
