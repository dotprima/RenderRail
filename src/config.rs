use std::{
    env, fs,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
};

use serde::Deserialize;

use crate::error::AppError;

#[derive(Debug, Clone, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub database: DatabaseConfig,
    #[serde(default)]
    pub workspace: WorkspaceConfig,
    #[serde(default)]
    pub agy: AgyConfig,
    #[serde(default)]
    pub worker: WorkerConfig,
    #[serde(default)]
    pub pty: PtyConfig,
    #[serde(default)]
    pub cleanup: CleanupConfig,
    #[serde(skip)]
    pub auth: AuthSecrets,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct WorkspaceConfig {
    pub root: PathBuf,
    pub watch_debounce_ms: u64,
    pub watch_ignore: Vec<String>,
    pub max_dir_entries: usize,
    pub max_text_preview_bytes: usize,
}

impl Default for WorkspaceConfig {
    fn default() -> Self {
        Self {
            root: PathBuf::from("./projects"),
            watch_debounce_ms: 250,
            watch_ignore: vec![
                ".git".to_string(),
                "node_modules".to_string(),
                "__pycache__".to_string(),
            ],
            max_dir_entries: 1000,
            max_text_preview_bytes: 2 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub bind_addr: String,
    pub port: u16,
    pub allowed_origins: Vec<String>,
    pub trusted_proxies: Vec<String>,
    pub cookie_secure: bool,
    pub session_ttl_hours: u64,
    pub max_ws_message_bytes: usize,
    pub max_prompt_bytes: usize,
    pub login_rate_limit_per_minute: u32,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: "127.0.0.1".to_string(),
            port: 3000,
            allowed_origins: vec!["http://127.0.0.1:3000".to_string()],
            trusted_proxies: vec!["127.0.0.1".to_string()],
            cookie_secure: false,
            session_ttl_hours: 168,
            max_ws_message_bytes: 65_536,
            max_prompt_bytes: 32_768,
            login_rate_limit_per_minute: 10,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct DatabaseConfig {
    pub url: String,
    pub max_connections: u32,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            url: String::new(),
            max_connections: 10,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct AgyInstallConfig {
    pub linux: String,
    pub windows_powershell: String,
    pub windows_cmd: String,
    /// Pilihan shell Windows: "powershell" (default) atau "cmd".
    pub windows_shell: String,
    /// Batas waktu maksimum instalasi (detik). Default 600 (10 menit).
    pub timeout_secs: u64,
    /// Direktori tambahan opsional yang ikut dipindai saat deteksi binary pasca-instalasi.
    pub extra_search_paths: Vec<PathBuf>,
}

impl Default for AgyInstallConfig {
    fn default() -> Self {
        Self {
            linux: "curl -fsSL https://antigravity.google/cli/install.sh | bash".to_string(),
            windows_powershell: "irm https://antigravity.google/cli/install.ps1 | iex".to_string(),
            windows_cmd: "curl -fsSL https://antigravity.google/cli/install.cmd -o install.cmd && install.cmd && del install.cmd".to_string(),
            windows_shell: "powershell".to_string(),
            timeout_secs: 600,
            extra_search_paths: Vec::new(),
        }
    }
}

impl AgyInstallConfig {
    pub fn command_for_current_os(&self) -> (&'static str, &str) {
        if cfg!(windows) {
            if self.windows_shell.eq_ignore_ascii_case("cmd") {
                ("cmd", self.windows_cmd.as_str())
            } else {
                ("powershell", self.windows_powershell.as_str())
            }
        } else {
            ("sh", self.linux.as_str())
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct AgyConfig {
    pub binary: String,
    pub working_dir: PathBuf,
    #[serde(alias = "interactive_args")]
    pub default_args: Vec<String>,
    pub resume_args: Vec<String>,
    pub job_args: Vec<String>,
    pub use_tmux: bool,
    pub close_timeout_secs: u64,
    /// Lewati pengecekan login `agy` saat startup (berguna untuk dev/test dengan dummy binary).
    pub skip_auth_check: bool,
    /// Argumen perintah ringan non-interaktif untuk mengecek status login `agy`.
    pub auth_check_args: Vec<String>,
    pub auth_check_timeout_secs: u64,
    pub install: AgyInstallConfig,
}

impl AgyConfig {
    pub fn interactive_full_permission(&self) -> bool {
        self.default_args
            .iter()
            .any(|a| a == "--dangerously-skip-permissions")
    }

    pub fn resume_full_permission(&self) -> bool {
        self.resume_args
            .iter()
            .any(|a| a == "--dangerously-skip-permissions")
    }

    pub fn resume_uses_continue_flag(&self) -> bool {
        self.resume_args
            .iter()
            .any(|a| a == "-c" || a == "--continue")
    }

    pub fn job_full_permission(&self) -> bool {
        self.job_args
            .iter()
            .any(|a| a == "--dangerously-skip-permissions")
    }

    pub fn has_full_permission_flag(&self) -> bool {
        self.interactive_full_permission()
            || self.resume_full_permission()
            || self.job_full_permission()
    }
}

impl Default for AgyConfig {
    fn default() -> Self {
        Self {
            binary: "agy".to_string(),
            working_dir: PathBuf::from("."),
            default_args: vec!["--dangerously-skip-permissions".to_string()],
            resume_args: vec![
                "--dangerously-skip-permissions".to_string(),
                "-c".to_string(),
            ],
            job_args: vec![
                "--dangerously-skip-permissions".to_string(),
                "--output-format".to_string(),
                "stream-json".to_string(),
            ],
            use_tmux: true,
            close_timeout_secs: 5,
            skip_auth_check: false,
            auth_check_args: vec!["models".to_string()],
            auth_check_timeout_secs: 10,
            install: AgyInstallConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct WorkerConfig {
    pub concurrency: usize,
    pub poll_interval_ms: u64,
    pub default_max_attempts: u32,
    pub retry_backoff_secs: u64,
    /// Batas waktu maksimum satu job berjalan (detik). 0 = tanpa batas.
    pub job_timeout_secs: u64,
    pub output_dir: PathBuf,
    pub completion_mode: CompletionMode,
    pub verify_output_file: bool,
    pub output_file_stable_ms: u64,
    pub prompt_marker: String,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            concurrency: 1,
            poll_interval_ms: 1000,
            default_max_attempts: 3,
            retry_backoff_secs: 5,
            job_timeout_secs: 1800,
            output_dir: PathBuf::from("./output"),
            completion_mode: CompletionMode::ExitCode,
            verify_output_file: false,
            output_file_stable_ms: 1500,
            prompt_marker: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompletionMode {
    ExitCode,
    PromptMarker,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct PtyConfig {
    pub initial_cols: u16,
    pub initial_rows: u16,
    /// Batas jumlah sesi interaktif OPEN bersamaan (0 = tanpa batas).
    pub max_active_sessions: usize,
    pub flush_interval_ms: u64,
    pub flush_max_bytes: usize,
    pub broadcast_capacity: usize,
    pub reader_channel_capacity: usize,
    /// Batas total byte riwayat per sesi interaktif di DB (0 = tanpa batas).
    pub max_history_bytes: usize,
    /// Batas byte tail saat replay awal (`last_seq = 0`) agar browser tidak hang.
    pub replay_max_bytes: usize,
}

impl Default for PtyConfig {
    fn default() -> Self {
        Self {
            initial_cols: 100,
            initial_rows: 30,
            max_active_sessions: 5,
            flush_interval_ms: 75,
            flush_max_bytes: 32_768,
            broadcast_capacity: 256,
            reader_channel_capacity: 512,
            max_history_bytes: 4 * 1024 * 1024,
            replay_max_bytes: 512 * 1024,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct CleanupConfig {
    pub enabled: bool,
    pub retention_days: u32,
    pub interval_hours: u64,
}

impl Default for CleanupConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            retention_days: 30,
            interval_hours: 24,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AuthSecrets {
    pub password_hash: String,
    pub session_secret: String,
}

impl AppConfig {
    pub fn load() -> Result<Self, AppError> {
        let config_path = env::var("RENDERRAIL_CONFIG").unwrap_or_else(|_| "config.toml".into());
        let mut cfg: AppConfig = if PathBuf::from(&config_path).exists() {
            let raw = fs::read_to_string(&config_path).map_err(|e| {
                AppError::Config(format!("Gagal membaca {config_path}: {e}"))
            })?;
            toml::from_str(&raw).map_err(|e| {
                AppError::Config(format!("Gagal parsing {config_path}: {e}"))
            })?
        } else {
            AppConfig {
                server: ServerConfig::default(),
                database: DatabaseConfig::default(),
                workspace: WorkspaceConfig::default(),
                agy: AgyConfig::default(),
                worker: WorkerConfig::default(),
                pty: PtyConfig::default(),
                cleanup: CleanupConfig::default(),
                auth: AuthSecrets::default(),
            }
        };

        cfg.apply_env_overrides()?;
        cfg.validate()?;
        Ok(cfg)
    }

    fn apply_env_overrides(&mut self) -> Result<(), AppError> {
        if let Ok(v) = env::var("DATABASE_URL") {
            if !v.trim().is_empty() {
                self.database.url = v;
            }
        }
        if let Ok(v) = env::var("RENDERRAIL_BIND_ADDR") {
            if !v.trim().is_empty() {
                self.server.bind_addr = v;
            }
        }
        if let Ok(v) = env::var("RENDERRAIL_PORT") {
            self.server.port = v
                .parse()
                .map_err(|_| AppError::Config("RENDERRAIL_PORT harus angka port valid".into()))?;
        }
        if let Ok(v) = env::var("RENDERRAIL_ALLOWED_ORIGINS") {
            let list: Vec<String> = v
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if !list.is_empty() {
                self.server.allowed_origins = list;
            }
        }
        if let Ok(v) = env::var("RENDERRAIL_TRUSTED_PROXIES") {
            let list: Vec<String> = v
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            self.server.trusted_proxies = list;
        }
        if let Ok(v) = env::var("RENDERRAIL_COOKIE_SECURE") {
            self.server.cookie_secure = parse_bool(&v, "RENDERRAIL_COOKIE_SECURE")?;
        }
        if let Ok(v) = env::var("RENDERRAIL_AGY_BINARY") {
            if !v.trim().is_empty() {
                self.agy.binary = v;
            }
        }
        if let Ok(v) = env::var("RENDERRAIL_WORKING_DIR") {
            if !v.trim().is_empty() {
                self.agy.working_dir = PathBuf::from(v);
            }
        }
        if let Ok(v) = env::var("RENDERRAIL_WORKSPACE_ROOT") {
            if !v.trim().is_empty() {
                self.workspace.root = PathBuf::from(v);
            }
        }
        if let Ok(v) = env::var("RENDERRAIL_OUTPUT_DIR") {
            if !v.trim().is_empty() {
                self.worker.output_dir = PathBuf::from(v);
            }
        }
        if let Ok(v) = env::var("RENDERRAIL_CONCURRENCY") {
            self.worker.concurrency = v.parse().map_err(|_| {
                AppError::Config("RENDERRAIL_CONCURRENCY harus angka positif".into())
            })?;
        }
        if let Ok(v) = env::var("RENDERRAIL_SKIP_AUTH_CHECK") {
            self.agy.skip_auth_check = parse_bool(&v, "RENDERRAIL_SKIP_AUTH_CHECK")?;
        }

        self.auth.password_hash = env::var("RENDERRAIL_PASSWORD_HASH").unwrap_or_default();
        self.auth.session_secret = env::var("RENDERRAIL_SESSION_SECRET").unwrap_or_default();

        Ok(())
    }

    fn validate(&self) -> Result<(), AppError> {
        if self.database.url.trim().is_empty() {
            return Err(AppError::Config(
                "DATABASE_URL wajib diisi via environment atau config.toml".into(),
            ));
        }
        if self.auth.password_hash.trim().is_empty() {
            return Err(AppError::Config(
                "RENDERRAIL_PASSWORD_HASH wajib diisi. Generate dengan: renderrail hash-password"
                    .into(),
            ));
        }
        if self.auth.session_secret.len() < 32 {
            return Err(AppError::Config(
                "RENDERRAIL_SESSION_SECRET wajib minimal 32 karakter".into(),
            ));
        }
        if self.worker.concurrency == 0 {
            return Err(AppError::Config(
                "worker.concurrency minimal 1".into(),
            ));
        }
        if self.server.login_rate_limit_per_minute == 0 {
            return Err(AppError::Config(
                "server.login_rate_limit_per_minute minimal 1".into(),
            ));
        }
        if self.server.allowed_origins.is_empty() {
            return Err(AppError::Config(
                "server.allowed_origins wajib berisi minimal satu origin valid".into(),
            ));
        }
        let _ = self.parsed_trusted_proxies()?;
        let _ = self.socket_addr()?;
        Ok(())
    }

    pub fn parsed_trusted_proxies(&self) -> Result<Vec<IpAddr>, AppError> {
        self.server
            .trusted_proxies
            .iter()
            .map(|raw| {
                raw.trim().parse::<IpAddr>().map_err(|e| {
                    AppError::Config(format!(
                        "IP trusted_proxies tidak valid '{raw}': {e}"
                    ))
                })
            })
            .collect()
    }

    pub fn socket_addr(&self) -> Result<SocketAddr, AppError> {
        format!("{}:{}", self.server.bind_addr, self.server.port)
            .parse()
            .map_err(|e| AppError::Config(format!("Alamat bind tidak valid: {e}")))
    }
}

fn parse_bool(raw: &str, name: &str) -> Result<bool, AppError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" => Ok(true),
        "0" | "false" | "no" => Ok(false),
        _ => Err(AppError::Config(format!("{name} harus true atau false"))),
    }
}
