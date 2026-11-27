#![cfg(feature = "ssr")]

mod common;

use std::{fs, path::PathBuf, sync::Arc, time::Duration};

use axum::{
    body::Body,
    http::{header, Request, StatusCode},
    routing::get,
    Router,
};
use futures_util::StreamExt;
use leptos::config::LeptosOptions;
use tokio::net::TcpListener;
use tokio_tungstenite::{connect_async, tungstenite::Message as TungMsg};
use tower::ServiceExt;

use renderrail::{
    agy_check::AgyHealthMonitor,
    auth::{password, AuthService},
    config::{
        AgyConfig, AgyInstallConfig, AppConfig, AuthSecrets, CleanupConfig, DatabaseConfig,
        PtyConfig, ServerConfig, WorkerConfig, WorkspaceConfig,
    },
    installer::AgyInstaller,
    protocol::FileWatchServerMsg,
    pty::SessionManager,
    routes,
    state::AppState,
    worker::JobWorker,
    workspace::{ProjectWatcherHub, ProjectWorkspace},
};

async fn setup_files_test_state() -> (AppState, String) {
    let hash = password::hash_password("test-pass").expect("hash ok");
    let ws_root = common::temp_workspace_dir("rr_v2m4_ws");
    let pool = common::connect_test_db().await;
    let config = Arc::new(AppConfig {
        server: ServerConfig {
            allowed_origins: vec!["http://127.0.0.1:3000".into()],
            trusted_proxies: vec!["127.0.0.1".into()],
            cookie_secure: false,
            max_ws_message_bytes: 16_384,
            ..ServerConfig::default()
        },
        database: DatabaseConfig {
            url: common::test_db_url(),
            max_connections: 6,
        },
        workspace: WorkspaceConfig {
            root: ws_root.clone(),
            watch_debounce_ms: 80,
            ..WorkspaceConfig::default()
        },
        agy: AgyConfig {
            binary: "agy".into(),
            working_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            default_args: Vec::new(),
            resume_args: Vec::new(),
            job_args: Vec::new(),
            use_tmux: false,
            close_timeout_secs: 2,
            skip_auth_check: true,
            auth_check_args: Vec::new(),
            auth_check_timeout_secs: 5,
            install: AgyInstallConfig::default(),
        },
        worker: WorkerConfig::default(),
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

#[tokio::test]
async fn file_endpoint_enforces_auth_path_jail_range_and_security_headers() {
    let (state, cookie) = setup_files_test_state().await;
    let (project, proj_dir) = state
        .workspace
        .allocate_new_project(Some("v2m4-files-sec"))
        .await
        .expect("allocate project");
    let pid = project.id;

    // File rahasia di luar project root untuk menguji path jail.
    let outside_secret = state.workspace.root().join("outside_secret.txt");
    fs::write(&outside_secret, b"TOP_SECRET").unwrap();

    // Siapkan berbagai jenis file di dalam project.
    fs::write(proj_dir.join("index.html"), b"<script>alert(1)</script>").unwrap();
    fs::write(
        proj_dir.join("icon.svg"),
        b"<svg xmlns='http://www.w3.org/2000/svg'></svg>",
    )
    .unwrap();
    fs::write(proj_dir.join("app.js"), b"console.log('hi');").unwrap();
    fs::write(proj_dir.join("data.xml"), b"<root/>").unwrap();
    let video_bytes = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    fs::write(proj_dir.join("clip.mp4"), video_bytes).unwrap();

    let app = Router::new()
        .route(
            "/api/projects/{id}/files/{*path}",
            get(routes::files::serve_project_file),
        )
        .with_state(state.clone());

    // 1. Tanpa cookie -> 401
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/projects/{pid}/files/index.html"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 2. Path traversal (%2e%2e) -> 403/400 (tidak boleh 200)
    for bad in [
        format!("/api/projects/{pid}/files/%2e%2e/outside_secret.txt"),
        format!("/api/projects/{pid}/files/sub/%2e%2e/%2e%2e/outside_secret.txt"),
        format!("/api/projects/{pid}/files/CON"),
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&bad)
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(
            matches!(resp.status(), StatusCode::FORBIDDEN | StatusCode::BAD_REQUEST),
            "path berbahaya {bad} harus ditolak, status={}",
            resp.status()
        );
    }

    // 3. Symlink escape (bila OS mengizinkan pembuatan symlink)
    #[cfg(unix)]
    {
        let link_path = proj_dir.join("escape_link.txt");
        if std::os::unix::fs::symlink(&outside_secret, &link_path).is_ok() {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("/api/projects/{pid}/files/escape_link.txt"))
                        .header(header::COOKIE, &cookie)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        }
    }

    // 4. HTML / JS / XML -> text/plain + nosniff + CSP: sandbox
    for name in ["index.html", "app.js", "data.xml"] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/projects/{pid}/files/{name}"))
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "file {name}");
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("text/plain; charset=utf-8"),
            "file {name} harus text/plain"
        );
        assert_eq!(
            resp.headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            resp.headers()
                .get("content-security-policy")
                .and_then(|v| v.to_str().ok()),
            Some("sandbox"),
            "file {name} wajib CSP sandbox"
        );
    }

    // 5. SVG -> image/svg+xml + nosniff + CSP: sandbox (dirender hanya via <img>)
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/projects/{pid}/files/icon.svg"))
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("image/svg+xml")
    );
    assert_eq!(
        resp.headers()
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        resp.headers()
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok()),
        Some("sandbox")
    );

    // 6. Video HTTP Range 206 + nosniff + ?download=1 attachment + 416 invalid range
    let resp_range = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/projects/{pid}/files/clip.mp4"))
                .header(header::COOKIE, &cookie)
                .header(header::RANGE, "bytes=0-9")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_range.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        resp_range
            .headers()
            .get(header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok()),
        Some("bytes 0-9/36")
    );
    assert_eq!(
        resp_range
            .headers()
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    let body = axum::body::to_bytes(resp_range.into_body(), 1024)
        .await
        .unwrap();
    assert_eq!(&body[..], b"0123456789");

    let resp_416 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/projects/{pid}/files/clip.mp4"))
                .header(header::COOKIE, &cookie)
                .header(header::RANGE, "bytes=999-1200")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_416.status(), StatusCode::RANGE_NOT_SATISFIABLE);

    let resp_dl = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/projects/{pid}/files/clip.mp4?download=1"))
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_dl.status(), StatusCode::OK);
    let disp = resp_dl
        .headers()
        .get(header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(disp.starts_with("attachment;"), "disposition={disp}");

    let _ = state.workspace.delete_project_safe(pid).await;
    let _ = fs::remove_dir_all(state.workspace.root());
}

#[tokio::test]
async fn file_watcher_ws_enforces_auth_origin_and_streams_live_events() {
    let (state, cookie) = setup_files_test_state().await;
    let (project, proj_dir) = state
        .workspace
        .allocate_new_project(Some("v2m4-ws-watch"))
        .await
        .expect("allocate project");
    let pid = project.id;

    let app = Router::new()
        .route("/ws/projects/{id}/files", get(routes::ws_files::project_files_ws))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let ws_url = format!("ws://{addr}/ws/projects/{pid}/files");

    // 1. Tanpa cookie -> 401
    let req_no_auth = http::Request::builder()
        .uri(&ws_url)
        .header(header::HOST, "127.0.0.1")
        .header(header::ORIGIN, "http://127.0.0.1:3000")
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
        .body(())
        .unwrap();
    let err = connect_async(req_no_auth).await.expect_err("must reject 401");
    assert!(err.to_string().contains("401"), "expected 401, got {err}");

    // 2. Origin tidak diizinkan -> 403
    let req_bad_origin = http::Request::builder()
        .uri(&ws_url)
        .header(header::HOST, "127.0.0.1")
        .header(header::COOKIE, &cookie)
        .header(header::ORIGIN, "https://evil.example.com")
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
        .body(())
        .unwrap();
    let err = connect_async(req_bad_origin)
        .await
        .expect_err("must reject 403");
    assert!(err.to_string().contains("403"), "expected 403, got {err}");

    // 3. Koneksi valid -> menerima Ready, lalu event saat file dibuat di folder project
    let req_ok = http::Request::builder()
        .uri(&ws_url)
        .header(header::HOST, "127.0.0.1")
        .header(header::COOKIE, &cookie)
        .header(header::ORIGIN, "http://127.0.0.1:3000")
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
        .body(())
        .unwrap();
    let (mut ws, _) = connect_async(req_ok).await.expect("ws connect ok");

    let first = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .expect("ready timeout")
        .expect("stream item")
        .expect("ws ok");
    let TungMsg::Text(ready_txt) = first else {
        panic!("expected text frame Ready");
    };
    let parsed_ready: FileWatchServerMsg = serde_json::from_str(&ready_txt).expect("valid json");
    assert!(matches!(parsed_ready, FileWatchServerMsg::Ready { .. }));

    // Tulis file baru di dalam project dir dan pastikan event watcher datang.
    fs::write(proj_dir.join("hello_live.txt"), b"hello watcher").unwrap();

    let mut saw_file_event = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(TungMsg::Text(txt)))) =
            tokio::time::timeout(Duration::from_millis(250), ws.next()).await
        {
            if let Ok(FileWatchServerMsg::Event { event }) =
                serde_json::from_str::<FileWatchServerMsg>(&txt)
            {
                if event.rel_path == "hello_live.txt" {
                    saw_file_event = true;
                    break;
                }
            }
        }
    }
    assert!(
        saw_file_event,
        "WS watcher harus mengirim event saat file baru dibuat di folder project"
    );

    let _ = ws.close(None).await;
    drop(ws);
    let _ = state.workspace.delete_project_safe(pid).await;
    let _ = fs::remove_dir_all(state.workspace.root());
}
