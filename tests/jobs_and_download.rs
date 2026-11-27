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
use uuid::Uuid;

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
    workspace::{ProjectWatcherHub, ProjectWorkspace},
};

static WORKER_TEST_MUTEX: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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

async fn setup_jobs_state(output_dir: PathBuf, verify_output_file: bool) -> (AppState, String) {
    let hash = password::hash_password("test-pass").expect("hash ok");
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
            root: output_dir.join("_projects"),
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
            default_max_attempts: 2,
            retry_backoff_secs: 0,
            job_timeout_secs: 60,
            output_dir,
            completion_mode: CompletionMode::ExitCode,
            verify_output_file,
            output_file_stable_ms: 80,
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
    let workspace =
        Arc::new(ProjectWorkspace::new(pool.clone(), &config.workspace.root).expect("ws"));
    let watchers = Arc::new(ProjectWatcherHub::new(config.workspace.clone()));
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

async fn cleanup_job_and_session(pool: &sqlx::MySqlPool, job_id: &str) {
    if let Ok(Some(job)) = db::jobs::get_by_id(pool, job_id).await {
        let _ = sqlx::query("DELETE FROM jobs WHERE id = ?")
            .bind(job_id)
            .execute(pool)
            .await;
        if let Some(sid) = job.session_id {
            let _ = sqlx::query("DELETE FROM sessions WHERE id = ?")
                .bind(sid)
                .execute(pool)
                .await;
        }
    }
}

#[tokio::test]
async fn worker_executes_job_streams_logs_and_verifies_output_file() {
    let _guard = WORKER_TEST_MUTEX.lock().await;
    let tmp_dir = std::env::temp_dir().join(format!("rr_jobs_ok_{}", Uuid::new_v4()));
    let out_dir = tmp_dir.join("out");
    fs::create_dir_all(&out_dir).unwrap();

    let (state, _) = setup_jobs_state(out_dir.clone(), true).await;
    state.worker.start();

    let target_file = out_dir.join("render_result.mp4");
    let prompt = format!("MAKE_FILE:{}", target_file.display());
    let job = db::jobs::create(&state.db, &prompt, 2, None, false)
        .await
        .expect("create job");
    state.worker.notify_new_job();

    let mut finished = None;
    for _ in 0..60 {
        let cur = db::jobs::get_by_id(&state.db, &job.id)
            .await
            .unwrap()
            .unwrap();
        if cur.status == "COMPLETED" || cur.status == "FAILED" {
            finished = Some(cur);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    state.worker.shutdown();

    let done = finished.expect("job harus selesai");
    assert_eq!(done.status, "COMPLETED", "error: {:?}", done.error);
    assert!(done.output_path.is_some());
    let sid = done
        .session_id
        .as_deref()
        .expect("jobs.session_id harus terisi");

    let sess = db::sessions::get_by_id(&state.db, sid)
        .await
        .unwrap()
        .expect("sesi job harus ada");
    assert_eq!(sess.kind, "JOB");
    assert_eq!(sess.status, "CLOSED");

    let logs = db::messages::list_after_seq(&state.db, sid, 0, 100)
        .await
        .unwrap();
    assert!(logs.len() >= 2, "log stream-json harus tersimpan");
    for (idx, row) in logs.iter().enumerate() {
        assert_eq!(row.seq, (idx as u64) + 1);
        assert!(row.content.is_some());
    }

    cleanup_job_and_session(&state.db, &job.id).await;
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn worker_retries_transient_failure_and_handles_permanent_failure() {
    let _guard = WORKER_TEST_MUTEX.lock().await;
    let tmp_dir = std::env::temp_dir().join(format!("rr_jobs_retry_{}", Uuid::new_v4()));
    let out_dir = tmp_dir.join("out");
    fs::create_dir_all(&out_dir).unwrap();

    let (state, _) = setup_jobs_state(out_dir.clone(), false).await;
    state.worker.start();

    let marker = tmp_dir.join("fail_once.marker");
    let job_retry =
        db::jobs::create(&state.db, &format!("FAIL_ONCE:{}", marker.display()), 2, None, false)
            .await
            .expect("create retry job");
    let job_fail = db::jobs::create(&state.db, "ALWAYS_FAIL", 2, None, false)
        .await
        .expect("create fail job");
    state.worker.notify_new_job();

    for _ in 0..80 {
        let j1 = db::jobs::get_by_id(&state.db, &job_retry.id)
            .await
            .unwrap()
            .unwrap();
        let j2 = db::jobs::get_by_id(&state.db, &job_fail.id)
            .await
            .unwrap()
            .unwrap();
        if j1.status == "COMPLETED" && j2.status == "FAILED" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    state.worker.shutdown();

    let j1 = db::jobs::get_by_id(&state.db, &job_retry.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(j1.status, "COMPLETED");
    assert_eq!(j1.attempts, 2);

    let j2 = db::jobs::get_by_id(&state.db, &job_fail.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(j2.status, "FAILED");
    assert_eq!(j2.attempts, 2);
    assert!(j2.error.is_some());

    // Manual retry harus me-reset job FAILED ke PENDING dengan attempts = 0.
    let reset = db::jobs::reset_for_manual_retry(&state.db, &job_fail.id)
        .await
        .unwrap();
    assert_eq!(reset, 1);
    let j2_reset = db::jobs::get_by_id(&state.db, &job_fail.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(j2_reset.status, "PENDING");
    assert_eq!(j2_reset.attempts, 0);

    cleanup_job_and_session(&state.db, &job_retry.id).await;
    cleanup_job_and_session(&state.db, &job_fail.id).await;
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn cancel_running_job_terminates_process() {
    let _guard = WORKER_TEST_MUTEX.lock().await;
    let tmp_dir = std::env::temp_dir().join(format!("rr_jobs_cancel_{}", Uuid::new_v4()));
    let out_dir = tmp_dir.join("out");
    fs::create_dir_all(&out_dir).unwrap();

    let (state, _) = setup_jobs_state(out_dir, false).await;
    state.worker.start();

    let job = db::jobs::create(&state.db, "SLEEP_JOB:15000", 1, None, false)
        .await
        .expect("create sleep job");
    state.worker.notify_new_job();

    let mut started = false;
    for _ in 0..40 {
        let cur = db::jobs::get_by_id(&state.db, &job.id)
            .await
            .unwrap()
            .unwrap();
        if cur.status == "PROCESSING" {
            started = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(started, "Job harus masuk status PROCESSING");

    state
        .worker
        .cancel_job(&job.id)
        .await
        .expect("cancel job ok");

    tokio::time::sleep(Duration::from_millis(250)).await;
    state.worker.shutdown();

    let final_job = db::jobs::get_by_id(&state.db, &job.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(final_job.status, "CANCELLED");

    cleanup_job_and_session(&state.db, &job.id).await;
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn download_endpoint_supports_range_and_blocks_path_traversal() {
    let tmp_dir = std::env::temp_dir().join(format!("rr_jobs_dl_{}", Uuid::new_v4()));
    let out_dir = tmp_dir.join("out");
    fs::create_dir_all(&out_dir).unwrap();

    let valid_file = out_dir.join("sample.mp4");
    let payload = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    fs::write(&valid_file, payload).unwrap();

    let outside_file = tmp_dir.join("outside.mp4");
    fs::write(&outside_file, b"secret-outside").unwrap();

    let (state, cookie) = setup_jobs_state(out_dir.clone(), false).await;

    let ok_job_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO jobs (id, prompt, status, attempts, max_attempts, output_path, auto_pin_output)
         VALUES (?, 'dl ok', 'COMPLETED', 1, 1, ?, 0)",
    )
    .bind(&ok_job_id)
    .bind(valid_file.to_string_lossy().as_ref())
    .execute(&state.db)
    .await
    .unwrap();

    let evil_job_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO jobs (id, prompt, status, attempts, max_attempts, output_path, auto_pin_output)
         VALUES (?, 'dl evil', 'COMPLETED', 1, 1, ?, 0)",
    )
    .bind(&evil_job_id)
    .bind(outside_file.to_string_lossy().as_ref())
    .execute(&state.db)
    .await
    .unwrap();

    let app = Router::new()
        .route(
            "/api/jobs/{id}/download",
            get(routes::download::download_job_output),
        )
        .with_state(state.clone());

    // 1. Tanpa cookie -> 401
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/jobs/{ok_job_id}/download"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 2. Full download -> 200 + Accept-Ranges: bytes + body utuh
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/jobs/{ok_job_id}/download"))
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(header::ACCEPT_RANGES)
            .and_then(|v| v.to_str().ok()),
        Some("bytes")
    );
    assert_eq!(
        resp.headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("video/mp4")
    );
    let body = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
    assert_eq!(&body[..], payload);

    // 3. Partial Range -> 206 Partial Content
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/jobs/{ok_job_id}/download"))
                .header(header::COOKIE, &cookie)
                .header(header::RANGE, "bytes=0-9")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        resp.headers()
            .get(header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok()),
        Some("bytes 0-9/36")
    );
    let part = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
    assert_eq!(&part[..], b"0123456789");

    // 4. Range tidak valid -> 416
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/jobs/{ok_job_id}/download"))
                .header(header::COOKIE, &cookie)
                .header(header::RANGE, "bytes=999-1000")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::RANGE_NOT_SATISFIABLE);

    // 5. Path di luar output_dir -> 403 Forbidden
    let resp = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/jobs/{evil_job_id}/download"))
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    cleanup_job_and_session(&state.db, &ok_job_id).await;
    cleanup_job_and_session(&state.db, &evil_job_id).await;
    let _ = fs::remove_dir_all(&tmp_dir);
}
