pub mod password;
pub mod rate_limit;

use std::{
    collections::{HashMap, HashSet},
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
    allowed_origins: HashSet<String>,
    trusted_proxies: Vec<IpAddr>,
    rate_limiter: LoginRateLimiter,
    revoked: RwLock<HashMap<String, i64>>,
}

impl AuthService {
    pub fn from_config(cfg: &AppConfig) -> Result<Self, AppError> {
        let _ = argon2::PasswordHash::new(&cfg.auth.password_hash).map_err(|e| {
            AppError::Config(format!("Format RENDERRAIL_PASSWORD_HASH tidak valid: {e}"))
        })?;

        let allowed_origins: HashSet<String> = cfg
            .server
            .allowed_origins
            .iter()
            .map(|o| normalize_origin(o))
            .filter(|o| !o.is_empty())
            .collect();
        if allowed_origins.is_empty() {
            return Err(AppError::Config(
                "allowed_origins wajib berisi minimal satu origin".into(),
            ));
        }

        let trusted_proxies = cfg.parsed_trusted_proxies()?;
        let cookie_key = Key::derive_from(cfg.auth.session_secret.as_bytes());
        Ok(Self {
            password_hash: cfg.auth.password_hash.clone(),
            cookie_key,
            cookie_secure: cfg.server.cookie_secure,
            session_ttl: Duration::from_secs(cfg.server.session_ttl_hours * 3600),
            allowed_origins,
            trusted_proxies,
            rate_limiter: LoginRateLimiter::new(cfg.server.login_rate_limit_per_minute),
            revoked: RwLock::new(HashMap::new()),
        })
    }

    pub fn trusted_proxies(&self) -> &[IpAddr] {
        &self.trusted_proxies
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

    /// Validasi header Origin hanya terhadap `allowed_origins` dari konfigurasi
    /// (tidak pernah menyimpulkan origin dari header Host).
    pub fn validate_origin(&self, headers: &HeaderMap) -> bool {
        let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
            return false;
        };
        self.allowed_origins.contains(&normalize_origin(origin))
    }

    pub fn require_origin(&self, headers: &HeaderMap) -> Result<(), AppError> {
        if self.validate_origin(headers) {
            Ok(())
        } else {
            let received = headers
                .get(header::ORIGIN)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("<kosong>");
            tracing::warn!(origin = received, "Header Origin tidak ada di allowed_origins");
            Err(AppError::Forbidden(format!(
                "Origin tidak diizinkan ({received})"
            )))
        }
    }

    pub fn require_authenticated(&self, headers: &HeaderMap) -> Result<(), AppError> {
        if self.validate_headers(headers) {
            Ok(())
        } else {
            Err(AppError::Unauthorized)
        }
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

/// Mengambil IP klien dari `X-Forwarded-For` hanya jika peer termasuk `trusted_proxies`.
/// Untuk multi-hop XFF, memilih IP paling kanan yang bukan trusted proxy agar tidak bisa di-spoof.
pub fn extract_client_ip(
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
    trusted_proxies: &[IpAddr],
) -> IpAddr {
    let peer_ip = peer
        .map(|addr| addr.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));

    if !trusted_proxies.contains(&peer_ip) {
        return peer_ip;
    }

    if let Some(raw_xff) = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
    {
        let parsed: Vec<IpAddr> = raw_xff
            .split(',')
            .filter_map(|part| part.trim().parse::<IpAddr>().ok())
            .collect();

        if let Some(&client) = parsed.iter().rev().find(|ip| !trusted_proxies.contains(ip)) {
            return client;
        }
        if let Some(&first) = parsed.first() {
            return first;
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
        WorkerConfig, WorkspaceConfig,
    };

    fn test_service(plain_password: &str) -> AuthService {
        let hash = password::hash_password(plain_password).expect("hash ok");
        let cfg = AppConfig {
            server: ServerConfig {
                allowed_origins: vec![
                    "https://render.example.com".into(),
                    "http://127.0.0.1:3000".into(),
                ],
                trusted_proxies: vec!["127.0.0.1".into()],
                cookie_secure: true,
                login_rate_limit_per_minute: 5,
                ..ServerConfig::default()
            },
            database: DatabaseConfig::default(),
            workspace: WorkspaceConfig::default(),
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
    fn allowed_origins_validation_ignores_host() {
        let svc = test_service("my-pass");

        let mut ok1 = HeaderMap::new();
        ok1.insert(header::ORIGIN, "https://render.example.com/".parse().unwrap());
        assert!(svc.validate_origin(&ok1));

        let mut ok2 = HeaderMap::new();
        ok2.insert(header::ORIGIN, "http://127.0.0.1:3000".parse().unwrap());
        assert!(svc.validate_origin(&ok2));

        let mut missing_origin_with_host = HeaderMap::new();
        missing_origin_with_host.insert(header::HOST, "render.example.com".parse().unwrap());
        assert!(!svc.validate_origin(&missing_origin_with_host));

        let mut evil = HeaderMap::new();
        evil.insert(header::ORIGIN, "https://evil.example.com".parse().unwrap());
        evil.insert(header::HOST, "render.example.com".parse().unwrap());
        assert!(!svc.validate_origin(&evil));
    }

    #[test]
    fn extract_client_ip_respects_trusted_proxies() {
        let trusted = vec![IpAddr::V4(Ipv4Addr::LOCALHOST)];

        // Peer bukan trusted proxy -> abaikan X-Forwarded-For
        let mut spoofed = HeaderMap::new();
        spoofed.insert("x-forwarded-for", "198.51.100.10".parse().unwrap());
        let untrusted_peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 5)), 54321);
        assert_eq!(
            extract_client_ip(&spoofed, Some(untrusted_peer), &trusted),
            IpAddr::V4(Ipv4Addr::new(203, 0, 113, 5))
        );

        // Peer trusted proxy -> pakai X-Forwarded-For
        let proxy_peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 54321);
        assert_eq!(
            extract_client_ip(&spoofed, Some(proxy_peer), &trusted),
            IpAddr::V4(Ipv4Addr::new(198, 51, 100, 10))
        );

        // Multi-hop XFF -> ambil IP paling kanan yang bukan trusted proxy
        let trusted_chain = vec![
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
        ];
        let mut chain = HeaderMap::new();
        chain.insert(
            "x-forwarded-for",
            "1.2.3.4, 198.51.100.20, 10.0.0.1".parse().unwrap(),
        );
        assert_eq!(
            extract_client_ip(&chain, Some(proxy_peer), &trusted_chain),
            IpAddr::V4(Ipv4Addr::new(198, 51, 100, 20))
        );

        // XFF tidak valid -> fallback ke peer IP
        let mut invalid = HeaderMap::new();
        invalid.insert("x-forwarded-for", "not-an-ip".parse().unwrap());
        assert_eq!(
            extract_client_ip(&invalid, Some(proxy_peer), &trusted),
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        );
    }
}
