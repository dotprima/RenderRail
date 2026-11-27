use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};

use crate::error::AppError;

pub fn hash_password(plain: &str) -> Result<String, AppError> {
    if plain.is_empty() {
        return Err(AppError::BadRequest("Password tidak boleh kosong".into()));
    }
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default()
        .hash_password(plain.as_bytes(), &salt)
        .map_err(|e| AppError::Internal(format!("Gagal membuat hash password: {e}")))?;
    Ok(hash.to_string())
}

pub fn verify_password(plain: &str, phc_hash: &str) -> Result<bool, AppError> {
    let parsed = PasswordHash::new(phc_hash)
        .map_err(|e| AppError::Config(format!("Format RENDERRAIL_PASSWORD_HASH tidak valid: {e}")))?;
    Ok(Argon2::default()
        .verify_password(plain.as_bytes(), &parsed)
        .is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_and_verify_roundtrip() {
        let hash = hash_password("secret-pass-123").expect("hash should succeed");
        assert!(verify_password("secret-pass-123", &hash).expect("verify should succeed"));
        assert!(!verify_password("wrong-pass", &hash).expect("verify should succeed"));
    }

    #[test]
    fn empty_password_rejected() {
        assert!(hash_password("").is_err());
    }
}
