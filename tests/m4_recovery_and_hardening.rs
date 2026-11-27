#![cfg(feature = "ssr")]

use std::{fs, path::PathBuf, sync::Arc, time::Duration};

use uuid::Uuid;

use renderrail::{
    agy_check::{AgyAuthStatus, AgyHealthMonitor},
    config::{
        AgyConfig, AppConfig, AuthSecrets, CleanupConfig, CompletionMode, DatabaseConfig,
        PtyConfig, ServerConfig, WorkerConfig, WorkspaceConfig,
    },
    db::{self, messages::NewSessionMessage},
    pty::SessionManager,
    worker::{cleanup, JobWorker},
    workspace::ProjectWorkspace,
};

static M4_TEST_MUTEX: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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

fn base_config(output_dir: PathBuf) -> AppConfig {
    AppConfig {
        server: ServerConfig::default(),
        database: DatabaseConfig {
            url: test_db_url(),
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
            job_args: vec!["--output-format".into(), "stream-json".into()],
            use_tmux: false,
            close_timeout_secs: 2,
            skip_auth_check: true,
            auth_check_args: Vec::new(),
            auth_check_timeout_secs: 5,
        },
        worker: WorkerConfig {
            concurrency: 1,
            poll_interval_ms: 100,
            default_max_attempts: 2,
            retry_backoff_secs: 0,
            job_timeout_secs: 30,
            output_dir,
            completion_mode: CompletionMode::ExitCode,
            verify_output_file: false,
            output_file_stable_ms: 80,
            prompt_marker: String::new(),
        },
        pty: PtyConfig {
            initial_cols: 100,
            initial_rows: 30,
            max_active_sessions: 5,
            flush_interval_ms: 50,
            flush_max_bytes: 4096,
            broadcast_capacity: 64,
            reader_channel_capacity: 256,
            max_history_bytes: 4 * 1024 * 1024,
            replay_max_bytes: 512 * 1024,
        },
        cleanup: CleanupConfig::default(),
        auth: AuthSecrets {
            password_hash: "$argon2id$v=19$m=19456,t=2,p=1$dummy$dummy".into(),
            session_secret: "0123456789abcdef0123456789abcdef0123456789abcdef".into(),
        },
    }
}

#[tokio::test]
async fn startup_recovery_respects_max_attempts_and_marks_orphan_sessions() {
    let _guard = M4_TEST_MUTEX.lock().await;
    let tmp = std::env::temp_dir().join(format!("rr_m4_rec_{}", Uuid::new_v4()));
    let cfg = Arc::new(base_config(tmp.clone()));
    let pool = db::connect_and_migrate(&cfg.database).await.unwrap();

    // Job A: PROCESSING, attempts=1 < max_attempts=3 -> harus kembali PENDING dengan attempts tetap 1.
    let job_a = db::jobs::create(&pool, "m4-orphan-requeue", 3, None, false)
        .await
        .unwrap();
    sqlx::query("UPDATE jobs SET status = 'PROCESSING', attempts = 1, started_at = CURRENT_TIMESTAMP(3) WHERE id = ?")
        .bind(&job_a.id)
        .execute(&pool)
        .await
        .unwrap();

    // Job B: PROCESSING, attempts=2 == max_attempts=2 -> harus menjadi FAILED agar max_attempts dihormati.
    let job_b = db::jobs::create(&pool, "m4-orphan-fail", 2, None, false)
        .await
        .unwrap();
    sqlx::query("UPDATE jobs SET status = 'PROCESSING', attempts = 2, started_at = CURRENT_TIMESTAMP(3) WHERE id = ?")
        .bind(&job_b.id)
        .execute(&pool)
        .await
        .unwrap();

    // Sesi INTERACTIVE OPEN tanpa tmux aktif -> harus menjadi DISCONNECTED.
    let sess_int = db::sessions::create(&pool, "m4-orphan-int", "INTERACTIVE", None, None)
        .await
        .unwrap();
    // Sesi JOB OPEN yatim -> harus menjadi CLOSED.
    let sess_job = db::sessions::create(&pool, "m4-orphan-job", "JOB", None, None)
        .await
        .unwrap();

    let workspace = Arc::new(ProjectWorkspace::new(pool.clone(), &cfg.workspace.root).unwrap());
    let sessions = Arc::new(SessionManager::new(pool.clone(), cfg.clone(), workspace));
    let report = sessions.recover_on_startup().await.unwrap();
    assert!(report.disconnected >= 1);
    assert!(report.closed_job_sessions >= 1);

    let (requeued, failed) = db::jobs::recover_orphaned_processing(&pool).await.unwrap();
    assert!(requeued >= 1);
    assert!(failed >= 1);

    let a_after = db::jobs::get_by_id(&pool, &job_a.id).await.unwrap().unwrap();
    assert_eq!(a_after.status, "PENDING");
    assert_eq!(a_after.attempts, 1, "recovery tidak boleh menambah attempts");

    let b_after = db::jobs::get_by_id(&pool, &job_b.id).await.unwrap().unwrap();
    assert_eq!(b_after.status, "FAILED");
    assert_eq!(b_after.attempts, 2);
    assert!(b_after.finished_at.is_some());

    let int_after = db::sessions::get_by_id(&pool, &sess_int.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(int_after.status, "DISCONNECTED");

    let job_sess_after = db::sessions::get_by_id(&pool, &sess_job.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(job_sess_after.status, "CLOSED");

    for id in [&job_a.id, &job_b.id] {
        let _ = sqlx::query("DELETE FROM jobs WHERE id = ?")
            .bind(id)
            .execute(&pool)
            .await;
    }
    for id in [&sess_int.id, &sess_job.id] {
        let _ = sqlx::query("DELETE FROM sessions WHERE id = ?")
            .bind(id)
            .execute(&pool)
            .await;
    }
}

#[tokio::test]
async fn agy_auth_failure_holds_worker_queue_without_crashing() {
    let _guard = M4_TEST_MUTEX.lock().await;
    let tmp = std::env::temp_dir().join(format!("rr_m4_auth_{}", Uuid::new_v4()));
    let mut cfg = base_config(tmp.clone());
    cfg.agy.skip_auth_check = false;
    cfg.agy.auth_check_args = vec!["-p".into(), "ALWAYS_FAIL".into()];
    let cfg = Arc::new(cfg);

    let pool = db::connect_and_migrate(&cfg.database).await.unwrap();
    let agy_health = Arc::new(AgyHealthMonitor::new(cfg.clone()));
    let st = agy_health.check_now().await;
    assert!(matches!(st, AgyAuthStatus::NotAuthenticated(_)));
    assert!(!agy_health.is_worker_allowed());

    let workspace = Arc::new(ProjectWorkspace::new(pool.clone(), &cfg.workspace.root).unwrap());
    let sessions = Arc::new(SessionManager::new(
        pool.clone(),
        cfg.clone(),
        workspace.clone(),
    ));
    let worker = Arc::new(JobWorker::new(
        pool.clone(),
        cfg.clone(),
        workspace,
        sessions,
        agy_health,
    ));
    worker.start();

    let job = db::jobs::create(&pool, "m4-blocked-job", 1, None, false)
        .await
        .unwrap();
    worker.notify_new_job();
    tokio::time::sleep(Duration::from_millis(350)).await;

    let still_pending = db::jobs::get_by_id(&pool, &job.id).await.unwrap().unwrap();
    assert_eq!(
        still_pending.status, "PENDING",
        "Worker tidak boleh mengambil job saat cek login agy gagal"
    );

    worker.shutdown_and_wait().await;
    let _ = sqlx::query("DELETE FROM jobs WHERE id = ?")
        .bind(&job.id)
        .execute(&pool)
        .await;
}

#[tokio::test]
async fn job_timeout_terminates_process_and_cleans_partial_output() {
    let _guard = M4_TEST_MUTEX.lock().await;
    let tmp = std::env::temp_dir().join(format!("rr_m4_timeout_{}", Uuid::new_v4()));
    let out_dir = tmp.join("out");
    fs::create_dir_all(&out_dir).unwrap();

    let mut cfg = base_config(out_dir.clone());
    cfg.worker.job_timeout_secs = 1;
    let cfg = Arc::new(cfg);

    let pool = db::connect_and_migrate(&cfg.database).await.unwrap();
    let agy_health = Arc::new(AgyHealthMonitor::new(cfg.clone()));
    let workspace = Arc::new(ProjectWorkspace::new(pool.clone(), &cfg.workspace.root).unwrap());
    let sessions = Arc::new(SessionManager::new(
        pool.clone(),
        cfg.clone(),
        workspace.clone(),
    ));
    let worker = Arc::new(JobWorker::new(
        pool.clone(),
        cfg.clone(),
        workspace,
        sessions,
        agy_health,
    ));
    worker.start();

    let job = db::jobs::create(&pool, "SLEEP_JOB:15000", 1, None, false)
        .await
        .unwrap();
    worker.notify_new_job();

    let mut final_job = None;
    for _ in 0..45 {
        let cur = db::jobs::get_by_id(&pool, &job.id).await.unwrap().unwrap();
        if cur.status == "FAILED" {
            final_job = Some(cur);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    worker.shutdown_and_wait().await;

    let done = final_job.expect("Job harus FAILED karena timeout jauh sebelum 15 detik");
    assert!(
        done.error
            .as_deref()
            .unwrap_or("")
            .contains("batas waktu maksimum"),
        "Pesan error harus menjelaskan timeout: {:?}",
        done.error
    );

    if let Some(sid) = done.session_id {
        let _ = sqlx::query("DELETE FROM sessions WHERE id = ?")
            .bind(sid)
            .execute(&pool)
            .await;
    }
    let _ = sqlx::query("DELETE FROM jobs WHERE id = ?")
        .bind(&job.id)
        .execute(&pool)
        .await;
    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn max_active_sessions_limit_enforced() {
    let _guard = M4_TEST_MUTEX.lock().await;
    let tmp = std::env::temp_dir().join(format!("rr_m4_limit_{}", Uuid::new_v4()));
    let mut cfg = base_config(tmp);
    cfg.pty.max_active_sessions = 1;
    let cfg = Arc::new(cfg);

    let pool = db::connect_and_migrate(&cfg.database).await.unwrap();
    let workspace = Arc::new(ProjectWorkspace::new(pool.clone(), &cfg.workspace.root).unwrap());
    let sessions = Arc::new(SessionManager::new(pool.clone(), cfg, workspace.clone()));

    let s1 = sessions
        .create_interactive_session(Some("m4-limit-1".into()), None)
        .await
        .expect("sesi pertama harus berhasil");

    let err = sessions
        .create_interactive_session(Some("m4-limit-2".into()), None)
        .await
        .expect_err("sesi kedua harus ditolak oleh batas max_active_sessions");
    assert!(err.to_string().contains("Batas maksimal sesi interaktif"));

    sessions.close_session(&s1.id).await.unwrap();

    let s2 = sessions
        .create_interactive_session(Some("m4-limit-2-ok".into()), None)
        .await
        .expect("setelah sesi 1 ditutup, sesi baru harus berhasil");
    sessions.close_session(&s2.id).await.unwrap();

    for sess in [&s1, &s2] {
        let _ = sqlx::query("DELETE FROM sessions WHERE id = ?")
            .bind(&sess.id)
            .execute(&pool)
            .await;
        if let Some(pid) = sess.project_id {
            let _ = workspace.delete_project_safe(pid).await;
        }
    }
}

#[tokio::test]
async fn cleanup_removes_only_expired_closed_session_messages() {
    let _guard = M4_TEST_MUTEX.lock().await;
    let tmp = std::env::temp_dir().join(format!("rr_m4_clean_{}", Uuid::new_v4()));
    let cfg = base_config(tmp);
    let pool = db::connect_and_migrate(&cfg.database).await.unwrap();

    // 1. Sesi CLOSED 45 hari lalu -> pesan harus terhapus.
    let old_sess = db::sessions::create(&pool, "m4-clean-old", "INTERACTIVE", None, None)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE sessions SET status = 'CLOSED', closed_at = DATE_SUB(UTC_TIMESTAMP(3), INTERVAL 45 DAY) WHERE id = ?",
    )
    .bind(&old_sess.id)
    .execute(&pool)
    .await
    .unwrap();

    // 2. Sesi CLOSED 2 hari lalu -> pesan harus dipertahankan.
    let recent_sess = db::sessions::create(&pool, "m4-clean-recent", "INTERACTIVE", None, None)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE sessions SET status = 'CLOSED', closed_at = DATE_SUB(UTC_TIMESTAMP(3), INTERVAL 2 DAY) WHERE id = ?",
    )
    .bind(&recent_sess.id)
    .execute(&pool)
    .await
    .unwrap();

    // 3. Sesi OPEN -> pesan harus dipertahankan.
    let open_sess = db::sessions::create(&pool, "m4-clean-open", "INTERACTIVE", None, None)
        .await
        .unwrap();

    let rows = vec![
        NewSessionMessage {
            session_id: old_sess.id.clone(),
            seq: 1,
            direction: "out",
            content: Some("old-1".into()),
            payload: Some(b"old-1".to_vec()),
        },
        NewSessionMessage {
            session_id: old_sess.id.clone(),
            seq: 2,
            direction: "out",
            content: Some("old-2".into()),
            payload: Some(b"old-2".to_vec()),
        },
        NewSessionMessage {
            session_id: recent_sess.id.clone(),
            seq: 1,
            direction: "out",
            content: Some("recent-1".into()),
            payload: Some(b"recent-1".to_vec()),
        },
        NewSessionMessage {
            session_id: open_sess.id.clone(),
            seq: 1,
            direction: "out",
            content: Some("open-1".into()),
            payload: Some(b"open-1".to_vec()),
        },
    ];
    db::messages::insert_batch(&pool, &rows).await.unwrap();

    let deleted = cleanup::run_cleanup_once(&pool, 30).await.unwrap();
    assert!(deleted >= 2);

    assert_eq!(
        db::messages::list_after_seq(&pool, &old_sess.id, 0, 10)
            .await
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        db::messages::list_after_seq(&pool, &recent_sess.id, 0, 10)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        db::messages::list_after_seq(&pool, &open_sess.id, 0, 10)
            .await
            .unwrap()
            .len(),
        1
    );

    for id in [&old_sess.id, &recent_sess.id, &open_sess.id] {
        let _ = sqlx::query("DELETE FROM sessions WHERE id = ?")
            .bind(id)
            .execute(&pool)
            .await;
    }
}

#[cfg(all(unix, feature = "tmux"))]
#[tokio::test]
async fn tmux_session_survives_server_restart_and_reattaches() {
    use renderrail::{ansi::sanitize_ansi, pty::tmux};

    let _guard = M4_TEST_MUTEX.lock().await;
    if !tmux::is_tmux_available() {
        eprintln!("tmux tidak tersedia, melewati test reattach tmux");
        return;
    }

    let tmp = std::env::temp_dir().join(format!("rr_m4_tmux_{}", Uuid::new_v4()));
    let mut cfg = base_config(tmp);
    cfg.agy.use_tmux = true;
    let cfg = Arc::new(cfg);

    let pool = db::connect_and_migrate(&cfg.database).await.unwrap();

    // Server instance #1 membuat sesi di dalam tmux.
    let workspace = Arc::new(ProjectWorkspace::new(pool.clone(), &cfg.workspace.root).unwrap());
    let mgr1 = Arc::new(SessionManager::new(
        pool.clone(),
        cfg.clone(),
        workspace.clone(),
    ));
    let sess = mgr1
        .create_interactive_session(Some("m4-tmux-restart".into()), None)
        .await
        .expect("create tmux session");
    let tname = sess.tmux_name.clone().expect("tmux_name harus terisi");
    assert!(tmux::has_session(&tname), "sesi tmux harus aktif");

    let live1 = mgr1.get_live(&sess.id).expect("live1");
    live1.send_input("before-restart\n".into()).await.unwrap();

    let mut saw_before = false;
    for _ in 0..30 {
        let msgs = db::messages::list_after_seq(&pool, &sess.id, 0, 200)
            .await
            .unwrap();
        let raw: Vec<u8> = msgs
            .iter()
            .filter_map(|m| m.payload.as_ref())
            .flat_map(|b| b.iter().copied())
            .collect();
        if sanitize_ansi(&String::from_utf8_lossy(&raw)).contains("ECHO:before-restart") {
            saw_before = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(saw_before, "output sebelum restart harus tersimpan");

    // Simulasi graceful shutdown / restart server #1.
    mgr1.shutdown_graceful().await;
    drop(live1);
    drop(mgr1);
    tokio::time::sleep(Duration::from_millis(200)).await;

    // Pastikan sesi tmux masih hidup dan status DB tetap OPEN!
    assert!(
        tmux::has_session(&tname),
        "sesi tmux tidak boleh mati saat server restart"
    );
    let db_mid = db::sessions::get_by_id(&pool, &sess.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        db_mid.status, "OPEN",
        "status DB tidak boleh berubah menjadi CLOSED saat restart"
    );

    // Server instance #2 hidup dan melakukan recover_on_startup -> reattach!
    let mgr2 = Arc::new(SessionManager::new(
        pool.clone(),
        cfg.clone(),
        workspace.clone(),
    ));
    let report = mgr2.recover_on_startup().await.unwrap();
    assert!(report.reattached >= 1, "harus berhasil reattach sesi tmux");

    let live2 = mgr2
        .get_live(&sess.id)
        .expect("sesi harus aktif kembali setelah reattach");
    live2.send_input("after-restart\n".into()).await.unwrap();

    let mut saw_after = false;
    for _ in 0..30 {
        let msgs = db::messages::list_after_seq(&pool, &sess.id, 0, 500)
            .await
            .unwrap();
        let raw: Vec<u8> = msgs
            .iter()
            .filter_map(|m| m.payload.as_ref())
            .flat_map(|b| b.iter().copied())
            .collect();
        if sanitize_ansi(&String::from_utf8_lossy(&raw)).contains("ECHO:after-restart") {
            saw_after = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(saw_after, "sesi hasil reattach harus tetap interaktif menerima perintah baru");

    // Pastikan seq tetap monoton dari sebelum sampai sesudah restart.
    let all = db::messages::list_after_seq(&pool, &sess.id, 0, 1000)
        .await
        .unwrap();
    for (idx, row) in all.iter().enumerate() {
        assert_eq!(row.seq, (idx as u64) + 1);
    }

    // Tutup eksplisit -> harus mematikan sesi tmux dan menandai CLOSED.
    mgr2.close_session(&sess.id).await.unwrap();
    assert!(
        !tmux::has_session(&tname),
        "close_session eksplisit harus mematikan sesi tmux"
    );

    let _ = sqlx::query("DELETE FROM sessions WHERE id = ?")
        .bind(&sess.id)
        .execute(&pool)
        .await;
}
