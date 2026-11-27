use std::{
    process::Stdio,
    sync::{Arc, RwLock},
    time::Duration,
};

use sqlx::MySqlPool;
use tokio::{io::AsyncReadExt, process::Command};

use crate::{config::AppConfig, installer, protocol::SystemStatusDto, pty::tmux};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgyAuthStatus {
    Ready,
    Skipped,
    NotAuthenticated(String),
}

/// Memeriksa ketersediaan dan status login `agy` secara non-interaktif dengan timeout.
/// Jika gagal, server tetap berjalan tetapi `JobWorker` menahan eksekusi job dan UI
/// menampilkan banner peringatan yang jelas.
pub struct AgyHealthMonitor {
    db: MySqlPool,
    config: Arc<AppConfig>,
    status: RwLock<AgyAuthStatus>,
}

impl AgyHealthMonitor {
    pub fn new(db: MySqlPool, config: Arc<AppConfig>) -> Self {
        let initial = if config.agy.skip_auth_check {
            AgyAuthStatus::Skipped
        } else {
            AgyAuthStatus::NotAuthenticated("Pemeriksaan login agy belum dijalankan".into())
        };
        Self {
            db,
            config,
            status: RwLock::new(initial),
        }
    }

    pub fn current(&self) -> AgyAuthStatus {
        self.status.read().expect("agy auth status lock poisoned").clone()
    }

    pub fn is_worker_allowed(&self) -> bool {
        matches!(
            self.current(),
            AgyAuthStatus::Ready | AgyAuthStatus::Skipped
        )
    }

    pub fn dto(&self) -> SystemStatusDto {
        let tmux_available = self.config.agy.use_tmux && tmux::is_tmux_available();
        let interactive_full_permission = self.config.agy.interactive_full_permission();
        let job_full_permission = self.config.agy.job_full_permission();
        let full_permission_mode = interactive_full_permission || job_full_permission;
        match self.current() {
            AgyAuthStatus::Ready => SystemStatusDto {
                agy_ready: true,
                agy_skipped: false,
                agy_message: None,
                tmux_available,
                full_permission_mode,
                interactive_full_permission,
                job_full_permission,
            },
            AgyAuthStatus::Skipped => SystemStatusDto {
                agy_ready: true,
                agy_skipped: true,
                agy_message: None,
                tmux_available,
                full_permission_mode,
                interactive_full_permission,
                job_full_permission,
            },
            AgyAuthStatus::NotAuthenticated(msg) => SystemStatusDto {
                agy_ready: false,
                agy_skipped: false,
                agy_message: Some(msg),
                tmux_available,
                full_permission_mode,
                interactive_full_permission,
                job_full_permission,
            },
        }
    }

    pub async fn check_now(&self) -> AgyAuthStatus {
        let binary = installer::resolve_effective_binary(&self.db, &self.config).await;
        let resolved = installer::find_executable_path(&binary);

        if resolved.is_none() {
            let msg = format!(
                "Binary '{binary}' tidak ditemukan di server. Gunakan tombol Install agy di Settings/Sesi atau periksa agy.binary."
            );
            tracing::warn!(%msg, "Binary agy tidak ditemukan — worker antrean ditahan");
            let st = AgyAuthStatus::NotAuthenticated(msg);
            *self.status.write().expect("agy auth status lock poisoned") = st.clone();
            return st;
        }

        if self.config.agy.skip_auth_check {
            let st = AgyAuthStatus::Skipped;
            *self.status.write().expect("agy auth status lock poisoned") = st.clone();
            tracing::info!("Pengecekan login agy dilewati (agy.skip_auth_check = true)");
            return st;
        }

        let exec_path = resolved.unwrap();
        let args = self.config.agy.auth_check_args.clone();
        let timeout_secs = self.config.agy.auth_check_timeout_secs.max(2);

        let mut cmd = Command::new(&exec_path);
        cmd.args(&args);
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        cmd.kill_on_drop(true);

        let result = match cmd.spawn() {
            Ok(mut child) => {
                // Baca stdout/stderr di task terpisah dan tunggu `child.wait()` (bukan `wait_with_output`)
                // agar tidak hang di Windows bila proses anak/daemon `agy` mewarisi handle pipe.
                let stdout_task = child.stdout.take().map(|mut out| {
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        let _ = out.read_to_end(&mut buf).await;
                        buf
                    })
                });
                let stderr_task = child.stderr.take().map(|mut err| {
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        let _ = err.read_to_end(&mut buf).await;
                        buf
                    })
                });

                let wait_res =
                    tokio::time::timeout(Duration::from_secs(timeout_secs), child.wait()).await;

                match wait_res {
                    Ok(Ok(status)) if status.success() => {
                        if let Some(t) = stdout_task {
                            t.abort();
                        }
                        if let Some(t) = stderr_task {
                            t.abort();
                        }
                        tracing::info!(binary = %binary, "Pengecekan login agy berhasil");
                        AgyAuthStatus::Ready
                    }
                    Ok(Ok(status)) => {
                        let stderr_bytes = collect_pipe_briefly(stderr_task).await;
                        let stdout_bytes = collect_pipe_briefly(stdout_task).await;
                        let stderr = String::from_utf8_lossy(&stderr_bytes);
                        let stdout = String::from_utf8_lossy(&stdout_bytes);
                        let detail = first_meaningful_line(&stderr)
                            .or_else(|| first_meaningful_line(&stdout))
                            .unwrap_or_else(|| format!("exit code {:?}", status.code()));
                        let msg = format!(
                            "agy belum login atau sesi autentikasi tidak valid ({detail}). Jalankan '{binary}' sekali secara manual di terminal server untuk login, lalu klik 'Cek Ulang'."
                        );
                        tracing::warn!(%msg, "Pengecekan login agy gagal — worker antrean ditahan");
                        AgyAuthStatus::NotAuthenticated(msg)
                    }
                    Ok(Err(err)) => {
                        if let Some(t) = stdout_task {
                            t.abort();
                        }
                        if let Some(t) = stderr_task {
                            t.abort();
                        }
                        let msg = format!(
                            "Gagal membaca hasil pengecekan '{binary}': {err}. Pastikan agy terpasang dan sudah login."
                        );
                        tracing::warn!(%msg, "Pengecekan login agy gagal — worker antrean ditahan");
                        AgyAuthStatus::NotAuthenticated(msg)
                    }
                    Err(_) => {
                        let _ = child.kill().await;
                        if let Some(t) = stdout_task {
                            t.abort();
                        }
                        if let Some(t) = stderr_task {
                            t.abort();
                        }
                        let msg = format!(
                            "Pengecekan login '{binary}' melebihi timeout ({timeout_secs}d). Jalankan '{binary}' secara manual di server untuk memastikan login aktif."
                        );
                        tracing::warn!(%msg, "Pengecekan login agy timeout — worker antrean ditahan");
                        AgyAuthStatus::NotAuthenticated(msg)
                    }
                }
            }
            Err(err) => {
                let msg = format!(
                    "Binary '{binary}' tidak ditemukan atau tidak dapat dijalankan: {err}. Periksa agy.binary di config.toml."
                );
                tracing::warn!(%msg, "Binary agy tidak dapat dijalankan — worker antrean ditahan");
                AgyAuthStatus::NotAuthenticated(msg)
            }
        };

        *self.status.write().expect("agy auth status lock poisoned") = result.clone();
        result
    }
}

async fn collect_pipe_briefly(
    task: Option<tokio::task::JoinHandle<Vec<u8>>>,
) -> Vec<u8> {
    let Some(mut handle) = task else {
        return Vec::new();
    };
    match tokio::time::timeout(Duration::from_millis(250), &mut handle).await {
        Ok(Ok(bytes)) => bytes,
        _ => {
            handle.abort();
            Vec::new()
        }
    }
}

fn first_meaningful_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| {
            if line.len() > 200 {
                format!("{}...", &line[..200])
            } else {
                line.to_string()
            }
        })
}
