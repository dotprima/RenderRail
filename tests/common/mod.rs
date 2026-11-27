use std::{path::PathBuf, sync::OnceLock};

use sqlx::{mysql::MySqlPoolOptions, MySqlPool};
use tokio::sync::OnceCell;
use uuid::Uuid;

use renderrail::{config::DatabaseConfig, db};

static TEST_DB_URL: OnceLock<String> = OnceLock::new();
static TEST_DB_READY: OnceCell<()> = OnceCell::const_new();

/// Mengembalikan URL database khusus pengujian (`renderrail_test`), dijamin terpisah dari DB dev `renderrail`.
pub fn test_db_url() -> String {
    TEST_DB_URL
        .get_or_init(|| {
            dotenvy::dotenv().ok();
            if let Ok(explicit) = std::env::var("TEST_DATABASE_URL") {
                if !explicit.trim().is_empty() {
                    return explicit;
                }
            }
            let base = std::env::var("DATABASE_URL")
                .unwrap_or_else(|_| "mysql://root:@127.0.0.1:3306/renderrail".to_string());
            derive_test_db_url(&base)
        })
        .clone()
}

fn derive_test_db_url(base: &str) -> String {
    let (without_query, query) = match base.split_once('?') {
        Some((l, r)) => (l, Some(r)),
        None => (base, None),
    };
    let root = match without_query.rfind('/') {
        Some(idx) if idx > "mysql://".len() => &without_query[..idx],
        _ => without_query,
    };
    match query {
        Some(q) => format!("{root}/renderrail_test?{q}"),
        None => format!("{root}/renderrail_test"),
    }
}

fn split_server_and_db(url: &str) -> (String, String) {
    let without_query = url.split('?').next().unwrap_or(url);
    let idx = without_query
        .rfind('/')
        .expect("TEST_DATABASE_URL harus memuat nama database");
    let server_url = format!("{}/", &without_query[..idx]);
    let db_name = without_query[idx + 1..].to_string();
    assert!(
        !db_name.is_empty() && db_name != "renderrail",
        "Database uji tidak boleh memakai DB dev 'renderrail' (got: '{db_name}')"
    );
    assert!(
        db_name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_'),
        "Nama database uji tidak valid: '{db_name}'"
    );
    (server_url, db_name)
}

/// Memastikan database uji `renderrail_test` sudah dibuat dan seluruh migrasi diterapkan.
pub async fn connect_test_db() -> MySqlPool {
    let url = test_db_url();
    TEST_DB_READY
        .get_or_init(|| async {
            let (server_url, db_name) = split_server_and_db(&url);
            let admin_pool = MySqlPoolOptions::new()
                .max_connections(2)
                .connect(&server_url)
                .await
                .expect("koneksi ke server MySQL untuk membuat DB uji");
            let sql = format!(
                "CREATE DATABASE IF NOT EXISTS `{db_name}` CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci"
            );
            sqlx::query(&sql)
                .execute(&admin_pool)
                .await
                .expect("gagal membuat database uji");
            admin_pool.close().await;
        })
        .await;

    let cfg = DatabaseConfig {
        url,
        max_connections: 8,
    };
    db::connect_and_migrate(&cfg)
        .await
        .expect("connect and migrate renderrail_test")
}

#[allow(dead_code)]
pub fn temp_workspace_dir(prefix: &str) -> PathBuf {
    std::env::temp_dir().join(format!("{prefix}_{}", Uuid::new_v4().simple()))
}
