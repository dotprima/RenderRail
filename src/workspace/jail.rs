use std::{
    fs,
    path::{Component, Path, PathBuf},
};

use crate::error::AppError;

pub const MAX_REL_PATH_CHARS: usize = 700;

const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Memvalidasi path relatif terhadap root project dan menormalkannya ke separator `/`.
/// Menolak path kosong, `..`, `.`, path absolut, drive letter / UNC Windows, karakter kontrol,
/// nama reserved Windows, dan panjang > 700 karakter.
pub fn validate_relative_path(raw: &str) -> Result<String, AppError> {
    if raw.trim().is_empty() {
        return Err(AppError::BadRequest("Path relatif tidak boleh kosong".into()));
    }
    if raw.chars().count() > MAX_REL_PATH_CHARS {
        return Err(AppError::BadRequest(format!(
            "Path terlalu panjang (maksimal {MAX_REL_PATH_CHARS} karakter)"
        )));
    }
    if raw.bytes().any(|b| b == 0 || b < 0x20) {
        return Err(AppError::BadRequest("Path mengandung karakter kontrol tidak valid".into()));
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(AppError::Forbidden("Path absolut tidak diizinkan".into()));
    }
    if has_windows_drive_or_unc(raw) {
        return Err(AppError::Forbidden(
            "Drive letter atau path UNC Windows tidak diizinkan".into(),
        ));
    }

    let normalized_raw = raw.replace('\\', "/");
    let mut parts = Vec::new();
    for seg in normalized_raw.split('/') {
        if seg.is_empty() {
            return Err(AppError::BadRequest(
                "Path mengandung segmen kosong atau slash ganda".into(),
            ));
        }
        if seg == "." || seg == ".." {
            return Err(AppError::Forbidden(
                "Path traversal ('.' atau '..') ditolak".into(),
            ));
        }
        if seg.contains(':') {
            return Err(AppError::Forbidden("Karakter ':' tidak diizinkan dalam path".into()));
        }
        if seg.ends_with(' ') || seg.ends_with('.') {
            return Err(AppError::BadRequest(
                "Segmen path tidak boleh diakhiri spasi atau titik".into(),
            ));
        }
        if is_windows_reserved_name(seg) {
            return Err(AppError::Forbidden(format!(
                "Nama file reserved Windows '{seg}' tidak diizinkan"
            )));
        }
        parts.push(seg);
    }

    if parts.is_empty() {
        return Err(AppError::BadRequest("Path relatif tidak valid".into()));
    }

    let normalized = parts.join("/");
    if normalized.chars().count() > MAX_REL_PATH_CHARS {
        return Err(AppError::BadRequest(format!(
            "Path terlalu panjang (maksimal {MAX_REL_PATH_CHARS} karakter)"
        )));
    }

    Ok(normalized)
}

/// Memastikan path target yang sudah ada di disk benar-benar berada di dalam `project_root`
/// setelah canonicalize (menolak symlink keluar root).
pub fn resolve_existing_in_root(project_root: &Path, rel_path: &str) -> Result<PathBuf, AppError> {
    let normalized = validate_relative_path(rel_path)?;
    let canon_root = canonicalize_root(project_root)?;
    let joined = join_normalized(&canon_root, &normalized);

    // Pastikan tidak ada segmen symlink yang mengarah keluar root.
    check_ancestor_symlinks(&canon_root, &normalized)?;

    let canon_target = fs::canonicalize(&joined)
        .map_err(|_| AppError::NotFound("Path tidak ditemukan di dalam project".into()))?;

    if !canon_target.starts_with(&canon_root) {
        return Err(AppError::Forbidden(
            "Akses path di luar root project ditolak (symlink/escape)".into(),
        ));
    }

    Ok(canon_target)
}

/// Memvalidasi path relatif yang mungkin belum ada di disk dengan memastikan seluruh
/// direktori ancestor yang sudah ada tetap berada di dalam `project_root`.
pub fn resolve_new_or_existing_in_root(
    project_root: &Path,
    rel_path: &str,
) -> Result<PathBuf, AppError> {
    let normalized = validate_relative_path(rel_path)?;
    let canon_root = canonicalize_root(project_root)?;
    check_ancestor_symlinks(&canon_root, &normalized)?;

    let joined = join_normalized(&canon_root, &normalized);
    if joined.exists() {
        let canon = fs::canonicalize(&joined)
            .map_err(|e| AppError::Internal(format!("Gagal canonicalize path: {e}")))?;
        if !canon.starts_with(&canon_root) {
            return Err(AppError::Forbidden(
                "Akses path di luar root project ditolak".into(),
            ));
        }
        return Ok(canon);
    }

    Ok(joined)
}

/// Memeriksa bahwa `candidate` (baik relatif terhadap `project_root` maupun absolut)
/// benar-benar menunjuk ke file reguler di dalam `project_root` setelah canonicalize.
pub fn is_within_root(project_root: &Path, candidate: &Path) -> Result<PathBuf, AppError> {
    let canon_root = canonicalize_root(project_root)?;

    let resolved = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        // Tolak traversal `..` pada path relatif sebelum resolve.
        for comp in candidate.components() {
            if matches!(comp, Component::ParentDir) {
                return Err(AppError::Forbidden("Path traversal '..' ditolak".into()));
            }
        }
        let under_root = canon_root.join(candidate);
        if under_root.exists() {
            under_root
        } else {
            candidate.to_path_buf()
        }
    };

    let canon_target = fs::canonicalize(&resolved)
        .map_err(|_| AppError::NotFound("File tidak ditemukan".into()))?;

    if !canon_target.starts_with(&canon_root) {
        return Err(AppError::Forbidden(
            "Akses file di luar root project ditolak".into(),
        ));
    }

    Ok(canon_target)
}

/// Mengubah `candidate` (absolut atau relatif) menjadi path relatif ber-separator `/` terhadap
/// `project_root`, setelah memastikan target berada di dalam `project_root` (tanpa symlink escape)
/// dan lolos validasi path relatif (<= 700 karakter, bebas nama reserved).
pub fn rel_path_within_root(project_root: &Path, candidate: &Path) -> Result<String, AppError> {
    let canon_root = canonicalize_root(project_root)?;
    let canon_target = is_within_root(&canon_root, candidate)?;
    let stripped = canon_target.strip_prefix(&canon_root).map_err(|_| {
        AppError::Forbidden("Path berada di luar root project".into())
    })?;

    let mut segs = Vec::new();
    for comp in stripped.components() {
        let s = comp.as_os_str().to_string_lossy();
        if !s.is_empty() {
            segs.push(s.into_owned());
        }
    }
    if segs.is_empty() {
        return Err(AppError::BadRequest(
            "Path menunjuk ke root project, bukan file atau subfolder".into(),
        ));
    }
    validate_relative_path(&segs.join("/"))
}

fn canonicalize_root(project_root: &Path) -> Result<PathBuf, AppError> {
    fs::canonicalize(project_root).map_err(|e| {
        AppError::NotFound(format!(
            "Direktori root project '{}' tidak ditemukan: {e}",
            project_root.display()
        ))
    })
}

fn join_normalized(root: &Path, normalized: &str) -> PathBuf {
    let mut out = root.to_path_buf();
    for seg in normalized.split('/') {
        out.push(seg);
    }
    out
}

fn check_ancestor_symlinks(canon_root: &Path, normalized: &str) -> Result<(), AppError> {
    let mut cur = canon_root.to_path_buf();
    for seg in normalized.split('/') {
        cur.push(seg);
        if let Ok(meta) = fs::symlink_metadata(&cur) {
            if meta.file_type().is_symlink() {
                let target_canon = fs::canonicalize(&cur).map_err(|_| {
                    AppError::Forbidden("Symlink tidak valid atau tidak dapat diakses".into())
                })?;
                if !target_canon.starts_with(canon_root) {
                    return Err(AppError::Forbidden(
                        "Symlink yang menunjuk ke luar folder project ditolak".into(),
                    ));
                }
            }
        } else {
            break;
        }
    }
    Ok(())
}

fn has_windows_drive_or_unc(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return true;
    }
    s.starts_with("\\\\") || s.starts_with("//")
}

fn is_windows_reserved_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment);
    let upper = stem.to_ascii_uppercase();
    WINDOWS_RESERVED_NAMES.contains(&upper.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_and_normalizes_safe_relative_paths() {
        assert_eq!(
            validate_relative_path("clips/intro/scene_01.mp4").unwrap(),
            "clips/intro/scene_01.mp4"
        );
        assert_eq!(
            validate_relative_path(r"clips\scene_01.mp4").unwrap(),
            "clips/scene_01.mp4"
        );
    }

    #[test]
    fn rejects_traversal_absolute_windows_and_reserved_paths() {
        let bad_cases = [
            "",
            "   ",
            "..",
            "../secret.txt",
            "a/../../secret.txt",
            "./file.txt",
            "/etc/passwd",
            r"\Windows\System32",
            r"C:\Users\secret.txt",
            "d:relative.txt",
            r"\\server\share\file.mp4",
            "//server/share/file.mp4",
            "CON",
            "con.txt",
            "nul",
            "folder/PRN.log",
            "COM1",
            "lpt9.dat",
            "trailing-dot.",
            "trailing-space ",
            "bad\0null.txt",
            "double//slash.txt",
        ];

        for case in bad_cases {
            assert!(
                validate_relative_path(case).is_err(),
                "path tidak aman seharusnya ditolak: {case:?}"
            );
        }

        let too_long = "a".repeat(MAX_REL_PATH_CHARS + 1);
        assert!(validate_relative_path(&too_long).is_err());

        let exact_max = "a".repeat(MAX_REL_PATH_CHARS);
        assert!(validate_relative_path(&exact_max).is_ok());
    }

    #[test]
    fn blocks_symlink_escaping_project_root() {
        let base = std::env::temp_dir().join(format!(
            "renderrail_jail_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let root = base.join("project-1");
        let outside = base.join("outside.txt");
        let inside = root.join("ok.txt");
        fs::create_dir_all(&root).unwrap();
        fs::write(&outside, b"secret").unwrap();
        fs::write(&inside, b"ok").unwrap();

        assert!(resolve_existing_in_root(&root, "ok.txt").is_ok());
        assert!(is_within_root(&root, &outside).is_err());
        assert!(is_within_root(&root, Path::new("../outside.txt")).is_err());

        let link_path = root.join("escape_link.txt");
        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(&outside, &link_path).is_ok();
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_file(&outside, &link_path).is_ok();

        if created {
            assert!(
                resolve_existing_in_root(&root, "escape_link.txt").is_err(),
                "symlink keluar root wajib ditolak"
            );
            assert!(
                is_within_root(&root, Path::new("escape_link.txt")).is_err(),
                "is_within_root wajib menolak symlink keluar root"
            );
        }

        let _ = fs::remove_dir_all(&base);
    }
}
