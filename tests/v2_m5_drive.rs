#![cfg(feature = "ssr")]

mod common;

use std::{fs, path::PathBuf, sync::Arc, time::Duration};

use axum::{
    body::Body,
    http::{header, Request, StatusCode},
    routing::get,
    Router,
};
use leptos::config::LeptosOptions;
use tower::ServiceExt;

use renderrail::{
    agy_check::AgyHealthMonitor,
    auth::{password, AuthService},
    config::{
        AgyConfig, AgyInstallConfig, AppConfig, AuthSecrets, CleanupConfig, CompletionMode,
        DatabaseConfig, PtyConfig, ServerConfig, WorkerConfig, WorkspaceConfig,
    },
    db,
    installer::AgyInstaller,
    pty::SessionManager,
    routes,
    state::AppState,
    worker::JobWorker,
    workspace::{
        rel_path_within_root, resolve_existing_in_root, validate_relative_path, ProjectWatcherHub,
        ProjectWorkspace, MAX_REL_PATH_CHARS,
    },
};

fn dummy_cli_path() -> String {
    let target_dir = std::env::var("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target"));
    let name = if cfg!(windows) {
        "dummy_cli.exe"
    } else {
        "dummy_cli"
    };
    let path: PathBuf = target_dir.join("debug").join("examples").join(name);
    assert!(
        path.exists(),
        "Binary contoh {} belum dibuild. Jalankan: cargo build --example dummy_cli",
        path.display()
    );
    path.to_string_lossy().into_owned()
}

async fn setup_drive_state(with_rename_hook: bool) -> (AppState, String) {
    let hash = password::hash_password("test-pass").expect("hash ok");
    let ws_root = common::temp_workspace_dir("rr_v2m5_ws");
    let pool = common::connect_test_db().await;
    let config = Arc::new(AppConfig {
        server: ServerConfig {
            allowed_origins: vec!["http://127.0.0.1:3000".into()],
            trusted_proxies: vec!["127.0.0.1".into()],
            cookie_secure: false,
            ..ServerConfig::default()
        },
        database: DatabaseConfig {
            url: common::test_db_url(),
            max_connections: 6,
        },
        workspace: WorkspaceConfig {
            root: ws_root.clone(),
            watch_debounce_ms: 100,
            ..WorkspaceConfig::default()
        },
        agy: AgyConfig {
            binary: dummy_cli_path(),
            working_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            default_args: Vec::new(),
            resume_args: Vec::new(),
            job_args: vec!["--output-format".into(), "stream-json".into()],
            use_tmux: false,
            close_timeout_secs: 2,
            skip_auth_check: true,
            auth_check_args: Vec::new(),
            auth_check_timeout_secs: 5,
            install: AgyInstallConfig::default(),
        },
        worker: WorkerConfig {
            concurrency: 1,
            poll_interval_ms: 100,
            default_max_attempts: 1,
            retry_backoff_secs: 0,
            job_timeout_secs: 60,
            output_dir: ws_root.join("_legacy_out"),
            completion_mode: CompletionMode::ExitCode,
            verify_output_file: false,
            output_file_stable_ms: 50,
            prompt_marker: String::new(),
        },
        pty: PtyConfig::default(),
        cleanup: CleanupConfig::default(),
        auth: AuthSecrets {
            password_hash: hash,
            session_secret: "0123456789abcdef0123456789abcdef0123456789abcdef".into(),
        },
    });

    let auth = Arc::new(AuthService::from_config(&config).expect("auth init"));
    let cookie = auth
        .issue_session_cookie()
        .expect("cookie")
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let agy_health = Arc::new(AgyHealthMonitor::new(pool.clone(), config.clone()));
    let workspace = Arc::new(ProjectWorkspace::new(pool.clone(), &ws_root).expect("ws init"));
    let mut hub = ProjectWatcherHub::new(config.workspace.clone());
    if with_rename_hook {
        hub = hub.with_rename_hook(db::drive::build_watcher_rename_hook(
            pool.clone(),
            tokio::runtime::Handle::current(),
        ));
    }
    let watchers = Arc::new(hub);
    let sessions = Arc::new(SessionManager::new(
        pool.clone(),
        config.clone(),
        workspace.clone(),
    ));
    let worker = Arc::new(JobWorker::new(
        pool.clone(),
        config.clone(),
        workspace.clone(),
        sessions.clone(),
        agy_health.clone(),
    ));
    let installer = Arc::new(AgyInstaller::new(
        pool.clone(),
        config.clone(),
        sessions.clone(),
        agy_health.clone(),
        worker.clone(),
    ));

    let state = AppState {
        leptos_options: LeptosOptions::builder().output_name("renderrail").build(),
        config,
        db: pool,
        auth,
        agy_health,
        workspace,
        watchers,
        sessions,
        worker,
        installer,
    };

    (state, cookie)
}

#[tokio::test]
async fn drive_pin_validation_idempotency_missing_recovery_and_download() {
    let (state, cookie) = setup_drive_state(false).await;
    let (project, proj_dir) = state
        .workspace
        .allocate_new_project(Some("v2m5-drive-pin"))
        .await
        .expect("allocate");
    let pid = project.id;

    // 1. Validasi batas 700 karakter dan path jail.
    let too_long = "x".repeat(MAX_REL_PATH_CHARS + 1);
    let err = validate_relative_path(&too_long).expect_err("path > 700 harus ditolak");
    assert!(
        err.to_string().contains("700"),
        "pesan error harus menyebut batas 700: {err}"
    );
    assert!(validate_relative_path("../outside.txt").is_err());

    // 2. Pin idempoten tanpa duplikasi.
    let file_path = proj_dir.join("notes.md");
    fs::write(&file_path, b"# versi 1").unwrap();

    let first = db::drive::pin_idempotent(&state.db, pid, "notes.md", false, None)
        .await
        .expect("pin 1");
    let second = db::drive::pin_idempotent(&state.db, pid, "notes.md", false, None)
        .await
        .expect("pin 2 idempotent");
    assert_eq!(first.id, second.id);

    // 3. Download lewat endpoint file project yang sudah ada (?download=1 -> Content-Disposition: attachment).
    let app = Router::new()
        .route(
            "/api/projects/{id}/files/{*path}",
            get(routes::files::serve_project_file),
        )
        .with_state(state.clone());

    let resp = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/projects/{pid}/files/notes.md?download=1"))
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let disp = resp
        .headers()
        .get(header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(disp.starts_with("attachment;"), "disposition={disp}");
    let body = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
    assert_eq!(&body[..], b"# versi 1");

    // 4. Hapus file di disk -> pin tetap ada di DB, status disk missing; buat ulang -> aktif lagi.
    fs::remove_file(&file_path).unwrap();
    assert!(db::drive::get_by_id(&state.db, first.id).await.unwrap().is_some());
    assert!(
        resolve_existing_in_root(&proj_dir, "notes.md").is_err(),
        "file yang dihapus harus terdeteksi tidak ditemukan"
    );

    fs::write(&file_path, b"# versi 2").unwrap();
    let recovered = resolve_existing_in_root(&proj_dir, "notes.md").expect("aktif kembali");
    assert_eq!(fs::read_to_string(recovered).unwrap(), "# versi 2");

    // 5. Hapus project -> CASCADE menghapus pin Drive.
    state
        .workspace
        .delete_project_safe(pid)
        .await
        .expect("delete project");
    assert!(
        db::drive::get_by_id(&state.db, first.id)
            .await
            .unwrap()
            .is_none(),
        "pin harus ikut terhapus via ON DELETE CASCADE saat project dihapus"
    );
    let _ = fs::remove_dir_all(state.workspace.root());
}

#[tokio::test]
async fn drive_rename_updates_folder_prefix_dedupes_unique_and_hooks_watcher() {
    let (state, _) = setup_drive_state(true).await;
    let (project, proj_dir) = state
        .workspace
        .allocate_new_project(Some("v2m5-drive-rename"))
        .await
        .expect("allocate");
    let pid = project.id;

    // 1. Uji rename prefix folder + bentrok UNIQUE pada satu transaksi.
    db::drive::pin_idempotent(&state.db, pid, "docs", true, None)
        .await
        .unwrap();
    db::drive::pin_idempotent(&state.db, pid, "docs/readme.md", false, None)
        .await
        .unwrap();
    db::drive::pin_idempotent(&state.db, pid, "docs/sub/spec.md", false, None)
        .await
        .unwrap();
    // Pin tujuan sudah ada -> harus dideduplikasi tanpa error UNIQUE.
    db::drive::pin_idempotent(&state.db, pid, "archive/readme.md", false, None)
        .await
        .unwrap();

    let changed = db::drive::apply_rename(&state.db, pid, "docs", "archive")
        .await
        .expect("apply_rename ok");
    assert_eq!(changed, 3);

    let paths = db::drive::list_paths_for_project(&state.db, pid)
        .await
        .unwrap();
    assert_eq!(
        paths,
        vec![
            "archive".to_string(),
            "archive/readme.md".to_string(),
            "archive/sub/spec.md".to_string()
        ]
    );

    // 2. Uji event rename lewat watcher (best-effort; jika OS mengirim RenameMode::Both, pin ikut pindah).
    let old_file = proj_dir.join("draft.txt");
    let new_file = proj_dir.join("final.txt");
    fs::write(&old_file, b"draft").unwrap();
    db::drive::pin_idempotent(&state.db, pid, "draft.txt", false, None)
        .await
        .unwrap();

    let _sub = state.watchers.subscribe(pid, &proj_dir).expect("watch");
    tokio::time::sleep(Duration::from_millis(150)).await;
    fs::rename(&old_file, &new_file).unwrap();

    // Tunggu sebentar agar debouncer + async hook sempat memproses rename.
    let mut moved = false;
    for _ in 0..25 {
        let p = db::drive::list_paths_for_project(&state.db, pid)
            .await
            .unwrap();
        if p.iter().any(|s| s == "final.txt") {
            moved = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        moved,
        "rename file di folder terpantau seharusnya menyelaraskan pin Drive ke final.txt"
    );

    let _ = state.workspace.delete_project_safe(pid).await;
    let _ = fs::remove_dir_all(state.workspace.root());
}

#[tokio::test]
async fn worker_auto_pin_output_pins_inside_project_and_ignores_outside() {
    let (state, _) = setup_drive_state(false).await;
    let (project, proj_dir) = state
        .workspace
        .allocate_new_project(Some("v2m5-autopin"))
        .await
        .expect("allocate");
    let pid = project.id;

    // 1. Uji rel_path_within_root menolak file di luar folder project.
    let outside = state.workspace.root().join("outside_render.mp4");
    fs::write(&outside, b"outside").unwrap();
    assert!(
        rel_path_within_root(&proj_dir, &outside).is_err(),
        "path di luar folder project harus ditolak dan diabaikan oleh auto-pin"
    );

    // 2. Jalankan job dengan auto_pin_output = true yang menghasilkan file di dalam folder project.
    let out_sub = proj_dir.join("renders");
    fs::create_dir_all(&out_sub).unwrap();
    let target = out_sub.join("clip_final.mp4");
    let prompt = format!("MAKE_FILE:{}", target.display());

    state.worker.start();
    let job = db::jobs::create(&state.db, &prompt, 1, Some(pid), true)
        .await
        .expect("create job");
    state.worker.notify_new_job();

    let mut done = None;
    for _ in 0..60 {
        let cur = db::jobs::get_by_id(&state.db, &job.id)
            .await
            .unwrap()
            .unwrap();
        if cur.status == "COMPLETED" || cur.status == "FAILED" {
            done = Some(cur);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    state.worker.shutdown_and_wait().await;

    let finished = done.expect("job selesai");
    assert_eq!(finished.status, "COMPLETED", "error: {:?}", finished.error);

    let pinned = db::drive::list_paths_for_project(&state.db, pid)
        .await
        .unwrap();
    assert_eq!(pinned, vec!["renders/clip_final.mp4".to_string()]);

    let _ = sqlx::query("DELETE FROM jobs WHERE id = ?")
        .bind(&job.id)
        .execute(&state.db)
        .await;
    if let Some(sid) = finished.session_id {
        let _ = sqlx::query("DELETE FROM sessions WHERE id = ?")
            .bind(sid)
            .execute(&state.db)
            .await;
    }
    let _ = state.workspace.delete_project_safe(pid).await;
    let _ = fs::remove_dir_all(state.workspace.root());
}
