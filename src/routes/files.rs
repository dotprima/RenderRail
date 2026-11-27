use axum::{
    body::Body,
    extract::{Path as AxumPath, Query, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use http_range_header::parse_range_header;
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};
use tokio_util::io::ReaderStream;

use crate::{
    error::AppError,
    state::AppState,
    workspace::{classify_serving_policy, resolve_existing_in_root},
};

#[derive(Debug, Default, Deserialize)]
pub struct FileQuery {
    pub download: Option<String>,
}

/// Menyajikan file mentah di dalam project dengan auth cookie, path jail ketat, dukungan HTTP Range,
/// `X-Content-Type-Options: nosniff`, dan `Content-Security-Policy: sandbox` untuk HTML/SVG/XML/JS.
pub async fn serve_project_file(
    State(state): State<AppState>,
    AxumPath((project_id, raw_rel_path)): AxumPath<(u64, String)>,
    Query(query): Query<FileQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    state.auth.require_authenticated(&headers)?;

    let (_, project_root) = state.workspace.resolve_project_by_id(project_id).await?;
    let safe_path = resolve_existing_in_root(&project_root, &raw_rel_path)?;

    let mut file = tokio::fs::File::open(&safe_path)
        .await
        .map_err(|_| AppError::NotFound("File tidak dapat dibuka".into()))?;
    let meta = file
        .metadata()
        .await
        .map_err(|e| AppError::Internal(format!("Gagal membaca metadata file: {e}")))?;
    if !meta.is_file() {
        return Err(AppError::BadRequest("Path yang diminta bukan file reguler".into()));
    }
    let total_size = meta.len();

    let policy = classify_serving_policy(&safe_path);
    let filename = safe_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file.bin")
        .replace(['"', '\r', '\n'], "");

    let force_download = query
        .download
        .as_deref()
        .map(|v| matches!(v, "1" | "true" | "yes"))
        .unwrap_or(false);
    let disposition = if force_download {
        format!("attachment; filename=\"{filename}\"")
    } else {
        format!("inline; filename=\"{filename}\"")
    };

    if let Some(range_header) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        if total_size == 0 {
            return Ok((
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, "bytes */0".to_string())],
            )
                .into_response());
        }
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
                    .header(header::CONTENT_TYPE, policy.content_type)
                    .header(header::ACCEPT_RANGES, "bytes")
                    .header(header::CONTENT_LENGTH, length.to_string())
                    .header(
                        header::CONTENT_RANGE,
                        format!("bytes {start}-{end}/{total_size}"),
                    )
                    .header(header::CONTENT_DISPOSITION, disposition)
                    .header(header::CACHE_CONTROL, "no-store")
                    .body(body)
                    .map_err(|e| AppError::Internal(e.to_string()))?;
                apply_security_headers(resp.headers_mut(), policy.sandbox_csp);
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
    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, policy.content_type)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, total_size.to_string())
        .header(header::CONTENT_DISPOSITION, disposition)
        .header(header::CACHE_CONTROL, "no-store")
        .body(body)
        .map_err(|e| AppError::Internal(e.to_string()))?;
    apply_security_headers(resp.headers_mut(), policy.sandbox_csp);
    Ok(resp)
}

fn apply_security_headers(headers: &mut HeaderMap, sandbox_csp: bool) {
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if sandbox_csp {
        headers.insert(
            HeaderName::from_static("content-security-policy"),
            HeaderValue::from_static("sandbox"),
        );
    }
}
