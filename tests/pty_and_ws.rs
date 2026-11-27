#![cfg(feature = "ssr")]

mod common;

use std::{path::PathBuf, sync::Arc, time::Duration};

use axum::{routing::get, Router};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use futures_util::{SinkExt, StreamExt};
use http::{header, Request};
use leptos::config::LeptosOptions;
use tokio::net::TcpListener;
use tokio_tungstenite::{connect_async, tungstenite::Message as TungMsg};

use renderrail::{
    agy_check::AgyHealthMonitor,
    ansi::sanitize_ansi,
    auth::{password, AuthService},
    config::{
        AgyConfig, AgyInstallConfig, AppConfig, AuthSecrets, CleanupConfig, DatabaseConfig,
        PtyConfig, ServerConfig, WorkerConfig, WorkspaceConfig,
    },
    db,
    installer::AgyInstaller,
    protocol::{ClientWsMessage, ReplayAction, ReplayBuffer, ServerWsMessage, SessionMessageDto},
    pty::SessionManager,
    routes,
    state::AppState,
    worker::JobWorker,
    workspace::{ProjectWatcherHub, ProjectWorkspace},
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

async fn setup_test_state_with_pty(pty: PtyConfig) -> (AppState, String) {
    let hash = password::hash_password("test-pass").expect("hash ok");
    let ws_root = common::temp_workspace_dir("rr_pty_ws");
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
            ..WorkspaceConfig::default()
        },
        agy: AgyConfig {
            binary: dummy_cli_path(),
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
        pty,
        cleanup: CleanupConfig::default(),
        auth: AuthSecrets {
            password_hash: hash,
            session_secret: "0123456789abcdef0123456789abcdef0123456789abcdef".into(),
        },
    });

    let auth = Arc::new(AuthService::from_config(&config).expect("auth init"));
    let cookie_header = auth
        .issue_session_cookie()
        .expect("issue cookie")
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let agy_health = Arc::new(AgyHealthMonitor::new(pool.clone(), config.clone()));
    let workspace = Arc::new(ProjectWorkspace::new(pool.clone(), &ws_root).expect("workspace init"));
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

    (state, cookie_header)
}

async fn setup_test_state(broadcast_capacity: usize) -> (AppState, String) {
    setup_test_state_with_pty(PtyConfig {
        initial_cols: 100,
        initial_rows: 30,
        max_active_sessions: 10,
        flush_interval_ms: 50,
        flush_max_bytes: 2048,
        broadcast_capacity,
        reader_channel_capacity: 256,
        max_history_bytes: 4 * 1024 * 1024,
        replay_max_bytes: 512 * 1024,
    })
    .await
}

async fn spawn_ws_server(state: AppState) -> String {
    let app = Router::new()
        .route("/ws/sessions/{id}", get(routes::ws::session_ws))
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("ws://{addr}")
}

async fn cleanup_session(state: &AppState, session_id: &str) {
    let pid = db::sessions::get_by_id(&state.db, session_id)
        .await
        .ok()
        .flatten()
        .and_then(|s| s.project_id);
    let _ = sqlx::query("DELETE FROM sessions WHERE id = ?")
        .bind(session_id)
        .execute(&state.db)
        .await;
    if let Some(id) = pid {
        let _ = state.workspace.delete_project_safe(id).await;
    }
    let _ = std::fs::remove_dir_all(state.workspace.root());
}

fn decode_records_raw(rows: &[db::messages::SessionMessageRecord]) -> Vec<u8> {
    let mut out = Vec::new();
    for r in rows {
        if r.direction == "out" {
            if let Some(ref p) = r.payload {
                out.extend_from_slice(p);
            }
        }
    }
    out
}

fn decode_dtos_raw(msgs: &[SessionMessageDto]) -> Vec<u8> {
    let mut out = Vec::new();
    for m in msgs {
        if m.direction == "out" {
            if let Some(ref b64) = m.data_b64 {
                if let Ok(bytes) = BASE64.decode(b64) {
                    out.extend_from_slice(&bytes);
                }
            }
        }
    }
    out
}

#[tokio::test]
async fn pty_persists_raw_bytes_without_ws_clients_and_monotonic_seq() {
    let (state, _) = setup_test_state(64).await;
    let session = state
        .sessions
        .create_interactive_session(Some("pty-no-ws-test".into()), None)
        .await
        .expect("create session");

    let live = state
        .sessions
        .get_live(&session.id)
        .expect("live session exists");

    let mut found_ready = false;
    let mut saw_raw_ansi = false;
    for _ in 0..30 {
        let msgs = db::messages::list_after_seq(&state.db, &session.id, 0, 100)
            .await
            .expect("list messages");
        let raw_bytes = decode_records_raw(&msgs);
        let raw_text = String::from_utf8_lossy(&raw_bytes);
        let clean = sanitize_ansi(&raw_text);
        if raw_bytes.windows(2).any(|w| w == b"\x1b[") {
            saw_raw_ansi = true;
        }
        if clean.contains("READY") && clean.contains("ANSI_BOOT_OK") {
            found_ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(found_ready, "Output awal PTY harus tersimpan ke DB meski tanpa klien WS");
    assert!(saw_raw_ansi, "Escape sequence ANSI mentah harus dipertahankan di kolom payload");

    live.send_input("BURST 25\n".into())
        .await
        .expect("send BURST");

    let mut found_last = false;
    for _ in 0..30 {
        let msgs = db::messages::list_after_seq(&state.db, &session.id, 0, 500)
            .await
            .expect("list messages");
        let raw_bytes = decode_records_raw(&msgs);
        let clean = sanitize_ansi(&String::from_utf8_lossy(&raw_bytes));
        if clean.contains("LINE_24") {
            found_last = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(found_last, "Seluruh output burst harus tersimpan ke DB");

    state
        .sessions
        .close_session(&session.id)
        .await
        .expect("close session");

    let refreshed = db::sessions::get_by_id(&state.db, &session.id)
        .await
        .expect("get session")
        .expect("exists");
    assert_eq!(refreshed.status, "CLOSED");
    assert!(refreshed.closed_at.is_some());

    let all = db::messages::list_after_seq(&state.db, &session.id, 0, 1000)
        .await
        .expect("list all");
    assert!(!all.is_empty());
    for (idx, row) in all.iter().enumerate() {
        assert_eq!(row.seq, (idx as u64) + 1, "seq harus monoton tanpa lompatan");
        assert!(row.payload.is_some(), "sesi interaktif menyimpan byte mentah di payload");
    }

    cleanup_session(&state, &session.id).await;
}

#[tokio::test]
async fn history_pruning_caps_stored_bytes_and_preserves_monotonic_seq() {
    let (state, _) = setup_test_state_with_pty(PtyConfig {
        initial_cols: 100,
        initial_rows: 30,
        max_active_sessions: 10,
        flush_interval_ms: 40,
        flush_max_bytes: 1024,
        broadcast_capacity: 64,
        reader_channel_capacity: 256,
        // Batas ketat 2000 byte agar pemangkasan terpicu saat burst 400 baris (~3.5 KB).
        max_history_bytes: 2000,
        replay_max_bytes: 2000,
    })
    .await;

    let session = state
        .sessions
        .create_interactive_session(Some("pty-prune-test".into()), None)
        .await
        .expect("create session");
    let live = state.sessions.get_live(&session.id).expect("live");

    live.send_input("BURST 400\n".into())
        .await
        .expect("send BURST 400");

    for _ in 0..50 {
        let msgs = db::messages::list_after_seq(&state.db, &session.id, 0, 1000)
            .await
            .expect("list");
        let clean = sanitize_ansi(&String::from_utf8_lossy(&decode_records_raw(&msgs)));
        if clean.contains("LINE_399") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    state.sessions.close_session(&session.id).await.expect("close");

    let stored = db::messages::total_stored_bytes(&state.db, &session.id)
        .await
        .expect("total bytes");
    assert!(
        stored <= 2000,
        "Total riwayat tersimpan ({stored} byte) harus terpangkas <= max_history_bytes (2000)"
    );

    let remaining = db::messages::list_after_seq(&state.db, &session.id, 0, 1000)
        .await
        .expect("remaining");
    assert!(!remaining.is_empty());
    // Setelah pemangkasan, baris tertua yang tersisa memiliki seq > 1 dan tetap monoton ketat.
    assert!(remaining[0].seq > 1, "Baris terlama seharusnya sudah dipangkas");
    for w in remaining.windows(2) {
        assert_eq!(w[1].seq, w[0].seq + 1);
    }

    cleanup_session(&state, &session.id).await;
}

#[tokio::test]
async fn ws_rejects_unauthenticated_and_disallowed_origin() {
    let (state, cookie) = setup_test_state(64).await;
    let session = state
        .sessions
        .create_interactive_session(Some("pty-ws-sec-test".into()), None)
        .await
        .expect("create session");
    let base_ws = spawn_ws_server(state.clone()).await;
    let url = format!("{base_ws}/ws/sessions/{}", session.id);

    let req_no_auth = Request::builder()
        .uri(&url)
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

    let req_bad_origin = Request::builder()
        .uri(&url)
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

    state.sessions.close_session(&session.id).await.ok();
    cleanup_session(&state, &session.id).await;
}

#[tokio::test]
async fn ws_resize_disconnect_and_reconnect_replay_without_duplicates() {
    let (state, cookie) = setup_test_state(64).await;
    let session = state
        .sessions
        .create_interactive_session(Some("pty-ws-reconnect-test".into()), None)
        .await
        .expect("create session");
    let base_ws = spawn_ws_server(state.clone()).await;

    let build_ws_req = |last_seq: u64| {
        Request::builder()
            .uri(format!(
                "{base_ws}/ws/sessions/{}?last_seq={last_seq}",
                session.id
            ))
            .header(header::HOST, "127.0.0.1")
            .header(header::COOKIE, &cookie)
            .header(header::ORIGIN, "http://127.0.0.1:3000")
            .header(header::CONNECTION, "Upgrade")
            .header(header::UPGRADE, "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
            .body(())
            .unwrap()
    };

    let (mut ws1, _) = connect_async(build_ws_req(0)).await.expect("ws1 connect");
    let mut replay_buf = ReplayBuffer::new();
    let mut received: Vec<SessionMessageDto> = Vec::new();

    // Kirim resize lalu input melalui WS #1
    let resize_json = serde_json::to_string(&ClientWsMessage::Resize { cols: 128, rows: 40 }).unwrap();
    ws1.send(TungMsg::Text(resize_json.into()))
        .await
        .expect("send resize");

    let input_json = serde_json::to_string(&ClientWsMessage::Input {
        data: "hello-ws1\n".into(),
    })
    .unwrap();
    ws1.send(TungMsg::Text(input_json.into()))
        .await
        .expect("send input");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(TungMsg::Text(txt)))) =
            tokio::time::timeout(Duration::from_millis(200), ws1.next()).await
        {
            apply_server_msg(&txt, &mut replay_buf, &mut received);
            let clean = sanitize_ansi(&String::from_utf8_lossy(&decode_dtos_raw(&received)));
            if clean.contains("ECHO:hello-ws1") {
                break;
            }
        }
    }
    let clean1 = sanitize_ansi(&String::from_utf8_lossy(&decode_dtos_raw(&received)));
    assert!(clean1.contains("ECHO:hello-ws1"), "WS #1 harus menerima ECHO:hello-ws1");
    let seq_before_drop = replay_buf.last_seq();
    assert!(seq_before_drop > 0);

    // Putuskan WS #1
    let _ = ws1.close(None).await;
    drop(ws1);
    tokio::time::sleep(Duration::from_millis(150)).await;

    let live = state
        .sessions
        .get_live(&session.id)
        .expect("PTY tidak boleh mati saat WS putus");
    assert!(!live.is_closed());

    live.send_input("while-offline\n".into())
        .await
        .expect("send offline input");
    tokio::time::sleep(Duration::from_millis(350)).await;

    // Sambung ulang WS #2 memakai last_seq terakhir
    let (mut ws2, _) = connect_async(build_ws_req(seq_before_drop))
        .await
        .expect("ws2 reconnect");

    let deadline2 = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline2 {
        if let Ok(Some(Ok(TungMsg::Text(txt)))) =
            tokio::time::timeout(Duration::from_millis(200), ws2.next()).await
        {
            apply_server_msg(&txt, &mut replay_buf, &mut received);
            let clean = sanitize_ansi(&String::from_utf8_lossy(&decode_dtos_raw(&received)));
            if clean.contains("ECHO:while-offline") {
                break;
            }
        }
    }

    let clean2 = sanitize_ansi(&String::from_utf8_lossy(&decode_dtos_raw(&received)));
    assert!(
        clean2.contains("ECHO:while-offline"),
        "WS #2 harus menerima pesan terlewat via replay"
    );

    for w in received.windows(2) {
        assert_eq!(w[1].seq, w[0].seq + 1, "seq harus berurutan tanpa duplikat");
    }

    // Tutup sesi -> WS #2 harus menerima event Closed
    let close_task = {
        let mgr = state.sessions.clone();
        let sid = session.id.clone();
        tokio::spawn(async move { mgr.close_session(&sid).await })
    };

    let mut saw_closed = false;
    let deadline3 = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline3 {
        if let Ok(Some(Ok(TungMsg::Text(txt)))) =
            tokio::time::timeout(Duration::from_millis(200), ws2.next()).await
        {
            if let Ok(ServerWsMessage::Closed { status }) = serde_json::from_str(&txt) {
                assert_eq!(status, "CLOSED");
                saw_closed = true;
                break;
            }
        }
    }
    close_task.await.unwrap().expect("close ok");
    assert!(saw_closed, "WS klien harus menerima event closed saat sesi ditutup");

    cleanup_session(&state, &session.id).await;
}

#[tokio::test]
async fn ws_lag_triggers_resync_without_killing_session() {
    let (state, cookie) = setup_test_state(32).await;
    let session = state
        .sessions
        .create_interactive_session(Some("pty-ws-lag-test".into()), None)
        .await
        .expect("create session");
    let base_ws = spawn_ws_server(state.clone()).await;

    let req = Request::builder()
        .uri(format!("{base_ws}/ws/sessions/{}?last_seq=0", session.id))
        .header(header::HOST, "127.0.0.1")
        .header(header::COOKIE, &cookie)
        .header(header::ORIGIN, "http://127.0.0.1:3000")
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
        .body(())
        .unwrap();

    let (mut ws, _) = connect_async(req).await.expect("ws connect");
    let mut replay_buf = ReplayBuffer::new();
    let mut received: Vec<SessionMessageDto> = Vec::new();

    let start_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < start_deadline {
        if let Ok(Some(Ok(TungMsg::Text(txt)))) =
            tokio::time::timeout(Duration::from_millis(200), ws.next()).await
        {
            apply_server_msg(&txt, &mut replay_buf, &mut received);
            if matches!(
                serde_json::from_str::<ServerWsMessage>(&txt),
                Ok(ServerWsMessage::ReplayEnd { .. })
            ) {
                break;
            }
        }
    }

    let live = state.sessions.get_live(&session.id).expect("live");
    for i in 0..45 {
        live.send_input(format!("lag-{i}\n")).await.expect("send");
    }
    tokio::time::sleep(Duration::from_millis(400)).await;

    let mut saw_resync = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(TungMsg::Text(txt)))) =
            tokio::time::timeout(Duration::from_millis(250), ws.next()).await
        {
            if let Ok(ServerWsMessage::ResyncRequired { .. }) = serde_json::from_str(&txt) {
                saw_resync = true;
                let sync_cmd = serde_json::to_string(&ClientWsMessage::Sync {
                    last_seq: replay_buf.last_seq(),
                })
                .unwrap();
                ws.send(TungMsg::Text(sync_cmd.into())).await.expect("send sync");
                continue;
            }
            apply_server_msg(&txt, &mut replay_buf, &mut received);
            let clean = sanitize_ansi(&String::from_utf8_lossy(&decode_dtos_raw(&received)));
            if clean.contains("ECHO:lag-44") {
                break;
            }
        }
    }

    assert!(
        state.sessions.get_live(&session.id).is_some(),
        "Sesi PTY harus tetap hidup meski WS klien mengalami lag"
    );
    let clean = sanitize_ansi(&String::from_utf8_lossy(&decode_dtos_raw(&received)));
    assert!(
        clean.contains("ECHO:lag-44"),
        "Klien harus menerima pesan hingga ECHO:lag-44 (saw_resync={saw_resync})"
    );
    for w in received.windows(2) {
        assert_eq!(w[1].seq, w[0].seq + 1, "seq harus berurutan ketat tanpa duplikat");
    }

    state.sessions.close_session(&session.id).await.ok();
    cleanup_session(&state, &session.id).await;
}

fn apply_server_msg(
    txt: &str,
    replay_buf: &mut ReplayBuffer,
    received: &mut Vec<SessionMessageDto>,
) {
    if let Ok(parsed) = serde_json::from_str::<ServerWsMessage>(txt) {
        match parsed {
            ServerWsMessage::ReplayStart { .. } => replay_buf.on_replay_start(),
            ServerWsMessage::Message {
                seq,
                direction,
                content,
                data_b64,
                created_at,
                replay,
            } => {
                let dto = SessionMessageDto {
                    seq,
                    direction,
                    content,
                    data_b64,
                    created_at,
                };
                if let ReplayAction::Emit(item) = replay_buf.on_message(dto, replay) {
                    received.push(item);
                }
            }
            ServerWsMessage::ReplayEnd { last_seq } => {
                let res = replay_buf.on_replay_end(last_seq);
                received.extend(res.flushed);
            }
            _ => {}
        }
    }
}
