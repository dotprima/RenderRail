#![cfg(feature = "ssr")]

use std::{collections::HashSet, fs, path::PathBuf, sync::Arc, time::Duration};

use tokio::task::JoinSet;
use uuid::Uuid;

use renderrail::{
    agy_check::AgyHealthMonitor,
    ansi::sanitize_ansi,
    config::{
        AgyConfig, AppConfig, AuthSecrets, CleanupConfig, CompletionMode, DatabaseConfig,
        PtyConfig, ServerConfig, WorkerConfig, WorkspaceConfig,
    },
    db,
    pty::SessionManager,
    worker::JobWorker,
    workspace::ProjectWorkspace,
};

static V2_M2_MUTEX: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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

fn build_v2_config(ws_root: PathBuf) -> AppConfig {
    let mut agy = AgyConfig::default();
    agy.binary = dummy_cli_path();
    agy.use_tmux = false;
    agy.close_timeout_secs = 2;
    agy.skip_auth_check = true;

    AppConfig {
        server: ServerConfig::default(),
        database: DatabaseConfig {
            url: test_db_url(),
            max_connections: 8,
        },
        workspace: WorkspaceConfig {
            root: ws_root,
            ..WorkspaceConfig::default()
        },
        agy,
        worker: WorkerConfig {
            concurrency: 1,
            poll_interval_ms: 80,
            default_max_attempts: 1,
            retry_backoff_secs: 0,
            job_timeout_secs: 30,
            output_dir: std::env::temp_dir().join("rr_v2_unused_legacy_out"),
            completion_mode: CompletionMode::ExitCode,
            verify_output_file: false,
            output_file_stable_ms: 80,
            prompt_marker: String::new(),
        },
        pty: PtyConfig {
            initial_cols: 120,
            initial_rows: 30,
            max_active_sessions: 10,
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

fn normalize_path_for_cmp(p: &str) -> String {
    let s = p.trim();
    let stripped = s.strip_prefix(r"\\?\").unwrap_or(s);
    #[cfg(windows)]
    {
        stripped.replace('/', "\\").to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        stripped.to_string()
    }
}

#[test]
fn default_config_and_example_include_dangerously_skip_permissions() {
    let default_agy = AgyConfig::default();
    assert!(
        default_agy
            .default_args
            .iter()
            .any(|a| a == "--dangerously-skip-permissions"),
        "AgyConfig::default().default_args wajib memuat --dangerously-skip-permissions"
    );
    assert!(
        default_agy
            .job_args
            .iter()
            .any(|a| a == "--dangerously-skip-permissions"),
        "AgyConfig::default().job_args wajib memuat --dangerously-skip-permissions"
    );
    assert!(default_agy.has_full_permission_flag());

    let raw = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/config.toml.example"))
        .expect("read config.toml.example");
    let parsed: AppConfig = toml::from_str(&raw).expect("parse config.toml.example");
    assert!(parsed.agy.has_full_permission_flag());
    assert!(parsed
        .agy
        .default_args
        .contains(&"--dangerously-skip-permissions".to_string()));
    assert!(parsed
        .agy
        .job_args
        .contains(&"--dangerously-skip-permissions".to_string()));

    // Pastikan config bisa menonaktifkan flag tanpa hardcode di kode spawn.
    let custom: AppConfig = toml::from_str(
        r#"
        [agy]
        default_args = []
        job_args = ["--output-format", "stream-json"]
        "#,
    )
    .expect("parse custom config");
    assert!(!custom.agy.has_full_permission_flag());
}

#[tokio::test]
async fn interactive_session_allocates_project_sets_cwd_and_passes_default_args() {
    let _guard = V2_M2_MUTEX.lock().await;
    let ws_root = std::env::temp_dir().join(format!("rr_v2m2_int_{}", Uuid::new_v4().simple()));
    let cfg = Arc::new(build_v2_config(ws_root.clone()));
    let pool = db::connect_and_migrate(&cfg.database).await.unwrap();
    let workspace = Arc::new(ProjectWorkspace::new(pool.clone(), &ws_root).unwrap());
    let sessions = Arc::new(SessionManager::new(
        pool.clone(),
        cfg.clone(),
        workspace.clone(),
    ));

    // Nama kosong -> default menjadi `project-N`.
    let sess = sessions
        .create_interactive_session(None, None)
        .await
        .expect("create interactive session");
    let pid = sess.project_id.expect("sesi baru wajib punya project_id");
    let dir_name = sess
        .project_dir_name
        .clone()
        .expect("project_dir_name harus terisi");
    assert_eq!(dir_name, format!("project-{pid}"));
    assert_eq!(sess.name, dir_name);

    let (_, project_dir) = workspace.resolve_project_by_id(pid).await.unwrap();
    assert!(project_dir.is_dir());

    let live = sessions.get_live(&sess.id).expect("live session");
    live.send_input("PRINT_CWD\nPRINT_ARGS\n".into())
        .await
        .unwrap();

    let expected_cwd = normalize_path_for_cmp(&project_dir.to_string_lossy());
    let mut saw_cwd = false;
    let mut saw_flag = false;

    for _ in 0..40 {
        let msgs = db::messages::list_after_seq(&pool, &sess.id, 0, 200)
            .await
            .unwrap();
        let raw: Vec<u8> = msgs
            .iter()
            .filter_map(|m| m.payload.as_ref())
            .flat_map(|b| b.iter().copied())
            .collect();
        let clean = sanitize_ansi(&String::from_utf8_lossy(&raw));
        for line in clean.lines() {
            if let Some(rest) = line.trim().strip_prefix("CWD:") {
                if normalize_path_for_cmp(rest) == expected_cwd {
                    saw_cwd = true;
                }
            }
            if let Some(rest) = line.trim().strip_prefix("ARGS:") {
                if rest.contains("--dangerously-skip-permissions") {
                    saw_flag = true;
                }
            }
        }
        if saw_cwd && saw_flag {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    sessions.close_session(&sess.id).await.unwrap();
    assert!(
        saw_cwd,
        "cwd proses PTY harus sama dengan folder project ({})",
        project_dir.display()
    );
    assert!(
        saw_flag,
        "flag --dangerously-skip-permissions dari config harus diteruskan ke proses"
    );

    let _ = sqlx::query("DELETE FROM sessions WHERE id = ?")
        .bind(&sess.id)
        .execute(&pool)
        .await;
    let _ = workspace.delete_project_safe(pid).await;
    let _ = fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn headless_job_runs_in_project_cwd_and_enforces_strict_result_detector() {
    let _guard = V2_M2_MUTEX.lock().await;
    let ws_root = std::env::temp_dir().join(format!("rr_v2m2_job_{}", Uuid::new_v4().simple()));
    let cfg = Arc::new(build_v2_config(ws_root.clone()));
    let pool = db::connect_and_migrate(&cfg.database).await.unwrap();
    let workspace = Arc::new(ProjectWorkspace::new(pool.clone(), &ws_root).unwrap());
    let agy_health = Arc::new(AgyHealthMonitor::new(cfg.clone()));
    let sessions = Arc::new(SessionManager::new(
        pool.clone(),
        cfg.clone(),
        workspace.clone(),
    ));
    let worker = Arc::new(JobWorker::new(
        pool.clone(),
        cfg.clone(),
        workspace.clone(),
        sessions,
        agy_health,
    ));
    worker.start();

    // 1. Job sukses: cek cwd proses = folder project & default job_args terpasang.
    let (proj_ok, proj_ok_dir) = workspace
        .allocate_new_project(Some("Video Render Test"))
        .await
        .unwrap();
    let job_ok = db::jobs::create(&pool, "PRINT_ENV_JOB", 1, Some(proj_ok.id), false)
        .await
        .unwrap();

    // 2. Job yang exit 0 tetapi baris result berstatus ERROR -> WAJIB FAILED.
    let (proj_err0, _) = workspace.allocate_new_project(None).await.unwrap();
    let job_err0 = db::jobs::create(&pool, "RESULT_ERROR_EXIT_0", 1, Some(proj_err0.id), false)
        .await
        .unwrap();

    // 3. Job yang baris result berstatus SUCCESS tetapi exit code 1 -> WAJIB FAILED.
    let (proj_ok1, _) = workspace.allocate_new_project(None).await.unwrap();
    let job_ok1 = db::jobs::create(&pool, "RESULT_OK_EXIT_1", 1, Some(proj_ok1.id), false)
        .await
        .unwrap();

    worker.notify_new_job();

    for _ in 0..80 {
        let a = db::jobs::get_by_id(&pool, &job_ok.id).await.unwrap().unwrap();
        let b = db::jobs::get_by_id(&pool, &job_err0.id).await.unwrap().unwrap();
        let c = db::jobs::get_by_id(&pool, &job_ok1.id).await.unwrap().unwrap();
        if a.status != "PENDING"
            && a.status != "PROCESSING"
            && b.status != "PENDING"
            && b.status != "PROCESSING"
            && c.status != "PENDING"
            && c.status != "PROCESSING"
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    worker.shutdown_and_wait().await;

    let j_ok = db::jobs::get_by_id(&pool, &job_ok.id).await.unwrap().unwrap();
    assert_eq!(j_ok.status, "COMPLETED", "error: {:?}", j_ok.error);
    assert_eq!(j_ok.project_id, Some(proj_ok.id));
    let report_file = proj_ok_dir.join("env_report.txt");
    assert!(
        report_file.is_file(),
        "file hasil job harus ditulis di folder project {}",
        proj_ok_dir.display()
    );
    let report_text = fs::read_to_string(&report_file).unwrap();
    let reported_cwd = report_text
        .lines()
        .find_map(|l| l.strip_prefix("CWD="))
        .expect("CWD line");
    assert_eq!(
        normalize_path_for_cmp(reported_cwd),
        normalize_path_for_cmp(&proj_ok_dir.to_string_lossy()),
        "cwd proses job headless harus sama dengan folder project"
    );
    assert!(
        report_text.contains("--dangerously-skip-permissions"),
        "job_args harus menyertakan --dangerously-skip-permissions: {report_text}"
    );
    let job_sess = db::sessions::get_by_id(&pool, j_ok.session_id.as_deref().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(job_sess.project_id, Some(proj_ok.id));

    let j_err0 = db::jobs::get_by_id(&pool, &job_err0.id).await.unwrap().unwrap();
    assert_eq!(
        j_err0.status, "FAILED",
        "result ERROR dengan exit code 0 wajib gagal"
    );
    assert!(j_err0
        .error
        .as_deref()
        .unwrap_or("")
        .contains("simulated stream result failure"));

    let j_ok1 = db::jobs::get_by_id(&pool, &job_ok1.id).await.unwrap().unwrap();
    assert_eq!(
        j_ok1.status, "FAILED",
        "exit code non-zero wajib gagal walau result SUCCESS"
    );

    for job in [&j_ok, &j_err0, &j_ok1] {
        let _ = sqlx::query("DELETE FROM jobs WHERE id = ?")
            .bind(&job.id)
            .execute(&pool)
            .await;
        if let Some(ref sid) = job.session_id {
            let _ = sqlx::query("DELETE FROM sessions WHERE id = ?")
                .bind(sid)
                .execute(&pool)
                .await;
        }
    }
    for pid in [proj_ok.id, proj_err0.id, proj_ok1.id] {
        let _ = workspace.delete_project_safe(pid).await;
    }
    let _ = fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn parallel_project_allocation_skips_collision_and_reconciles_without_deleting() {
    let _guard = V2_M2_MUTEX.lock().await;
    let ws_root = std::env::temp_dir().join(format!("rr_v2m2_par_{}", Uuid::new_v4().simple()));
    let cfg = build_v2_config(ws_root.clone());
    let pool = db::connect_and_migrate(&cfg.database).await.unwrap();
    let workspace = Arc::new(ProjectWorkspace::new(pool.clone(), &ws_root).unwrap());

    // Alokasikan 1 project untuk mengetahui nomor saat ini, lalu buat bentrokan di nomor berikutnya.
    let (seed, _) = workspace.allocate_new_project(None).await.unwrap();
    let colliding_name = format!("project-{}", seed.id + 1);
    let colliding_path = ws_root.join(&colliding_name);
    fs::create_dir(&colliding_path).unwrap();
    fs::write(colliding_path.join("keep.txt"), b"do-not-touch").unwrap();

    // Jalankan 8 alokasi paralel bersamaan.
    let mut set = JoinSet::new();
    for i in 0..8 {
        let ws = workspace.clone();
        set.spawn(async move { ws.allocate_new_project(Some(&format!("Parallel {i}"))).await });
    }

    let mut allocated_ids = HashSet::new();
    let mut allocated_dirs = HashSet::new();
    while let Some(res) = set.join_next().await {
        let (proj, path) = res.unwrap().expect("parallel allocation must succeed");
        assert_ne!(
            proj.dir_name, colliding_name,
            "allocator wajib melewati folder bentrok"
        );
        assert!(path.is_dir());
        assert!(allocated_ids.insert(proj.id), "project id harus unik");
        assert!(
            allocated_dirs.insert(proj.dir_name),
            "dir_name harus unik"
        );
    }
    assert_eq!(allocated_ids.len(), 8);
    assert!(
        colliding_path.join("keep.txt").is_file(),
        "folder bentrok lama tidak boleh ditimpa"
    );

    // Uji rekonsiliasi startup:
    // 1. Folder orphan tanpa baris DB (`colliding_name` di atas + `project-999999`).
    let orphan_extra = ws_root.join("project-999999");
    fs::create_dir(&orphan_extra).unwrap();
    // 2. Baris DB tanpa folder fisik (hapus folder `seed` di disk).
    fs::remove_dir_all(ws_root.join(&seed.dir_name)).unwrap();

    let rec = workspace.reconcile_on_startup().await.unwrap();
    assert!(
        rec.db_missing_dirs.contains(&seed.dir_name),
        "rekonsiliasi wajib melaporkan baris DB tanpa folder fisik: {:?}",
        rec.db_missing_dirs
    );
    assert!(
        rec.orphan_dirs.contains(&"project-999999".to_string()),
        "rekonsiliasi wajib melaporkan folder project-N tanpa baris DB: {:?}",
        rec.orphan_dirs
    );
    // Pastikan rekonsiliasi tidak menghapus otomatis baik baris DB maupun folder orphan.
    assert!(db::projects::get_by_id(&pool, seed.id).await.unwrap().is_some());
    assert!(orphan_extra.is_dir());

    let _ = workspace.delete_project_safe(seed.id).await;
    for id in allocated_ids {
        let _ = workspace.delete_project_safe(id).await;
    }
    let _ = fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn project_rename_safe_delete_and_case_sensitive_drive_collation() {
    let _guard = V2_M2_MUTEX.lock().await;
    let ws_root = std::env::temp_dir().join(format!("rr_v2m2_del_{}", Uuid::new_v4().simple()));
    let cfg = build_v2_config(ws_root.clone());
    let pool = db::connect_and_migrate(&cfg.database).await.unwrap();
    let workspace = Arc::new(ProjectWorkspace::new(pool.clone(), &ws_root).unwrap());

    let (proj, proj_dir) = workspace.allocate_new_project(Some("Awal")).await.unwrap();
    let original_dir = proj.dir_name.clone();

    // Rename hanya mengubah nama tampilan, dir_name tetap.
    db::projects::rename(&pool, proj.id, "Nama Baru").await.unwrap();
    let renamed = db::projects::get_by_id(&pool, proj.id).await.unwrap().unwrap();
    assert_eq!(renamed.name, "Nama Baru");
    assert_eq!(renamed.dir_name, original_dir);

    // Uji collation utf8mb4_bin pada drive_items.rel_path (case-sensitive).
    sqlx::query("INSERT INTO drive_items (project_id, rel_path, is_dir) VALUES (?, ?, 0)")
        .bind(proj.id)
        .bind("Clip.mp4")
        .execute(&pool)
        .await
        .expect("insert Clip.mp4");
    sqlx::query("INSERT INTO drive_items (project_id, rel_path, is_dir) VALUES (?, ?, 0)")
        .bind(proj.id)
        .bind("clip.mp4")
        .execute(&pool)
        .await
        .expect("insert clip.mp4 harus berhasil karena utf8mb4_bin case-sensitive");

    // Sesi OPEN harus memblokir penghapusan project.
    let sess = db::sessions::create(&pool, "active-sess", "INTERACTIVE", None, Some(proj.id))
        .await
        .unwrap();
    assert!(
        workspace.delete_project_safe(proj.id).await.is_err(),
        "project dengan sesi OPEN tidak boleh bisa dihapus"
    );

    // Setelah sesi ditutup, project boleh dihapus -> folder + drive_items terhapus, session.project_id = NULL.
    db::sessions::update_status(&pool, &sess.id, "CLOSED", true)
        .await
        .unwrap();
    workspace.delete_project_safe(proj.id).await.unwrap();

    assert!(!proj_dir.exists(), "folder fisik project harus terhapus");
    let pin_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM drive_items WHERE project_id = ?")
            .bind(proj.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(pin_count, 0, "pin Drive terkait harus ikut terhapus");

    let sess_after = db::sessions::get_by_id(&pool, &sess.id).await.unwrap().unwrap();
    assert!(
        sess_after.project_id.is_none(),
        "sesi lama harus memiliki project_id = NULL setelah project dihapus"
    );

    let _ = sqlx::query("DELETE FROM sessions WHERE id = ?")
        .bind(&sess.id)
        .execute(&pool)
        .await;
    let _ = fs::remove_dir_all(&ws_root);
}
