use sqlx::MySqlPool;

use crate::error::AppError;

pub const SETTING_AGY_BINARY_OVERRIDE: &str = "agy_binary_override";

pub async fn get(pool: &MySqlPool, key: &str) -> Result<Option<String>, AppError> {
    let val: Option<String> = sqlx::query_scalar(
        "SELECT setting_value FROM app_settings WHERE setting_key = ?",
    )
    .bind(key)
    .fetch_optional(pool)
    .await?;
    Ok(val.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))
}

pub async fn set(pool: &MySqlPool, key: &str, value: &str) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO app_settings (setting_key, setting_value)
         VALUES (?, ?)
         ON DUPLICATE KEY UPDATE setting_value = VALUES(setting_value)",
    )
    .bind(key)
    .bind(value)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn delete(pool: &MySqlPool, key: &str) -> Result<(), AppError> {
    sqlx::query("DELETE FROM app_settings WHERE setting_key = ?")
        .bind(key)
        .execute(pool)
        .await?;
    Ok(())
}
