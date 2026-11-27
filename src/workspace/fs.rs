use std::{
    cmp::Ordering,
    fs,
    io::Read,
    path::Path,
};

use chrono::{DateTime, Utc};

use crate::{
    error::AppError,
    protocol::{DirListDto, FileEntryDto, TextPreviewDto},
    workspace::jail::{resolve_existing_in_root, validate_relative_path},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileServingPolicy {
    pub content_type: &'static str,
    pub sandbox_csp: bool,
}

/// Menentukan kebijakan MIME dan header keamanan untuk file hasil `agy` (dianggap tidak tepercaya).
/// - HTML/XML/JS: `text/plain; charset=utf-8` + `Content-Security-Policy: sandbox` + `nosniff`.
/// - SVG: `image/svg+xml` + `Content-Security-Policy: sandbox` + `nosniff` (hanya dirender via `<img>`).
pub fn classify_serving_policy(path: &Path) -> FileServingPolicy {
    let ext = ext_lower(path);
    match ext.as_str() {
        "html" | "htm" | "xhtml" | "xml" | "xsl" | "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" => {
            FileServingPolicy {
                content_type: "text/plain; charset=utf-8",
                sandbox_csp: true,
            }
        }
        "svg" | "svgz" => FileServingPolicy {
            content_type: "image/svg+xml",
            sandbox_csp: true,
        },
        "png" => FileServingPolicy {
            content_type: "image/png",
            sandbox_csp: false,
        },
        "jpg" | "jpeg" => FileServingPolicy {
            content_type: "image/jpeg",
            sandbox_csp: false,
        },
        "webp" => FileServingPolicy {
            content_type: "image/webp",
            sandbox_csp: false,
        },
        "gif" => FileServingPolicy {
            content_type: "image/gif",
            sandbox_csp: false,
        },
        "mp4" => FileServingPolicy {
            content_type: "video/mp4",
            sandbox_csp: false,
        },
        "webm" => FileServingPolicy {
            content_type: "video/webm",
            sandbox_csp: false,
        },
        "mkv" => FileServingPolicy {
            content_type: "video/x-matroska",
            sandbox_csp: false,
        },
        "mov" => FileServingPolicy {
            content_type: "video/quicktime",
            sandbox_csp: false,
        },
        "pdf" => FileServingPolicy {
            content_type: "application/pdf",
            sandbox_csp: false,
        },
        "docx" => FileServingPolicy {
            content_type: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            sandbox_csp: false,
        },
        "css" | "json" | "toml" | "yaml" | "yml" | "md" | "markdown" | "rs" | "py" | "sh"
        | "bash" | "sql" | "log" | "txt" | "csv" => FileServingPolicy {
            content_type: "text/plain; charset=utf-8",
            sandbox_csp: false,
        },
        _ => FileServingPolicy {
            content_type: "application/octet-stream",
            sandbox_csp: false,
        },
    }
}

pub fn classify_viewer_kind(is_dir: bool, ext: &str) -> &'static str {
    if is_dir {
        return "dir";
    }
    match ext {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" => "image",
        "mp4" | "webm" | "mov" | "mkv" => "video",
        "md" | "markdown" => "markdown",
        "pdf" => "pdf",
        "docx" => "docx",
        "rs" | "py" | "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" | "json" | "toml" | "yaml"
        | "yml" | "html" | "htm" | "css" | "sh" | "bash" | "zsh" | "sql" | "log" | "txt"
        | "xml" | "ini" | "cfg" | "env" | "csv" => "code",
        _ => "binary",
    }
}

pub fn list_dir_entries(
    project_id: u64,
    project_root: &Path,
    rel_dir: &str,
    ignore_patterns: &[String],
    max_entries: usize,
) -> Result<DirListDto, AppError> {
    let canon_root = fs::canonicalize(project_root)
        .map_err(|_| AppError::NotFound("Folder project tidak ditemukan".into()))?;

    let (normalized_dir, target_dir) = if rel_dir.trim().is_empty() {
        (String::new(), canon_root.clone())
    } else {
        let norm = validate_relative_path(rel_dir)?;
        let resolved = resolve_existing_in_root(&canon_root, &norm)?;
        if !resolved.is_dir() {
            return Err(AppError::BadRequest("Path bukan direktori".into()));
        }
        (norm, resolved)
    };

    let read_dir = fs::read_dir(&target_dir)
        .map_err(|e| AppError::Internal(format!("Gagal membaca direktori: {e}")))?;

    let cap = max_entries.clamp(50, 5000);
    let mut entries = Vec::new();
    let mut truncated = false;

    for item in read_dir.flatten() {
        let name = item.file_name().to_string_lossy().into_owned();
        if is_ignored_name(&name, ignore_patterns) {
            continue;
        }

        let full_path = item.path();
        let Ok(sym_meta) = fs::symlink_metadata(&full_path) else {
            continue;
        };

        // Tolak symlink yang keluar dari root project.
        let meta = if sym_meta.file_type().is_symlink() {
            let Ok(canon) = fs::canonicalize(&full_path) else {
                continue;
            };
            if !canon.starts_with(&canon_root) {
                continue;
            }
            let Ok(m) = fs::metadata(&canon) else {
                continue;
            };
            m
        } else {
            sym_meta
        };

        let is_dir = meta.is_dir();
        let rel_path = if normalized_dir.is_empty() {
            name.clone()
        } else {
            format!("{normalized_dir}/{name}")
        };
        let ext = if is_dir {
            String::new()
        } else {
            ext_lower(&full_path)
        };
        let viewer_kind = classify_viewer_kind(is_dir, &ext).to_string();
        let modified_at = meta
            .modified()
            .ok()
            .map(|t| DateTime::<Utc>::from(t).format("%Y-%m-%d %H:%M:%S").to_string());

        entries.push(FileEntryDto {
            name,
            rel_path,
            is_dir,
            size_bytes: if is_dir { 0 } else { meta.len() },
            modified_at,
            viewer_kind,
            ext,
        });
    }

    entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => a
            .name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase()),
    });

    if entries.len() > cap {
        entries.truncate(cap);
        truncated = true;
    }

    Ok(DirListDto {
        project_id,
        rel_dir: normalized_dir,
        entries,
        truncated,
    })
}

pub fn stat_entry(project_root: &Path, rel_path: &str) -> Result<FileEntryDto, AppError> {
    let norm = validate_relative_path(rel_path)?;
    let canon = resolve_existing_in_root(project_root, &norm)?;
    let meta = fs::metadata(&canon)
        .map_err(|_| AppError::NotFound("File atau folder tidak ditemukan".into()))?;
    let is_dir = meta.is_dir();
    let name = canon
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&norm)
        .to_string();
    let ext = if is_dir {
        String::new()
    } else {
        ext_lower(&canon)
    };
    let viewer_kind = classify_viewer_kind(is_dir, &ext).to_string();
    let modified_at = meta
        .modified()
        .ok()
        .map(|t| DateTime::<Utc>::from(t).format("%Y-%m-%d %H:%M:%S").to_string());

    Ok(FileEntryDto {
        name,
        rel_path: norm,
        is_dir,
        size_bytes: if is_dir { 0 } else { meta.len() },
        modified_at,
        viewer_kind,
        ext,
    })
}

pub fn read_text_preview(
    project_root: &Path,
    rel_path: &str,
    max_bytes: usize,
) -> Result<TextPreviewDto, AppError> {
    let norm = validate_relative_path(rel_path)?;
    let canon = resolve_existing_in_root(project_root, &norm)?;
    let meta = fs::metadata(&canon)
        .map_err(|_| AppError::NotFound("File tidak ditemukan".into()))?;
    if !meta.is_file() {
        return Err(AppError::BadRequest("Path bukan file reguler".into()));
    }

    let size_bytes = meta.len();
    let ext = ext_lower(&canon);
    let max_u64 = max_bytes.max(1024) as u64;

    if size_bytes > max_u64 {
        return Ok(TextPreviewDto {
            rel_path: norm,
            ext,
            size_bytes,
            max_bytes: max_u64,
            too_large: true,
            is_binary: false,
            content: None,
        });
    }

    let file = fs::File::open(&canon)
        .map_err(|e| AppError::Internal(format!("Gagal membuka file: {e}")))?;
    let mut buf = Vec::with_capacity(size_bytes as usize);
    file.take(max_u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| AppError::Internal(format!("Gagal membaca file: {e}")))?;

    if buf.len() as u64 > max_u64 {
        return Ok(TextPreviewDto {
            rel_path: norm,
            ext,
            size_bytes: buf.len() as u64,
            max_bytes: max_u64,
            too_large: true,
            is_binary: false,
            content: None,
        });
    }

    // Deteksi biner sederhana: byte NUL pada 8 KiB pertama.
    let probe_len = buf.len().min(8192);
    if buf[..probe_len].contains(&0) {
        return Ok(TextPreviewDto {
            rel_path: norm,
            ext,
            size_bytes,
            max_bytes: max_u64,
            too_large: false,
            is_binary: true,
            content: None,
        });
    }

    let content = String::from_utf8_lossy(&buf).into_owned();
    Ok(TextPreviewDto {
        rel_path: norm,
        ext,
        size_bytes,
        max_bytes: max_u64,
        too_large: false,
        is_binary: false,
        content: Some(content),
    })
}

pub fn is_ignored_name(name: &str, ignore_patterns: &[String]) -> bool {
    ignore_patterns
        .iter()
        .any(|pat| !pat.is_empty() && name.eq_ignore_ascii_case(pat))
}

pub fn is_ignored_rel_path(rel_path: &str, ignore_patterns: &[String]) -> bool {
    rel_path
        .split('/')
        .any(|seg| is_ignored_name(seg, ignore_patterns))
}

pub fn ext_lower(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default()
}
