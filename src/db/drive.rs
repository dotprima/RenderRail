use std::sync::Arc;

use chrono::NaiveDateTime;
use sqlx::MySqlPool;

use crate::{error::AppError, workspace::MAX_REL_PATH_CHARS};

#[derive(Debug, Clone)]
pub struct DriveItemRecord {
    pub id: u64,
    pub project_id: u64,
    pub project_name: String,
    pub project_dir_name: String,
    pub rel_path: String,
    pub is_dir: bool,
    pub label: Option<String>,
    pub created_at: NaiveDateTime,
}

/// Kolom `drive_items.rel_path` memakai kolasi `utf8mb4_bin` (case-sensitive) sehingga MySQL 8
/// menandainya sebagai `VARBINARY` di wire protocol. Decode via `Vec<u8>` bekerja konsisten di
/// MySQL 8 dan MariaDB 10.11 tanpa mengubah kolasi case-sensitive di skema.
#[derive(Debug, Clone, sqlx::FromRow)]
struct DriveItemRawRow {
    id: u64,
    project_id: u64,
    project_name: String,
    project_dir_name: String,
    rel_path: Vec<u8>,
    is_dir: bool,
    label: Option<String>,
    created_at: NaiveDateTime,
}

impl From<DriveItemRawRow> for DriveItemRecord {
    fn from(raw: DriveItemRawRow) -> Self {
        Self {
            id: raw.id,
            project_id: raw.project_id,
            project_name: raw.project_name,
            project_dir_name: raw.project_dir_name,
            rel_path: decode_utf8_bytes(raw.rel_path),
            is_dir: raw.is_dir,
            label: raw.label,
            created_at: raw.created_at,
        }
    }
}

fn decode_utf8_bytes(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
}

const SELECT_DRIVE: &str = "
    SELECT
        d.id,
        d.project_id,
        p.name AS project_name,
        p.dir_name AS project_dir_name,
        d.rel_path,
        d.is_dir,
        d.label,
        d.created_at
    FROM drive_items d
    INNER JOIN projects p ON p.id = d.project_id
";

pub async fn list_all(pool: &MySqlPool) -> Result<Vec<DriveItemRecord>, AppError> {
    let sql = format!("{SELECT_DRIVE} ORDER BY d.project_id DESC, d.created_at DESC, d.id DESC");
    let rows = sqlx::query_as::<_, DriveItemRawRow>(&sql)
        .fetch_all(pool)
        .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

pub async fn list_paths_for_project(
    pool: &MySqlPool,
    project_id: u64,
) -> Result<Vec<String>, AppError> {
    let rows = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT rel_path FROM drive_items WHERE project_id = ? ORDER BY rel_path ASC",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(decode_utf8_bytes).collect())
}

pub async fn get_by_id(pool: &MySqlPool, id: u64) -> Result<Option<DriveItemRecord>, AppError> {
    let sql = format!("{SELECT_DRIVE} WHERE d.id = ?");
    let row = sqlx::query_as::<_, DriveItemRawRow>(&sql)
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(Into::into))
}

pub async fn get_by_project_and_path(
    pool: &MySqlPool,
    project_id: u64,
    rel_path: &str,
) -> Result<Option<DriveItemRecord>, AppError> {
    let sql = format!("{SELECT_DRIVE} WHERE d.project_id = ? AND d.rel_path = ?");
    let row = sqlx::query_as::<_, DriveItemRawRow>(&sql)
        .bind(project_id)
        .bind(rel_path)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(Into::into))
}

/// Menyimpan pin secara idempoten (`INSERT IGNORE`) berdasarkan kunci unik `(project_id, rel_path)`.
pub async fn pin_idempotent(
    pool: &MySqlPool,
    project_id: u64,
    rel_path: &str,
    is_dir: bool,
    label: Option<&str>,
) -> Result<DriveItemRecord, AppError> {
    let trimmed_label = label.map(str::trim).filter(|s| !s.is_empty());
    sqlx::query(
        "INSERT IGNORE INTO drive_items (project_id, rel_path, is_dir, label) VALUES (?, ?, ?, ?)",
    )
    .bind(project_id)
    .bind(rel_path)
    .bind(is_dir)
    .bind(trimmed_label)
    .execute(pool)
    .await?;

    get_by_project_and_path(pool, project_id, rel_path)
        .await?
        .ok_or_else(|| AppError::Internal("Gagal memuat kembali pin Drive setelah simpan".into()))
}

pub async fn unpin_by_id(pool: &MySqlPool, id: u64) -> Result<u64, AppError> {
    let res = sqlx::query("DELETE FROM drive_items WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected())
}

pub async fn unpin_by_path(
    pool: &MySqlPool,
    project_id: u64,
    rel_path: &str,
) -> Result<u64, AppError> {
    let res = sqlx::query("DELETE FROM drive_items WHERE project_id = ? AND rel_path = ?")
        .bind(project_id)
        .bind(rel_path)
        .execute(pool)
        .await?;
    Ok(res.rows_affected())
}

/// Menyelaraskan `drive_items.rel_path` saat watcher mendeteksi rename berpasangan
/// (`RenameMode::Both`) dalam satu transaksi:
/// - Memperbarui pin tepat di `old_rel_path` dan seluruh pin di bawah prefix `old_rel_path/...`.
/// - Bila path tujuan sudah ada (bentrok `UNIQUE (project_id, rel_path)`), menghapus baris duplikat.
/// - Mengabaikan update yang akan melampaui batas `MAX_REL_PATH_CHARS`.
pub async fn apply_rename(
    pool: &MySqlPool,
    project_id: u64,
    old_rel_path: &str,
    new_rel_path: &str,
) -> Result<u64, AppError> {
    if old_rel_path.is_empty() || new_rel_path.is_empty() || old_rel_path == new_rel_path {
        return Ok(0);
    }

    let mut tx = pool.begin().await?;
    let escaped_prefix = format!("{}/%", escape_like_pattern(old_rel_path));

    let rows = sqlx::query_as::<_, (u64, Vec<u8>)>(
        "SELECT id, rel_path FROM drive_items
         WHERE project_id = ? AND (rel_path = ? OR rel_path LIKE ? ESCAPE '\\\\')
         ORDER BY CHAR_LENGTH(rel_path) ASC
         FOR UPDATE",
    )
    .bind(project_id)
    .bind(old_rel_path)
    .bind(&escaped_prefix)
    .fetch_all(&mut *tx)
    .await?;

    if rows.is_empty() {
        tx.commit().await?;
        return Ok(0);
    }

    let old_with_slash = format!("{old_rel_path}/");
    let mut updated = 0u64;

    for (id, current_raw) in rows {
        let current_path = decode_utf8_bytes(current_raw);
        let next_path = if current_path == old_rel_path {
            new_rel_path.to_string()
        } else if let Some(suffix) = current_path.strip_prefix(&old_with_slash) {
            format!("{new_rel_path}/{suffix}")
        } else {
            continue;
        };

        if next_path.chars().count() > MAX_REL_PATH_CHARS {
            tracing::warn!(
                project_id,
                id,
                "Lewati update rename pin Drive karena panjang path baru melebihi {MAX_REL_PATH_CHARS} karakter"
            );
            continue;
        }

        let conflict = sqlx::query_scalar::<_, u64>(
            "SELECT id FROM drive_items WHERE project_id = ? AND rel_path = ? AND id <> ? LIMIT 1",
        )
        .bind(project_id)
        .bind(&next_path)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;

        if conflict.is_some() {
            sqlx::query("DELETE FROM drive_items WHERE id = ?")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        } else {
            sqlx::query("UPDATE drive_items SET rel_path = ? WHERE id = ?")
                .bind(&next_path)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        updated += 1;
    }

    tx.commit().await?;
    Ok(updated)
}

/// Membuat callback sinkron untuk `ProjectWatcherHub::with_rename_hook` yang menjadwalkan
/// `apply_rename` secara asinkron di runtime Tokio tanpa memblokir thread watcher.
pub fn build_watcher_rename_hook(
    pool: MySqlPool,
    runtime: tokio::runtime::Handle,
) -> Arc<dyn Fn(u64, String, String) + Send + Sync> {
    Arc::new(move |project_id: u64, old_rel: String, new_rel: String| {
        let db = pool.clone();
        runtime.spawn(async move {
            match apply_rename(&db, project_id, &old_rel, &new_rel).await {
                Ok(n) if n > 0 => {
                    tracing::info!(
                        project_id,
                        old_rel = %old_rel,
                        new_rel = %new_rel,
                        updated = n,
                        "Pin Drive diperbarui mengikuti event rename watcher"
                    );
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::warn!(
                        project_id,
                        old_rel = %old_rel,
                        new_rel = %new_rel,
                        error = %err,
                        "Gagal memperbarui pin Drive pada event rename watcher"
                    );
                }
            }
        });
    })
}

fn escape_like_pattern(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}
