#![cfg(feature = "ssr")]

mod common;

use std::{fs, path::PathBuf, sync::Arc, time::Duration};

use renderrail::{
    agy_check::AgyHealthMonitor,
    ansi::sanitize_ansi,
    config::{
        AgyConfig, AgyInstallConfig, AppConfig, AuthSecrets, CleanupConfig, CompletionMode,
        DatabaseConfig, PtyConfig, ServerConfig, WorkerConfig, WorkspaceConfig,
    },
    db::{self, settings::SETTING_AGY_BINARY_OVERRIDE},
    installer::AgyInstaller,
    pty::SessionManager,
    worker::JobWorker,
    workspace::ProjectWorkspace,
};

static INSTALLER_TEST_MUTEX: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn build_installer_config(
    ws_root: PathBuf,
    install_bin_dir: PathBuf,
    linux_cmd: String,
    win_ps_cmd: String,
    timeout_secs: u64,
) -> AppConfig {
    let missing_bin = ws_root
        .join("missing_agy_bin")
        .to_string_lossy()
        .into_owned();
    AppConfig {
        server: ServerConfig::default(),
        database: DatabaseConfig {
            url: common::test_db_url(),
            max_connections: 8,
        },
        workspace: WorkspaceConfig {
            root: ws_root.clone(),
            ..WorkspaceConfig::default()
        },
        agy: AgyConfig {
            binary: missing_bin,
            working_dir: ws_root,
            default_args: vec!["--dangerously-skip-permissions".into()],
            resume_args: vec!["--dangerously-skip-permissions".into(), "-c".into()],
            job_args: vec![
                "--dangerously-skip-permissions".into(),
                "--output-format".into(),
                "stream-json".into(),
            ],
            use_tmux: false,
            close_timeout_secs: 2,
            skip_auth_check: false,
            auth_check_args: vec!["models".into()],
            auth_check_timeout_secs: 5,
            install: AgyInstallConfig {
                linux: linux_cmd,
                windows_powershell: win_ps_cmd,
                windows_cmd: "echo unsupported".into(),
                windows_shell: "powershell".into(),
                timeout_secs,
                extra_search_paths: vec![install_bin_dir],
            },
        },
        worker: WorkerConfig {
            concurrency: 1,
            poll_interval_ms: 80,
            default_max_attempts: 1,
            retry_backoff_secs: 0,
            job_timeout_secs: 30,
            output_dir: std::env::temp_dir().join("rr_installer_unused_out"),
            completion_mode: CompletionMode::ExitCode,
            verify_output_file: false,
            output_file_stable_ms: 80,
            prompt_marker: String::new(),
        },
        pty: PtyConfig {
            initial_cols: 120,
            initial_rows: 30,
            max_active_sessions: 5,
            flush_interval_ms: 40,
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
async fn fake_installer_detects_persists_override_and_unblocks_worker_without_restart() {
    let _guard = INSTALLER_TEST_MUTEX.lock().await;
    let tmp = common::temp_workspace_dir("rr_installer_ok");
    let ws_root = tmp.join("projects");
    let install_bin_dir = tmp.join("fake_bin");
    fs::create_dir_all(&install_bin_dir).unwrap();

    // Skrip installer palsu lokal: membuat executable palsu `agy` di `install_bin_dir`.
    let fake_unix_path = install_bin_dir.join("agy");
    let linux_cmd = format!(
        "echo INSTALLING_FAKE_AGY; cat <<'EOF' > '{p}'\n#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 9.9.9-fake; exit 0; fi\nif [ \"$1\" = \"models\" ]; then echo ok; exit 0; fi\necho '{{\"event\":\"result\",\"result\":{{\"status\":\"SUCCESS\"}}}}'\nexit 0\nEOF\nchmod +x '{p}'; echo INSTALL_DONE",
        p = fake_unix_path.display()
    );

    let fake_win_path = install_bin_dir.join("agy.cmd");
    let win_script = "@echo off\r\nif \"%1\"==\"--version\" (\r\n  echo 9.9.9-fake\r\n  exit /b 0\r\n)\r\nif \"%1\"==\"models\" (\r\n  echo ok\r\n  exit /b 0\r\n)\r\necho {\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\"}}\r\nexit /b 0\r\n";
    let win_script_b64 = {
        use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
        BASE64.encode(win_script.as_bytes())
    };
    let win_ps_cmd = format!(
        "Write-Output 'INSTALLING_FAKE_AGY'; [IO.File]::WriteAllBytes('{}', [Convert]::FromBase64String('{}')); Write-Output 'INSTALL_DONE'",
        fake_win_path.display(),
        win_script_b64
    );

    let cfg = Arc::new(build_installer_config(
        ws_root.clone(),
        install_bin_dir.clone(),
        linux_cmd,
        win_ps_cmd,
        30,
    ));

    let pool = common::connect_test_db().await;
    // Pastikan tidak ada override lama di DB uji.
    let _ = db::settings::delete(&pool, SETTING_AGY_BINARY_OVERRIDE).await;

    let agy_health = Arc::new(AgyHealthMonitor::new(pool.clone(), cfg.clone()));
    let _ = agy_health.check_now().await;
    assert!(
        !agy_health.is_worker_allowed(),
        "worker harus ditahan saat binary agy belum ditemukan"
    );

    let workspace = Arc::new(ProjectWorkspace::new(pool.clone(), &ws_root).unwrap());
    let sessions = Arc::new(SessionManager::new(
        pool.clone(),
        cfg.clone(),
        workspace.clone(),
    ));
    let worker = Arc::new(JobWorker::new(
        pool.clone(),
        cfg.clone(),
        workspace.clone(),
        sessions.clone(),
        agy_health.clone(),
    ));
    worker.start();

    let installer = Arc::new(AgyInstaller::new(
        pool.clone(),
        cfg.clone(),
        sessions.clone(),
        agy_health.clone(),
        worker.clone(),
    ));

    // Status awal: tidak terpasang.
    let before = installer.status().await.unwrap();
    assert!(!before.installed);
    assert!(!before.auth_ready);

    // Masukkan 1 job ke antrean -> harus tertahan PENDING karena agy belum terpasang.
    let (proj, _) = workspace.allocate_new_project(Some("Installer Wait")).await.unwrap();
    let job = db::jobs::create(&pool, "hello fake agy", 1, Some(proj.id), false)
        .await
        .unwrap();
    worker.notify_new_job();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let still_pending = db::jobs::get_by_id(&pool, &job.id).await.unwrap().unwrap();
    assert_eq!(
        still_pending.status, "PENDING",
        "job tidak boleh diambil sebelum agy terpasang"
    );

    // Jalankan instalasi 1-klik dengan installer palsu.
    let install_sess = installer.start_install().await.expect("start_install ok");
    assert_eq!(install_sess.kind, "INSTALL");

    // Tunggu sampai instalasi selesai.
    let mut after = installer.status().await.unwrap();
    for _ in 0..80 {
        after = installer.status().await.unwrap();
        if !after.install_in_progress && after.last_install_result.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    assert!(
        !after.install_in_progress,
        "instalasi harus sudah selesai"
    );
    let outcome = after
        .last_install_result
        .as_ref()
        .expect("last_install_result harus ada");
    assert!(outcome.success, "instalasi palsu harus sukses: {:?}", outcome);
    assert_eq!(outcome.exit_code, Some(0));
    assert_eq!(after.installed, true, "agy harus terdeteksi tanpa restart");
    assert_eq!(after.version.as_deref(), Some("9.9.9-fake"));
    assert!(after.auth_ready, "auth_ready harus aktif setelah install + recheck");

    // Override harus tersimpan di app_settings.
    let stored = db::settings::get(&pool, SETTING_AGY_BINARY_OVERRIDE)
        .await
        .unwrap()
        .expect("agy_binary_override harus tersimpan di app_settings");
    assert!(
        PathBuf::from(&stored).is_file(),
        "path override harus menunjuk ke file binary palsu: {stored}"
    );

    // Output live instalasi harus tersimpan di session_messages.
    let msgs = db::messages::list_after_seq(&pool, &install_sess.id, 0, 200)
        .await
        .unwrap();
    let raw: Vec<u8> = msgs
        .iter()
        .filter_map(|m| m.payload.as_ref())
        .flat_map(|b| b.iter().copied())
        .collect();
    let text = sanitize_ansi(&String::from_utf8_lossy(&raw));
    assert!(
        text.contains("INSTALLING_FAKE_AGY"),
        "output PTY instalasi harus tersimpan: {text:?}"
    );

    // Job yang tadi tertahan PENDING harus otomatis selesai memakai override binary tanpa restart!
    let mut finished = None;
    for _ in 0..60 {
        let cur = db::jobs::get_by_id(&pool, &job.id).await.unwrap().unwrap();
        if cur.status == "COMPLETED" || cur.status == "FAILED" {
            finished = Some(cur);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    worker.shutdown_and_wait().await;

    let done = finished.expect("job yang tertahan harus diproses setelah agy terpasang");
    assert_eq!(done.status, "COMPLETED", "error: {:?}", done.error);

    // Bersihkan data uji.
    let _ = db::settings::delete(&pool, SETTING_AGY_BINARY_OVERRIDE).await;
    let _ = sqlx::query("DELETE FROM jobs WHERE id = ?")
        .bind(&job.id)
        .execute(&pool)
        .await;
    if let Some(ref sid) = done.session_id {
        let _ = sqlx::query("DELETE FROM sessions WHERE id = ?")
            .bind(sid)
            .execute(&pool)
            .await;
    }
    let _ = sqlx::query("DELETE FROM sessions WHERE id = ?")
        .bind(&install_sess.id)
        .execute(&pool)
        .await;
    let _ = workspace.delete_project_safe(proj.id).await;
    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn install_lock_failure_exit_code_and_cancel_work_safely() {
    let _guard = INSTALLER_TEST_MUTEX.lock().await;
    let tmp = common::temp_workspace_dir("rr_installer_fail");
    let ws_root = tmp.join("projects");
    let bin_dir = tmp.join("empty_bin");
    fs::create_dir_all(&bin_dir).unwrap();

    // 1. Uji installer gagal dengan exit code 42.
    let cfg_fail = Arc::new(build_installer_config(
        ws_root.clone(),
        bin_dir.clone(),
        "echo FAILING_NOW; exit 42".into(),
        "Write-Output 'FAILING_NOW'; exit 42".into(),
        15,
    ));

    let pool = common::connect_test_db().await;
    let _ = db::settings::delete(&pool, SETTING_AGY_BINARY_OVERRIDE).await;
    let agy_health = Arc::new(AgyHealthMonitor::new(pool.clone(), cfg_fail.clone()));
    let workspace = Arc::new(ProjectWorkspace::new(pool.clone(), &ws_root).unwrap());
    let sessions = Arc::new(SessionManager::new(
        pool.clone(),
        cfg_fail.clone(),
        workspace.clone(),
    ));
    let worker = Arc::new(JobWorker::new(
        pool.clone(),
        cfg_fail.clone(),
        workspace.clone(),
        sessions.clone(),
        agy_health.clone(),
    ));
    let installer_fail = Arc::new(AgyInstaller::new(
        pool.clone(),
        cfg_fail,
        sessions.clone(),
        agy_health.clone(),
        worker.clone(),
    ));

    let s_fail = installer_fail.start_install().await.unwrap();
    let mut st = installer_fail.status().await.unwrap();
    for _ in 0..60 {
        st = installer_fail.status().await.unwrap();
        if !st.install_in_progress && st.last_install_result.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let out_fail = st.last_install_result.expect("outcome gagal harus ada");
    assert!(!out_fail.success);
    assert_eq!(out_fail.exit_code, Some(42));
    assert!(out_fail.message.contains("42"));

    // 2. Uji lock satu instalasi aktif + tombol batal.
    let cfg_slow = Arc::new(build_installer_config(
        ws_root.clone(),
        bin_dir,
        "echo SLOW_START; sleep 15".into(),
        "Write-Output 'SLOW_START'; Start-Sleep -Seconds 15".into(),
        30,
    ));
    let installer_slow = Arc::new(AgyInstaller::new(
        pool.clone(),
        cfg_slow,
        sessions,
        agy_health,
        worker,
    ));

    let s_slow = installer_slow.start_install().await.unwrap();
    let dup = installer_slow.start_install().await;
    assert!(
        dup.is_err(),
        "lock harus menolak instalasi kedua saat satu instalasi masih berjalan"
    );

    tokio::time::sleep(Duration::from_millis(250)).await;
    installer_slow.cancel_install().await.expect("cancel ok");

    let mut st2 = installer_slow.status().await.unwrap();
    for _ in 0..50 {
        st2 = installer_slow.status().await.unwrap();
        if !st2.install_in_progress && st2.last_install_result.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!st2.install_in_progress);
    let out_cancel = st2.last_install_result.expect("outcome cancel harus ada");
    assert!(!out_cancel.success);
    assert!(out_cancel.message.contains("dibatalkan"));

    for id in [&s_fail.id, &s_slow.id] {
        let _ = sqlx::query("DELETE FROM sessions WHERE id = ?")
            .bind(id)
            .execute(&pool)
            .await;
    }
    let _ = fs::remove_dir_all(&tmp);
}
