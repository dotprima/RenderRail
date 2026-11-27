#![cfg(feature = "ssr")]

use std::{path::PathBuf, sync::Arc, time::Duration};

use axum::{routing::get, Router};
use futures_util::{SinkExt, StreamExt};
use http::{header, Request};
use leptos::config::LeptosOptions;
use tokio::net::TcpListener;
use tokio_tungstenite::{connect_async, tungstenite::Message as TungMsg};

use renderrail::{
    ansi::sanitize_ansi,
    auth::{password, AuthService},
    config::{
        AgyConfig, AppConfig, AuthSecrets, CleanupConfig, DatabaseConfig, PtyConfig, ServerConfig,
        WorkerConfig,
    },
    db,
    protocol::{ClientWsMessage, ReplayAction, ReplayBuffer, ServerWsMessage, SessionMessageDto},
    pty::SessionManager,
    routes,
    state::AppState,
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

fn test_db_url() -> String {
    dotenvy::dotenv().ok();
    std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "mysql://root:@127.0.0.1:3306/renderrail".to_string())
}

async fn setup_test_state(broadcast_capacity: usize) -> (AppState, String) {
    let hash = password::hash_password("test-pass").expect("hash ok");
    let config = Arc::new(AppConfig {
        server: ServerConfig {
            allowed_origins: vec!["http://127.0.0.1:3000".into()],
            trusted_proxies: vec!["127.0.0.1".into()],
            cookie_secure: false,
            max_ws_message_bytes: 16_384,
            ..ServerConfig::default()
        },
        database: DatabaseConfig {
            url: test_db_url(),
            max_connections: 6,
        },
        agy: AgyConfig {
            binary: dummy_cli_path(),
            working_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            interactive_args: Vec::new(),
            job_args: Vec::new(),
            use_tmux: false,
            close_timeout_secs: 2,
        },
        worker: WorkerConfig::default(),
        pty: PtyConfig {
            flush_interval_ms: 50,
            flush_max_bytes: 2048,
            broadcast_capacity,
            reader_channel_capacity: 256,
        },
        cleanup: CleanupConfig::default(),
        auth: AuthSecrets {
            password_hash: hash,
            session_secret: "0123456789abcdef0123456789abcdef0123456789abcdef".into(),
        },
    });

    let pool = db::connect_and_migrate(&config.database)
        .await
        .expect("db connect + migrate");
    let auth = Arc::new(AuthService::from_config(&config).expect("auth init"));
    let cookie_header = auth
        .issue_session_cookie()
        .expect("issue cookie")
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let sessions = Arc::new(SessionManager::new(pool.clone(), config.clone()));

    let state = AppState {
        leptos_options: LeptosOptions::builder().output_name("renderrail").build(),
        config,
        db: pool,
        auth,
        sessions,
    };

    (state, cookie_header)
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

async fn cleanup_session(pool: &sqlx::MySqlPool, session_id: &str) {
    let _ = sqlx::query("DELETE FROM sessions WHERE id = ?")
        .bind(session_id)
        .execute(pool)
        .await;
}

#[tokio::test]
async fn pty_persists_without_ws_clients_and_monotonic_seq() {
    let (state, _) = setup_test_state(64).await;
    let session = state
        .sessions
        .create_interactive_session(Some("m2-no-ws-test".into()))
        .await
        .expect("create session");

    let live = state
        .sessions
        .get_live(&session.id)
        .expect("live session exists");

    // Tunggu output awal dari dummy_cli tanpa satu pun klien WS terhubung.
    let mut found_ready = false;
    for _ in 0..30 {
        let msgs = db::messages::list_after_seq(&state.db, &session.id, 0, 100)
            .await
            .expect("list messages");
        let combined: String = msgs.iter().map(|m| sanitize_ansi(&m.content)).collect();
        if combined.contains("READY") && combined.contains("ANSI_BOOT_OK") {
            found_ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(found_ready, "Output awal PTY harus tersimpan ke DB meski tanpa klien WS");

    live.send_input("BURST 25\n".into())
        .await
        .expect("send BURST");

    let mut found_last = false;
    for _ in 0..30 {
        let msgs = db::messages::list_after_seq(&state.db, &session.id, 0, 500)
            .await
            .expect("list messages");
        let combined: String = msgs.iter().map(|m| sanitize_ansi(&m.content)).collect();
        if combined.contains("LINE_24") {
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

    // Verifikasi seq monoton ketat 1..=N tanpa lompatan.
    let all = db::messages::list_after_seq(&state.db, &session.id, 0, 1000)
        .await
        .expect("list all");
    assert!(!all.is_empty());
    for (idx, row) in all.iter().enumerate() {
        assert_eq!(row.seq, (idx as u64) + 1, "seq harus monoton tanpa lompatan");
    }

    cleanup_session(&state.db, &session.id).await;
}

#[tokio::test]
async fn ws_rejects_unauthenticated_and_disallowed_origin() {
    let (state, cookie) = setup_test_state(64).await;
    let session = state
        .sessions
        .create_interactive_session(Some("m2-ws-sec-test".into()))
        .await
        .expect("create session");
    let base_ws = spawn_ws_server(state.clone()).await;
    let url = format!("{base_ws}/ws/sessions/{}", session.id);

    // 1. Tanpa cookie -> 401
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

    // 2. Origin tidak diizinkan -> 403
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
    cleanup_session(&state.db, &session.id).await;
}

#[tokio::test]
async fn ws_disconnect_keeps_pty_alive_and_reconnect_replays_without_duplicates() {
    let (state, cookie) = setup_test_state(64).await;
    let session = state
        .sessions
        .create_interactive_session(Some("m2-ws-reconnect-test".into()))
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

    // Koneksi WS #1
    let (mut ws1, _) = connect_async(build_ws_req(0)).await.expect("ws1 connect");
    let mut replay_buf = ReplayBuffer::new();
    let mut received: Vec<SessionMessageDto> = Vec::new();

    // Kirim input melalui WS #1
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
            let combined: String = received.iter().map(|m| sanitize_ansi(&m.content)).collect();
            if combined.contains("ECHO:hello-ws1") {
                break;
            }
        }
    }
    let combined1: String = received.iter().map(|m| sanitize_ansi(&m.content)).collect();
    assert!(combined1.contains("ECHO:hello-ws1"), "WS #1 harus menerima ECHO:hello-ws1");
    let seq_before_drop = replay_buf.last_seq();
    assert!(seq_before_drop > 0);

    // Putuskan WS #1
    let _ = ws1.close(None).await;
    drop(ws1);
    tokio::time::sleep(Duration::from_millis(150)).await;

    // Pastikan PTY tetap hidup setelah WS putus!
    let live = state
        .sessions
        .get_live(&session.id)
        .expect("PTY tidak boleh mati saat WS putus");
    assert!(!live.is_closed());

    // Kirim perintah saat tidak ada WS terhubung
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
            let combined: String = received.iter().map(|m| sanitize_ansi(&m.content)).collect();
            if combined.contains("ECHO:while-offline") {
                break;
            }
        }
    }

    let combined2: String = received.iter().map(|m| sanitize_ansi(&m.content)).collect();
    assert!(
        combined2.contains("ECHO:while-offline"),
        "WS #2 harus menerima pesan terlewat via replay"
    );

    // Pastikan tidak ada seq duplikat dan urutan ketat monoton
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

    cleanup_session(&state.db, &session.id).await;
}

#[tokio::test]
async fn ws_lag_triggers_resync_without_killing_session() {
    // broadcast_capacity minimum 32 di LiveSession, jadi kirim >40 input terpisah
    // tanpa membaca dari WS agar broadcast receiver mengalami Lagged.
    let (state, cookie) = setup_test_state(32).await;
    let session = state
        .sessions
        .create_interactive_session(Some("m2-ws-lag-test".into()))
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

    // Tunggu ReplayEnd awal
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

    // Banjiri broadcast (>45 pesan terpisah karena tiap Input di-flush langsung) tanpa membaca dari WS.
    let live = state.sessions.get_live(&session.id).expect("live");
    for i in 0..45 {
        live.send_input(format!("lag-{i}\n")).await.expect("send");
    }
    tokio::time::sleep(Duration::from_millis(400)).await;

    // Baca dari WS: pastikan klien bisa resync jika lagged dan menerima lag-44 tanpa putus.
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
            let combined: String = received.iter().map(|m| sanitize_ansi(&m.content)).collect();
            if combined.contains("ECHO:lag-44") {
                break;
            }
        }
    }

    // Pastikan sesi masih hidup dan seluruh pesan hingga lag-44 diterima tanpa duplikat seq.
    assert!(
        state.sessions.get_live(&session.id).is_some(),
        "Sesi PTY harus tetap hidup meski WS klien mengalami lag"
    );
    let combined: String = received.iter().map(|m| sanitize_ansi(&m.content)).collect();
    assert!(
        combined.contains("ECHO:lag-44"),
        "Klien harus menerima pesan hingga ECHO:lag-44 (saw_resync={saw_resync})"
    );
    for w in received.windows(2) {
        assert_eq!(w[1].seq, w[0].seq + 1, "seq harus berurutan ketat tanpa duplikat");
    }

    state.sessions.close_session(&session.id).await.ok();
    cleanup_session(&state.db, &session.id).await;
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
                created_at,
                replay,
            } => {
                let dto = SessionMessageDto {
                    seq,
                    direction,
                    content,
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
