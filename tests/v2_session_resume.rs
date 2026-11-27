#![cfg(feature = "ssr")]

mod common;

use std::{fs, path::PathBuf, sync::Arc, time::Duration};

use leptos::config::LeptosOptions;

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
    pty::SessionManager,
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

async fn setup_resume_state(max_active_sessions: usize, resume_args: Vec<String>) -> AppState {
    let hash = password::hash_password("test-pass").expect("hash ok");
    let ws_root = common::temp_workspace_dir("rr_v2_resume_ws");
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
            ..WorkspaceConfig::default()
        },
        agy: AgyConfig {
            binary: dummy_cli_path(),
            working_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            default_args: vec!["--dangerously-skip-permissions".into()],
            resume_args,
            job_args: vec!["--output-format".into(), "stream-json".into()],
            use_tmux: false,
            close_timeout_secs: 2,
            skip_auth_check: true,
            auth_check_args: Vec::new(),
            auth_check_timeout_secs: 5,
            install: AgyInstallConfig::default(),
        },
        worker: WorkerConfig::default(),
        pty: PtyConfig {
            max_active_sessions,
            flush_interval_ms: 40,
            ..PtyConfig::default()
        },
        cleanup: CleanupConfig::default(),
        auth: AuthSecrets {
            password_hash: hash,
            session_secret: "0123456789abcdef0123456789abcdef0123456789abcdef".into(),
        },
    });

    let auth = Arc::new(AuthService::from_config(&config).expect("auth init"));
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

    AppState {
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
    }
}

fn decode_out_bytes(rows: &[db::messages::SessionMessageRecord]) -> Vec<u8> {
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

#[tokio::test]
async fn resume_continues_monotonic_seq_inserts_esc_c_marker_and_spawns_with_resume_args() {
    let state = setup_resume_state(
        5,
        vec!["--dangerously-skip-permissions".into(), "-c".into()],
    )
    .await;

    let sess = state
        .sessions
        .create_interactive_session(Some("resume-seq-test".into()), None)
        .await
        .expect("create session");
    let pid = sess.project_id.expect("project_id");

    // Tunggu output awal lalu tutup sesi.
    for _ in 0..30 {
        let rows = db::messages::list_after_seq(&state.db, &sess.id, 0, 200)
            .await
            .unwrap();
        let text = sanitize_ansi(&String::from_utf8_lossy(&decode_out_bytes(&rows)));
        if text.contains("READY") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }

    state.sessions.close_session(&sess.id).await.expect("close");
    let seq_before = db::messages::max_seq(&state.db, &sess.id).await.unwrap();
    assert!(seq_before > 0);

    // Lanjutkan sesi yang sama.
    let resumed = state
        .sessions
        .resume_interactive_session(&sess.id)
        .await
        .expect("resume ok");
    assert_eq!(resumed.id, sess.id);
    assert_eq!(resumed.status, "OPEN");
    assert!(resumed.closed_at.is_none());
    assert_eq!(resumed.resume_count, 1);
    assert!(resumed.last_resumed_at.is_some());

    let live = state.sessions.get_live(&sess.id).expect("live after resume");
    live.send_input("PRINT_ARGS\n".into()).await.expect("send args");

    let mut saw_resume_args = false;
    for _ in 0..35 {
        let rows = db::messages::list_after_seq(&state.db, &sess.id, seq_before, 200)
            .await
            .unwrap();
        let clean = sanitize_ansi(&String::from_utf8_lossy(&decode_out_bytes(&rows)));
        if clean.contains("ARGS:--dangerously-skip-permissions -c") {
            saw_resume_args = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        saw_resume_args,
        "proses hasil resume harus memakai agy.resume_args dari config"
    );

    state.sessions.close_session(&sess.id).await.expect("close 2");

    let all = db::messages::list_after_seq(&state.db, &sess.id, 0, 1000)
        .await
        .unwrap();
    assert!(!all.is_empty());
    for (idx, row) in all.iter().enumerate() {
        assert_eq!(
            row.seq,
            (idx as u64) + 1,
            "seq harus berlanjut monoton tanpa lompatan atau duplikat"
        );
    }

    // Baris tepat setelah seq_before wajib memuat reset ESC c + penanda pemisah sebelum output proses baru.
    let marker_row = all
        .iter()
        .find(|r| r.seq == seq_before + 1)
        .expect("marker row at seq_before + 1");
    let marker_bytes = marker_row.payload.as_deref().unwrap_or(&[]);
    assert!(
        marker_bytes.windows(2).any(|w| w == b"\x1bc"),
        "penanda resume harus diawali ESC c (reset terminal)"
    );
    let marker_text = String::from_utf8_lossy(marker_bytes);
    assert!(
        marker_text.contains("sesi dilanjutkan"),
        "penanda resume harus memuat teks 'sesi dilanjutkan': {marker_text:?}"
    );

    let _ = sqlx::query("DELETE FROM sessions WHERE id = ?")
        .bind(&sess.id)
        .execute(&state.db)
        .await;
    let _ = state.workspace.delete_project_safe(pid).await;
    let _ = fs::remove_dir_all(state.workspace.root());
}

#[tokio::test]
async fn resume_is_atomic_under_concurrent_requests() {
    let state = setup_resume_state(5, vec!["-c".into()]).await;
    let sess = state
        .sessions
        .create_interactive_session(Some("resume-atomic-test".into()), None)
        .await
        .expect("create");
    let pid = sess.project_id.expect("project_id");

    state.sessions.close_session(&sess.id).await.expect("close");

    let s1 = state.sessions.clone();
    let s2 = state.sessions.clone();
    let id1 = sess.id.clone();
    let id2 = sess.id.clone();

    let (r1, r2) = tokio::join!(
        s1.resume_interactive_session(&id1),
        s2.resume_interactive_session(&id2),
    );

    let ok_count = usize::from(r1.is_ok()) + usize::from(r2.is_ok());
    let err_count = usize::from(r1.is_err()) + usize::from(r2.is_err());
    assert_eq!(ok_count, 1, "hanya tepat satu permintaan resume yang boleh sukses");
    assert_eq!(err_count, 1, "permintaan kedua harus ditolak secara atomik");

    let refreshed = db::sessions::get_by_id(&state.db, &sess.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(refreshed.resume_count, 1);
    assert_eq!(state.sessions.active_interactive_count(), 1);

    state.sessions.close_session(&sess.id).await.ok();
    let _ = sqlx::query("DELETE FROM sessions WHERE id = ?")
        .bind(&sess.id)
        .execute(&state.db)
        .await;
    let _ = state.workspace.delete_project_safe(pid).await;
    let _ = fs::remove_dir_all(state.workspace.root());
}

#[tokio::test]
async fn resume_guards_deleted_project_install_session_and_active_limit() {
    let state = setup_resume_state(1, vec!["-c".into()]).await;

    // 1. Sesi INSTALL tidak bisa dilanjutkan.
    let install_sess = db::sessions::create(&state.db, "Install agy", "INSTALL", None, None)
        .await
        .unwrap();
    db::sessions::update_status(&state.db, &install_sess.id, "CLOSED", true)
        .await
        .unwrap();
    let err_install = state
        .sessions
        .resume_interactive_session(&install_sess.id)
        .await
        .expect_err("INSTALL tidak boleh dilanjutkan");
    assert!(
        err_install.to_string().to_lowercase().contains("instalasi"),
        "pesan error harus jelas: {err_install}"
    );

    // 2. Sesi dengan project dihapus (project_id = NULL) ditolak.
    let s_del = state
        .sessions
        .create_interactive_session(Some("resume-deleted-proj".into()), None)
        .await
        .unwrap();
    let del_pid = s_del.project_id.unwrap();
    state.sessions.close_session(&s_del.id).await.unwrap();
    state.workspace.delete_project_safe(del_pid).await.unwrap();

    let err_del = state
        .sessions
        .resume_interactive_session(&s_del.id)
        .await
        .expect_err("project dihapus harus ditolak");
    assert!(
        err_del.to_string().to_lowercase().contains("project"),
        "pesan error harus menyebut project: {err_del}"
    );

    // 3. Hormati batas max_active_sessions (= 1).
    let s_first = state
        .sessions
        .create_interactive_session(Some("resume-limit-1".into()), None)
        .await
        .unwrap();
    let p1 = s_first.project_id.unwrap();
    state.sessions.close_session(&s_first.id).await.unwrap();

    let s_active = state
        .sessions
        .create_interactive_session(Some("resume-limit-2".into()), None)
        .await
        .unwrap();
    let p2 = s_active.project_id.unwrap();

    let err_limit = state
        .sessions
        .resume_interactive_session(&s_first.id)
        .await
        .expect_err("harus menolak saat batas sesi aktif tercapai");
    assert!(
        err_limit.to_string().to_lowercase().contains("batas"),
        "pesan error harus menyebut batas aktif: {err_limit}"
    );

    state.sessions.close_session(&s_active.id).await.ok();
    for sid in [&install_sess.id, &s_del.id, &s_first.id, &s_active.id] {
        let _ = sqlx::query("DELETE FROM sessions WHERE id = ?")
            .bind(sid)
            .execute(&state.db)
            .await;
    }
    let _ = state.workspace.delete_project_safe(p1).await;
    let _ = state.workspace.delete_project_safe(p2).await;
    let _ = fs::remove_dir_all(state.workspace.root());
}

#[cfg(all(unix, feature = "tmux"))]
#[tokio::test]
async fn tmux_startup_reattach_and_resume_reattaches_live_tmux_session() {
    use renderrail::pty::tmux;

    assert!(
        tmux::is_tmux_available(),
        "tmux harus terpasang untuk menguji fitur tmux di Linux/WSL"
    );

    let mut state = setup_resume_state(5, vec!["-c".into()]).await;
    let mut cfg = (*state.config).clone();
    cfg.agy.use_tmux = true;
    let cfg = Arc::new(cfg);
    let sessions = Arc::new(SessionManager::new(
        state.db.clone(),
        cfg.clone(),
        state.workspace.clone(),
    ));
    state.config = cfg.clone();
    state.sessions = sessions.clone();

    let sess = state
        .sessions
        .create_interactive_session(Some("tmux-reattach-resume".into()), None)
        .await
        .expect("create tmux session");
    let pid = sess.project_id.unwrap();
    let tname = sess.tmux_name.clone().expect("tmux_name harus terisi");
    assert!(tmux::has_session(&tname), "sesi tmux harus hidup");

    // 1. Simulasikan server restart: graceful shutdown detach tanpa mematikan tmux & status tetap OPEN.
    state.sessions.shutdown_graceful().await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        tmux::has_session(&tname),
        "sesi tmux harus tetap hidup setelah shutdown_graceful"
    );
    let after_detach = db::sessions::get_by_id(&state.db, &sess.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_detach.status, "OPEN");

    // 2. Startup recovery pada SessionManager baru harus reattach ke sesi tmux yang sama.
    let mgr_restarted = Arc::new(SessionManager::new(
        state.db.clone(),
        cfg.clone(),
        state.workspace.clone(),
    ));
    let report = mgr_restarted
        .recover_on_startup()
        .await
        .expect("recover_on_startup");
    assert!(
        report.reattached >= 1,
        "recover_on_startup harus me-reattach sesi tmux yang masih hidup"
    );
    assert!(mgr_restarted.get_live(&sess.id).is_some());

    // 3. Simulasikan status DB DISCONNECTED sementara sesi tmux deterministik masih hidup ->
    //    resume_interactive_session harus reattach tanpa gagal / tanpa membuat sesi tmux kedua.
    mgr_restarted.shutdown_graceful().await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    db::sessions::update_status(&state.db, &sess.id, "DISCONNECTED", false)
        .await
        .unwrap();
    assert!(tmux::has_session(&tname));

    let mgr_resume = Arc::new(SessionManager::new(
        state.db.clone(),
        cfg.clone(),
        state.workspace.clone(),
    ));
    let resumed = mgr_resume
        .resume_interactive_session(&sess.id)
        .await
        .expect("resume reattach tmux hidup");
    assert_eq!(resumed.status, "OPEN");
    assert_eq!(resumed.resume_count, 1);
    assert!(tmux::has_session(&tname));

    let live = mgr_resume.get_live(&sess.id).expect("live reattached");
    live.send_input("alive-after-tmux-resume\n".into())
        .await
        .expect("send input");

    let mut saw_echo = false;
    for _ in 0..30 {
        let rows = db::messages::list_after_seq(&state.db, &sess.id, 0, 500)
            .await
            .unwrap();
        let clean = sanitize_ansi(&String::from_utf8_lossy(&decode_out_bytes(&rows)));
        if clean.contains("ECHO:alive-after-tmux-resume") {
            saw_echo = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        saw_echo,
        "proses di dalam sesi tmux hasil resume harus tetap responsif"
    );

    mgr_resume.close_session(&sess.id).await.expect("close tmux");
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!tmux::has_session(&tname), "close_session harus mematikan sesi tmux");

    let _ = sqlx::query("DELETE FROM sessions WHERE id = ?")
        .bind(&sess.id)
        .execute(&state.db)
        .await;
    let _ = state.workspace.delete_project_safe(pid).await;
    let _ = fs::remove_dir_all(state.workspace.root());
}

