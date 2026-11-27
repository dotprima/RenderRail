use std::{
    env,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use portable_pty::CommandBuilder;
use sqlx::MySqlPool;
use tokio::{process::Command, sync::oneshot};

use crate::{
    agy_check::AgyHealthMonitor,
    config::AppConfig,
    db::{self, sessions::SessionRecord, settings::SETTING_AGY_BINARY_OVERRIDE},
    error::AppError,
    protocol::{AgyStatusDto, InstallOutcomeDto},
    pty::{LiveSession, SessionManager},
    worker::JobWorker,
};

const VERSION_PROBE_TIMEOUT_SECS: u64 = 5;

#[derive(Default)]
struct InstallerRuntime {
    active_session_id: Option<String>,
    cancel_tx: Option<oneshot::Sender<()>>,
    last_outcome: Option<InstallOutcomeDto>,
}

pub struct AgyInstaller {
    db: MySqlPool,
    config: Arc<AppConfig>,
    sessions: Arc<SessionManager>,
    agy_health: Arc<AgyHealthMonitor>,
    worker: Arc<JobWorker>,
    runtime: Arc<Mutex<InstallerRuntime>>,
}

impl AgyInstaller {
    pub fn new(
        db: MySqlPool,
        config: Arc<AppConfig>,
        sessions: Arc<SessionManager>,
        agy_health: Arc<AgyHealthMonitor>,
        worker: Arc<JobWorker>,
    ) -> Self {
        Self {
            db,
            config,
            sessions,
            agy_health,
            worker,
            runtime: Arc::new(Mutex::new(InstallerRuntime::default())),
        }
    }

    pub async fn status(&self) -> Result<AgyStatusDto, AppError> {
        let override_path = db::settings::get(&self.db, SETTING_AGY_BINARY_OVERRIDE).await?;
        let configured = override_path
            .clone()
            .unwrap_or_else(|| self.config.agy.binary.clone());

        let found = find_executable_path(&configured);
        let (installed, version, resolved_display) = match found {
            Some(path) => {
                let ver = probe_version(&path, VERSION_PROBE_TIMEOUT_SECS).await;
                (true, ver, path.to_string_lossy().into_owned())
            }
            None => (false, None, configured),
        };

        let (install_shell, install_command) = self.config.agy.install.command_for_current_os();
        let (active_session_id, last_install_result) = {
            let guard = self.runtime.lock().expect("installer runtime lock poisoned");
            (guard.active_session_id.clone(), guard.last_outcome.clone())
        };

        let health = self.agy_health.dto();
        let auth_ready = installed && health.agy_ready;
        let auth_message = if !installed {
            Some(format!(
                "Binary '{}' tidak ditemukan di server. Pasang agy lewat tombol Install agy atau atur path binary.",
                resolved_display
            ))
        } else {
            health.agy_message
        };

        Ok(AgyStatusDto {
            installed,
            version,
            binary_path: resolved_display,
            override_path,
            server_os: current_os_label().to_string(),
            running_as_root: is_running_as_root(),
            install_shell: install_shell.to_string(),
            install_command: install_command.to_string(),
            install_timeout_secs: self.config.agy.install.timeout_secs,
            install_in_progress: active_session_id.is_some(),
            active_install_session_id: active_session_id,
            last_install_result,
            auth_ready,
            auth_skipped: health.agy_skipped,
            auth_message,
            interactive_full_permission: self.config.agy.interactive_full_permission(),
            job_full_permission: self.config.agy.job_full_permission(),
        })
    }

    /// Menyimpan atau menghapus override path binary `agy` di `app_settings` dan langsung
    /// menyegarkan status deteksi/login tanpa perlu restart server.
    pub async fn set_binary_override(
        &self,
        override_path: Option<String>,
    ) -> Result<AgyStatusDto, AppError> {
        let clean = override_path
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        match clean {
            Some(path) => {
                if path.len() > 1024 || path.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r') {
                    return Err(AppError::BadRequest("Path binary override tidak valid".into()));
                }
                db::settings::set(&self.db, SETTING_AGY_BINARY_OVERRIDE, &path).await?;
            }
            None => {
                db::settings::delete(&self.db, SETTING_AGY_BINARY_OVERRIDE).await?;
            }
        }

        let _ = self.agy_health.check_now().await;
        if self.agy_health.is_worker_allowed() {
            self.worker.notify_new_job();
        }
        self.status().await
    }

    /// Memulai instalasi `agy` 1-klik di dalam PTY (`kind = 'INSTALL'`) memakai perintah tetap
    /// dari `[agy.install]` sesuai OS server. Menolak jika sudah ada instalasi berjalan.
    pub async fn start_install(&self) -> Result<SessionRecord, AppError> {
        let (shell_name, command_str) = self.config.agy.install.command_for_current_os();
        if command_str.trim().is_empty() {
            return Err(AppError::Config(
                "Perintah instalasi [agy.install] untuk OS ini kosong".into(),
            ));
        }

        // Lock satu instalasi pada satu waktu.
        let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();
        {
            let mut guard = self.runtime.lock().expect("installer runtime lock poisoned");
            if guard.active_session_id.is_some() {
                return Err(AppError::BadRequest(
                    "Instalasi agy sedang berjalan. Tunggu hingga selesai atau batalkan terlebih dahulu."
                        .into(),
                ));
            }
            guard.active_session_id = Some(String::from("starting"));
            guard.cancel_tx = Some(cancel_tx);
        }

        if is_running_as_root() {
            tracing::warn!(
                "Menjalankan instalasi agy saat aplikasi berjalan sebagai root; disarankan memakai user non-root"
            );
        }

        let session_record =
            match db::sessions::create(&self.db, "Instalasi agy", "INSTALL", None, None).await {
                Ok(rec) => rec,
                Err(err) => {
                    self.clear_active_lock();
                    return Err(err);
                }
            };

        let cmd = build_install_command(shell_name, command_str);
        let (done_tx, done_rx) = oneshot::channel::<Option<i32>>();
        let done_tx_slot = Arc::new(Mutex::new(Some(done_tx)));
        let sessions_ref = self.sessions.clone();

        let live = match LiveSession::spawn_install(
            session_record.id.clone(),
            cmd,
            self.db.clone(),
            self.config.clone(),
            move |sid, exit_code| {
                sessions_ref.unregister_live(&sid);
                if let Some(tx) = done_tx_slot
                    .lock()
                    .expect("install done_tx lock poisoned")
                    .take()
                {
                    let _ = tx.send(exit_code);
                }
            },
        )
        .await
        {
            Ok(session) => session,
            Err(err) => {
                let _ = db::sessions::update_status(&self.db, &session_record.id, "CLOSED", true)
                    .await;
                self.clear_active_lock();
                return Err(err);
            }
        };

        self.sessions
            .register_live(session_record.id.clone(), live.clone());

        {
            let mut guard = self.runtime.lock().expect("installer runtime lock poisoned");
            guard.active_session_id = Some(session_record.id.clone());
        }

        let db = self.db.clone();
        let config = self.config.clone();
        let agy_health = self.agy_health.clone();
        let worker = self.worker.clone();
        let runtime = self.runtime.clone();
        let sid = session_record.id.clone();
        let timeout_secs = config.agy.install.timeout_secs.max(1);

        tokio::spawn(async move {
            let mut cancelled = false;
            let mut timed_out = false;
            let exit_code: Option<i32> = tokio::select! {
                res = done_rx => res.ok().flatten(),
                _ = &mut cancel_rx => {
                    cancelled = true;
                    live.close().await;
                    None
                }
                _ = tokio::time::sleep(Duration::from_secs(timeout_secs)) => {
                    timed_out = true;
                    live.close().await;
                    None
                }
            };

            let outcome = if cancelled {
                InstallOutcomeDto {
                    session_id: sid.clone(),
                    success: false,
                    exit_code: None,
                    version: None,
                    resolved_binary: None,
                    message: "Instalasi agy dibatalkan oleh pengguna.".into(),
                }
            } else if timed_out {
                InstallOutcomeDto {
                    session_id: sid.clone(),
                    success: false,
                    exit_code: None,
                    version: None,
                    resolved_binary: None,
                    message: format!("Instalasi agy dihentikan karena melebihi batas waktu ({timeout_secs} detik)."),
                }
            } else if exit_code == Some(0) {
                match scan_installed_binary(&config) {
                    Some(found_path) => {
                        let path_str = found_path.to_string_lossy().into_owned();
                        if let Err(err) =
                            db::settings::set(&db, SETTING_AGY_BINARY_OVERRIDE, &path_str).await
                        {
                            tracing::error!(error = %err, "Gagal menyimpan agy_binary_override ke app_settings");
                        }
                        let ver = probe_version(&found_path, VERSION_PROBE_TIMEOUT_SECS).await;
                        let _ = agy_health.check_now().await;
                        if agy_health.is_worker_allowed() {
                            worker.notify_new_job();
                        }
                        let ver_label = ver.clone().unwrap_or_else(|| "terdeteksi".to_string());
                        InstallOutcomeDto {
                            session_id: sid.clone(),
                            success: true,
                            exit_code,
                            version: ver,
                            resolved_binary: Some(path_str.clone()),
                            message: format!(
                                "agy berhasil dipasang ({ver_label}) di {path_str}. Buka sesi interaktif untuk login jika belum terautentikasi."
                            ),
                        }
                    }
                    None => {
                        let _ = agy_health.check_now().await;
                        InstallOutcomeDto {
                            session_id: sid.clone(),
                            success: false,
                            exit_code,
                            version: None,
                            resolved_binary: None,
                            message: "Skrip instalasi selesai (exit 0), tetapi binary agy belum ditemukan di PATH maupun lokasi umum. Atur path manual di Settings.".into(),
                        }
                    }
                }
            } else {
                let code_desc = exit_code
                    .map(|c| format!("exit code {c}"))
                    .unwrap_or_else(|| "tanpa exit code".to_string());
                InstallOutcomeDto {
                    session_id: sid.clone(),
                    success: false,
                    exit_code,
                    version: None,
                    resolved_binary: None,
                    message: format!("Instalasi agy gagal ({code_desc}). Periksa output terminal untuk detail."),
                }
            };

            tracing::info!(
                session_id = %sid,
                success = outcome.success,
                exit_code = ?outcome.exit_code,
                resolved_binary = ?outcome.resolved_binary,
                "Proses instalasi agy selesai"
            );

            let mut guard = runtime.lock().expect("installer runtime lock poisoned");
            guard.active_session_id = None;
            guard.cancel_tx = None;
            guard.last_outcome = Some(outcome);
        });

        Ok(session_record)
    }

    pub async fn cancel_install(&self) -> Result<(), AppError> {
        let cancel_tx = {
            let mut guard = self.runtime.lock().expect("installer runtime lock poisoned");
            guard.cancel_tx.take()
        };

        if let Some(tx) = cancel_tx {
            let _ = tx.send(());
            Ok(())
        } else {
            Err(AppError::BadRequest(
                "Tidak ada proses instalasi agy yang sedang berjalan".into(),
            ))
        }
    }

    fn clear_active_lock(&self) {
        let mut guard = self.runtime.lock().expect("installer runtime lock poisoned");
        guard.active_session_id = None;
        guard.cancel_tx = None;
    }
}

/// Membaca binary `agy` efektif secara dinamis dari `app_settings` (override), fallback ke `config.agy.binary`.
/// Selalu dipanggil saat spawn atau pengecekan agar perubahan pasca-instalasi berlaku tanpa restart.
pub async fn resolve_effective_binary(db: &MySqlPool, config: &AppConfig) -> String {
    match db::settings::get(db, SETTING_AGY_BINARY_OVERRIDE).await {
        Ok(Some(ov)) => ov,
        Ok(None) => config.agy.binary.clone(),
        Err(err) => {
            tracing::warn!(error = %err, "Gagal membaca agy_binary_override dari app_settings, memakai config");
            config.agy.binary.clone()
        }
    }
}

/// Membangun perintah shell instalasi HANYA dari `[agy.install]` di config (tanpa sudo, tanpa input user).
pub fn build_install_command(shell_name: &str, command_str: &str) -> CommandBuilder {
    let mut cmd = if cfg!(windows) {
        if shell_name.eq_ignore_ascii_case("cmd") {
            let mut c = CommandBuilder::new("cmd");
            c.args(["/C", command_str]);
            c
        } else {
            let mut c = CommandBuilder::new("powershell");
            c.args(["-NoProfile", "-Command", command_str]);
            c
        }
    } else {
        let mut c = CommandBuilder::new("sh");
        c.args(["-c", command_str]);
        c
    };
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd
}

/// Memeriksa apakah spesifikasi binary (path eksplisit atau nama program pada `PATH`) dapat ditemukan.
pub fn find_executable_path(binary_spec: &str) -> Option<PathBuf> {
    let trimmed = binary_spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let direct = Path::new(trimmed);
    if direct.components().count() > 1 || direct.is_absolute() {
        if direct.is_file() {
            return Some(direct.to_path_buf());
        }
        #[cfg(windows)]
        if direct.extension().is_none() {
            for ext in ["exe", "cmd", "bat"] {
                let with_ext = direct.with_extension(ext);
                if with_ext.is_file() {
                    return Some(with_ext);
                }
            }
        }
        return None;
    }

    if let Some(path_os) = env::var_os("PATH") {
        for dir in env::split_paths(&path_os) {
            if let Some(found) = check_binary_in_dir(&dir, trimmed) {
                return Some(found);
            }
        }
    }

    None
}

/// Memindai lokasi instalasi umum (`extra_search_paths`, lokasi standar OS, lalu `PATH`)
/// agar binary `agy` yang baru dipasang tetap terdeteksi meski `PATH` proses server belum ter-update.
pub fn scan_installed_binary(config: &AppConfig) -> Option<PathBuf> {
    let mut search_dirs: Vec<PathBuf> = Vec::new();
    search_dirs.extend(config.agy.install.extra_search_paths.iter().cloned());
    search_dirs.extend(common_install_dirs());

    for dir in &search_dirs {
        if let Some(found) = check_binary_in_dir(dir, "agy") {
            return Some(found);
        }
    }

    find_executable_path("agy").or_else(|| find_executable_path(&config.agy.binary))
}

fn check_binary_in_dir(dir: &Path, name: &str) -> Option<PathBuf> {
    let exact = dir.join(name);
    if exact.is_file() {
        return Some(exact);
    }
    #[cfg(windows)]
    {
        if Path::new(name).extension().is_none() {
            for ext in ["exe", "cmd", "bat"] {
                let candidate = dir.join(format!("{name}.{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn common_install_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();

    #[cfg(windows)]
    {
        if let Ok(local) = env::var("LOCALAPPDATA") {
            let base = PathBuf::from(&local);
            dirs.push(base.join("Programs").join("antigravity"));
            dirs.push(base.join("Programs").join("Antigravity"));
            dirs.push(base.join("antigravity").join("bin"));
            dirs.push(base.join("antigravity"));
        }
        if let Ok(profile) = env::var("USERPROFILE") {
            let base = PathBuf::from(&profile);
            dirs.push(base.join(".local").join("bin"));
            dirs.push(base.join(".antigravity").join("bin"));
            dirs.push(base.join(".cargo").join("bin"));
        }
    }

    #[cfg(not(windows))]
    {
        if let Ok(home) = env::var("HOME") {
            let base = PathBuf::from(&home);
            dirs.push(base.join(".local").join("bin"));
            dirs.push(base.join(".antigravity").join("bin"));
            dirs.push(base.join(".cargo").join("bin"));
            dirs.push(base.join("bin"));
        }
        dirs.push(PathBuf::from("/usr/local/bin"));
        dirs.push(PathBuf::from("/opt/antigravity/bin"));
    }

    dirs
}

pub async fn probe_version(binary_path: &Path, timeout_secs: u64) -> Option<String> {
    let mut cmd = Command::new(binary_path);
    cmd.arg("--version");
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    cmd.kill_on_drop(true);

    let child = cmd.spawn().ok()?;
    let output = tokio::time::timeout(Duration::from_secs(timeout_secs.max(2)), child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    stdout
        .lines()
        .chain(stderr.lines())
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|s| s.chars().take(120).collect())
}

pub fn current_os_label() -> &'static str {
    std::env::consts::OS
}

pub fn is_running_as_root() -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AgyInstallConfig;

    #[test]
    fn install_config_selects_expected_command_per_os() {
        let cfg = AgyInstallConfig::default();
        let (shell, cmd) = cfg.command_for_current_os();
        #[cfg(windows)]
        {
            assert_eq!(shell, "powershell");
            assert!(cmd.contains("install.ps1"));
        }
        #[cfg(not(windows))]
        {
            assert_eq!(shell, "sh");
            assert!(cmd.contains("install.sh"));
        }

        let mut cmd_cfg = AgyInstallConfig::default();
        cmd_cfg.windows_shell = "cmd".into();
        let (shell2, cmd2) = cmd_cfg.command_for_current_os();
        #[cfg(windows)]
        {
            assert_eq!(shell2, "cmd");
            assert!(cmd2.contains("install.cmd"));
        }
        #[cfg(not(windows))]
        {
            assert_eq!(shell2, "sh");
            assert!(cmd2.contains("install.sh"));
        }
    }

    #[test]
    fn find_executable_handles_missing_explicit_path() {
        assert!(find_executable_path("/path/that/does/not/exist/agy_missing").is_none());
    }
}
