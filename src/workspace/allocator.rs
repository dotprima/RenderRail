use std::{
    collections::HashSet,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::SystemTime,
};

use chrono::{DateTime, Utc};
use sqlx::MySqlPool;

use crate::{
    db::{self, projects::ProjectRecord},
    error::AppError,
    workspace::jail::validate_relative_path,
};

const MAX_ALLOCATION_ATTEMPTS: usize = 64;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ReconciliationReport {
    pub db_missing_dirs: Vec<String>,
    pub orphan_dirs: Vec<String>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ProjectDiskStats {
    pub size_bytes: u64,
    pub file_count: u64,
    pub last_modified: Option<DateTime<Utc>>,
    pub dir_missing: bool,
}

pub struct ProjectWorkspace {
    db: MySqlPool,
    root: PathBuf,
}

impl ProjectWorkspace {
    pub fn new(db: MySqlPool, root: &Path) -> Result<Self, AppError> {
        fs::create_dir_all(root).map_err(|e| {
            AppError::Internal(format!(
                "Gagal membuat workspace root '{}': {e}",
                root.display()
            ))
        })?;
        let canon_root = normalize_platform_path(fs::canonicalize(root).map_err(|e| {
            AppError::Internal(format!(
                "Gagal canonicalize workspace root '{}': {e}",
                root.display()
            ))
        })?);
        Ok(Self {
            db,
            root: canon_root,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Alur alokasi project atomik:
    /// 1. Insert baris baru ke `projects` untuk mendapatkan nomor `id AUTO_INCREMENT`.
    /// 2. Buat folder fisik `{root}/project-{id}` dengan `create_dir` (gagal jika sudah ada).
    ///    - Jika bentrok (`AlreadyExists`): hapus baris DB sementara dan lanjut ke nomor berikutnya.
    ///    - Jika gagal karena error IO lain: rollback baris DB dan laporkan error jelas.
    /// 3. Finalisasi `dir_name` dan `name` pada baris DB.
    pub async fn allocate_new_project(
        &self,
        display_name: Option<&str>,
    ) -> Result<(ProjectRecord, PathBuf), AppError> {
        let custom_name = display_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        if let Some(ref name) = custom_name {
            if name.chars().count() > 255 {
                return Err(AppError::BadRequest(
                    "Nama project maksimal 255 karakter".into(),
                ));
            }
        }

        for _ in 0..MAX_ALLOCATION_ATTEMPTS {
            let temp_dir = format!("__alloc-{}", uuid::Uuid::new_v4().simple());
            let inserted_id = db::projects::insert_placeholder(&self.db, &temp_dir).await?;
            let dir_name = format!("project-{inserted_id}");
            let final_name = custom_name.clone().unwrap_or_else(|| dir_name.clone());
            let dir_path = self.root.join(&dir_name);

            match fs::create_dir(&dir_path) {
                Ok(()) => {
                    if let Err(err) =
                        db::projects::finalize_allocation(&self.db, inserted_id, &dir_name, &final_name)
                            .await
                    {
                        let _ = fs::remove_dir(&dir_path);
                        let _ = db::projects::delete_by_id(&self.db, inserted_id).await;
                        return Err(err);
                    }

                    let canon_dir = normalize_platform_path(fs::canonicalize(&dir_path).map_err(|e| {
                        AppError::Internal(format!(
                            "Gagal canonicalize folder project '{}': {e}",
                            dir_path.display()
                        ))
                    })?);
                    let record = db::projects::get_by_id(&self.db, inserted_id)
                        .await?
                        .ok_or_else(|| {
                            AppError::Internal("Baris project tidak ditemukan setelah alokasi".into())
                        })?;
                    return Ok((record, canon_dir));
                }
                Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                    let _ = db::projects::delete_by_id(&self.db, inserted_id).await;
                    tracing::warn!(
                        project_dir = %dir_name,
                        "Folder project sudah ada di disk, melewati ke nomor berikutnya"
                    );
                    continue;
                }
                Err(err) => {
                    let _ = db::projects::delete_by_id(&self.db, inserted_id).await;
                    return Err(AppError::Internal(format!(
                        "Gagal membuat folder project '{}': {err}",
                        dir_path.display()
                    )));
                }
            }
        }

        Err(AppError::Internal(
            "Gagal mengalokasikan folder project baru setelah terlalu banyak bentrokan nama".into(),
        ))
    }

    pub async fn resolve_project_by_id(
        &self,
        project_id: u64,
    ) -> Result<(ProjectRecord, PathBuf), AppError> {
        let project = db::projects::get_by_id(&self.db, project_id)
            .await?
            .ok_or_else(|| AppError::NotFound("Project tidak ditemukan".into()))?;
        let dir = self.resolve_project_dir(&project)?;
        Ok((project, dir))
    }

    pub fn resolve_project_dir(&self, project: &ProjectRecord) -> Result<PathBuf, AppError> {
        let clean = validate_relative_path(&project.dir_name)?;
        if clean.contains('/') {
            return Err(AppError::Forbidden("Nama folder project tidak valid".into()));
        }
        let candidate = self.root.join(&clean);
        let canon = normalize_platform_path(fs::canonicalize(&candidate).map_err(|_| {
            AppError::NotFound(format!(
                "Folder fisik project '{}' tidak ditemukan di disk",
                project.dir_name
            ))
        })?);
        if !canon.starts_with(&self.root) || !canon.is_dir() {
            return Err(AppError::Forbidden(
                "Folder project berada di luar workspace root".into(),
            ));
        }
        Ok(canon)
    }

    /// Rekonsiliasi saat startup: laporkan baris `projects` tanpa folder fisik dan
    /// folder `project-N` di disk tanpa baris DB. Tidak menghapus otomatis.
    pub async fn reconcile_on_startup(&self) -> Result<ReconciliationReport, AppError> {
        let rows = db::projects::list_all(&self.db).await?;
        let mut db_dirs = HashSet::new();
        let mut report = ReconciliationReport::default();

        for row in &rows {
            db_dirs.insert(row.dir_name.clone());
            let candidate = self.root.join(&row.dir_name);
            if !candidate.is_dir() {
                report.db_missing_dirs.push(row.dir_name.clone());
            }
        }

        if let Ok(entries) = fs::read_dir(&self.root) {
            for entry in entries.flatten() {
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if !ft.is_dir() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if is_managed_project_dirname(&name) && !db_dirs.contains(&name) {
                    report.orphan_dirs.push(name);
                }
            }
        }

        report.db_missing_dirs.sort();
        report.orphan_dirs.sort();

        if !report.db_missing_dirs.is_empty() {
            tracing::warn!(
                missing_dirs = ?report.db_missing_dirs,
                "Rekonsiliasi workspace: ditemukan baris project di DB tanpa folder fisik (tidak dihapus otomatis)"
            );
        }
        if !report.orphan_dirs.is_empty() {
            tracing::warn!(
                orphan_dirs = ?report.orphan_dirs,
                "Rekonsiliasi workspace: ditemukan folder project-N di disk tanpa baris DB (tidak dihapus otomatis)"
            );
        }

        Ok(report)
    }

    pub fn compute_dir_stats(&self, dir_name: &str) -> ProjectDiskStats {
        let Ok(clean) = validate_relative_path(dir_name) else {
            return ProjectDiskStats {
                dir_missing: true,
                ..Default::default()
            };
        };
        let path = self.root.join(clean);
        let Ok(canon) = fs::canonicalize(&path).map(normalize_platform_path) else {
            return ProjectDiskStats {
                dir_missing: true,
                ..Default::default()
            };
        };
        if !canon.starts_with(&self.root) || !canon.is_dir() {
            return ProjectDiskStats {
                dir_missing: true,
                ..Default::default()
            };
        }

        let mut stats = ProjectDiskStats::default();
        if let Ok(meta) = fs::metadata(&canon) {
            stats.last_modified = meta.modified().ok().map(DateTime::<Utc>::from);
        }
        walk_stats(&canon, &mut stats);
        stats
    }

    /// Menghapus project hanya jika tidak ada sesi OPEN atau job PENDING/PROCESSING terkait.
    /// Baris `drive_items` terhapus via FK ON DELETE CASCADE; sesi/job lama jadi `project_id = NULL`.
    pub async fn delete_project_safe(&self, project_id: u64) -> Result<(), AppError> {
        let project = db::projects::get_by_id(&self.db, project_id)
            .await?
            .ok_or_else(|| AppError::NotFound("Project tidak ditemukan".into()))?;

        let (active_sessions, active_jobs) =
            db::projects::count_active_work(&self.db, project_id).await?;
        if active_sessions > 0 || active_jobs > 0 {
            return Err(AppError::BadRequest(format!(
                "Project '{}' tidak dapat dihapus karena masih memiliki {active_sessions} sesi OPEN dan {active_jobs} job aktif",
                project.name
            )));
        }

        let clean = validate_relative_path(&project.dir_name)?;
        if clean.contains('/') {
            return Err(AppError::Forbidden("Nama folder project tidak valid".into()));
        }
        let target_dir = self.root.join(&clean);

        // Hapus DB row dulu agar FK ON DELETE CASCADE membersihkan drive_items & SET NULL di sessions/jobs.
        db::projects::delete_by_id(&self.db, project_id).await?;

        if let Ok(meta) = fs::symlink_metadata(&target_dir) {
            if !meta.file_type().is_symlink() && meta.is_dir() {
                if let Ok(canon) = fs::canonicalize(&target_dir).map(normalize_platform_path) {
                    if canon.starts_with(&self.root) && canon != self.root {
                        if let Err(err) = fs::remove_dir_all(&canon) {
                            tracing::error!(
                                project_dir = %canon.display(),
                                error = %err,
                                "Baris project dihapus namun gagal menghapus folder fisik"
                            );
                        }
                    }
                }
            }
        }

        Ok(())
    }
}

fn normalize_platform_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            if !rest.starts_with("UNC\\") {
                return PathBuf::from(rest);
            }
        }
    }
    path
}

fn is_managed_project_dirname(name: &str) -> bool {
    name.strip_prefix("project-")
        .map(|num| !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or(false)
}

fn walk_stats(dir: &Path, stats: &mut ProjectDiskStats) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if let Ok(mod_time) = meta.modified() {
            update_latest(&mut stats.last_modified, mod_time);
        }
        if meta.is_file() {
            stats.file_count += 1;
            stats.size_bytes = stats.size_bytes.saturating_add(meta.len());
        } else if meta.is_dir() {
            walk_stats(&entry.path(), stats);
        }
    }
}

fn update_latest(slot: &mut Option<DateTime<Utc>>, candidate: SystemTime) {
    let dt = DateTime::<Utc>::from(candidate);
    match slot {
        None => *slot = Some(dt),
        Some(prev) if dt > *prev => *slot = Some(dt),
        _ => {}
    }
}
