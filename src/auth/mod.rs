pub mod password;
pub mod rate_limit;

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::RwLock,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::http::{header, HeaderMap};
use cookie::{Cookie, CookieJar, Key, SameSite};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{config::AppConfig, error::AppError};

use self::rate_limit::LoginRateLimiter;

pub const SESSION_COOKIE_NAME: &str = "renderrail_session";

#[derive(Debug, Clone, Copy)]
pub struct ClientIp(pub IpAddr);

#[derive(Debug, Serialize, Deserialize)]
struct SessionPayload {
    jti: String,
    exp: i64,
}

pub struct AuthService {
    password_hash: String,
    cookie_key: Key,
    cookie_secure: bool,
    session_ttl: Duration,
    public_origin: String,
    rate_limiter: LoginRateLimiter,
    revoked: RwLock<HashMap<String, i64>>,
}

impl AuthService {
    pub fn from_config(cfg: &AppConfig) -> Result<Self, AppError> {
        // Validasi format hash Argon2 saat startup agar error muncul lebih awal.
        let _ = argon2::PasswordHash::new(&cfg.auth.password_hash).map_err(|e| {
            AppError::Config(format!("Format RENDERRAIL_PASSWORD_HASH tidak valid: {e}"))
        })?;

        let cookie_key = Key::derive_from(cfg.auth.session_secret.as_bytes());
        Ok(Self {
            password_hash: cfg.auth.password_hash.clone(),
            cookie_key,
            cookie_secure: cfg.server.cookie_secure,
            session_ttl: Duration::from_secs(cfg.server.session_ttl_hours * 3600),
            public_origin: normalize_origin(&cfg.server.public_origin),
            rate_limiter: LoginRateLimiter::new(cfg.server.login_rate_limit_per_minute),
            revoked: RwLock::new(HashMap::new()),
        })
    }

    pub async fn login(&self, ip: IpAddr, plain_password: String) -> Result<String, AppError> {
        if let Err(retry_after) = self.rate_limiter.check_and_record(ip) {
            return Err(AppError::RateLimited(retry_after));
        }

        let stored_hash = self.password_hash.clone();
        let valid = tokio::task::spawn_blocking(move || {
            password::verify_password(&plain_password, &stored_hash)
        })
        .await
        .map_err(|e| AppError::Internal(format!("Task verifikasi password gagal: {e}")))??;

        if !valid {
            return Err(AppError::Unauthorized);
        }

        self.rate_limiter.reset(ip);
        self.issue_session_cookie()
    }

    pub fn issue_session_cookie(&self) -> Result<String, AppError> {
        let now = unix_now();
        let exp = now + self.session_ttl.as_secs() as i64;
        let payload = SessionPayload {
            jti: Uuid::new_v4().to_string(),
            exp,
        };
        let encoded = serde_json::to_string(&payload)
            .map_err(|e| AppError::Internal(format!("Gagal serialize session payload: {e}")))?;

        let mut jar = CookieJar::new();
        let mut cookie = Cookie::new(SESSION_COOKIE_NAME, encoded);
        cookie.set_http_only(true);
        cookie.set_secure(self.cookie_secure);
        cookie.set_same_site(SameSite::Strict);
        cookie.set_path("/");
        cookie.set_max_age(cookie::time::Duration::seconds(
            self.session_ttl.as_secs() as i64,
        ));

        jar.private_mut(&self.cookie_key).add(cookie);
        jar.delta()
            .next()
            .map(|c| c.encoded().to_string())
            .ok_or_else(|| AppError::Internal("Gagal membuat session cookie".into()))
    }

    pub fn validate_headers(&self, headers: &HeaderMap) -> bool {
        let Some(payload) = self.extract_session_payload(headers) else {
            return false;
        };
        if payload.exp <= unix_now() {
            return false;
        }
        let revoked = self.revoked.read().expect("revoked lock poisoned");
        !revoked.contains_key(&payload.jti)
    }

    pub fn logout_cookie(&self, headers: &HeaderMap) -> String {
        if let Some(payload) = self.extract_session_payload(headers) {
            let now = unix_now();
            let mut revoked = self.revoked.write().expect("revoked lock poisoned");
            revoked.retain(|_, &mut exp| exp > now);
            revoked.insert(payload.jti, payload.exp);
        }

        let mut cookie = Cookie::new(SESSION_COOKIE_NAME, "");
        cookie.set_http_only(true);
        cookie.set_secure(self.cookie_secure);
        cookie.set_same_site(SameSite::Strict);
        cookie.set_path("/");
        cookie.set_max_age(cookie::time::Duration::ZERO);
        cookie.encoded().to_string()
    }

    pub fn validate_origin(&self, headers: &HeaderMap) -> bool {
        let Some(origin) = headers
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
        else {
            return false;
        };
        normalize_origin(origin) == self.public_origin
    }

    fn extract_session_payload(&self, headers: &HeaderMap) -> Option<SessionPayload> {
        let mut jar = CookieJar::new();
        for header_val in headers.get_all(header::COOKIE) {
            let Ok(raw) = header_val.to_str() else {
                continue;
            };
            for part in raw.split(';') {
                if let Ok(parsed) = Cookie::parse_encoded(part.trim().to_owned()) {
                    jar.add_original(parsed);
                }
            }
        }

        let cookie = jar.private(&self.cookie_key).get(SESSION_COOKIE_NAME)?;
        serde_json::from_str::<SessionPayload>(cookie.value()).ok()
    }
}

pub fn extract_client_ip(headers: &HeaderMap, peer: Option<SocketAddr>) -> IpAddr {
    let peer_ip = peer
        .map(|addr| addr.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));

    if peer_ip.is_loopback() {
        if let Some(ip) = headers
            .get("x-real-ip")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<IpAddr>().ok())
        {
            return ip;
        }
        if let Some(ip) = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(',').next_back())
            .and_then(|s| s.trim().parse::<IpAddr>().ok())
        {
            return ip;
        }
    }

    peer_ip
}

fn normalize_origin(origin: &str) -> String {
    origin.trim().trim_end_matches('/').to_ascii_lowercase()
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        AgyConfig, AuthSecrets, CleanupConfig, DatabaseConfig, PtyConfig, ServerConfig,
        WorkerConfig,
    };

    fn test_service(plain_password: &str) -> AuthService {
        let hash = password::hash_password(plain_password).expect("hash ok");
        let cfg = AppConfig {
            server: ServerConfig {
                public_origin: "https://render.example.com".into(),
                cookie_secure: true,
                login_rate_limit_per_minute: 5,
                ..ServerConfig::default()
            },
            database: DatabaseConfig::default(),
            agy: AgyConfig::default(),
            worker: WorkerConfig::default(),
            pty: PtyConfig::default(),
            cleanup: CleanupConfig::default(),
            auth: AuthSecrets {
                password_hash: hash,
                session_secret: "0123456789abcdef0123456789abcdef0123456789abcdef".into(),
            },
        };
        AuthService::from_config(&cfg).expect("service init ok")
    }

    #[tokio::test]
    async fn cookie_roundtrip_and_logout_revocation() {
        let svc = test_service("my-pass");
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);

        let set_cookie = svc.login(ip, "my-pass".into()).await.expect("login ok");
        assert!(set_cookie.contains("HttpOnly"));
        assert!(set_cookie.contains("SameSite=Strict"));
        assert!(set_cookie.contains("Secure"));

        let cookie_pair = set_cookie.split(';').next().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, cookie_pair.parse().unwrap());

        assert!(svc.validate_headers(&headers));

        let clear = svc.logout_cookie(&headers);
        assert!(clear.contains("Max-Age=0"));
        assert!(!svc.validate_headers(&headers));
    }

    #[test]
    fn origin_validation() {
        let svc = test_service("my-pass");
        let mut ok_headers = HeaderMap::new();
        ok_headers.insert(header::ORIGIN, "https://render.example.com/".parse().unwrap());
        assert!(svc.validate_origin(&ok_headers));

        let mut bad_headers = HeaderMap::new();
        bad_headers.insert(header::ORIGIN, "https://evil.example.com".parse().unwrap());
        assert!(!svc.validate_origin(&bad_headers));
    }
}
