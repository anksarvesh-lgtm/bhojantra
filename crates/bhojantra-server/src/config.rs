//! Environment configuration and strict dedicated-secret enforcement.
//! Rejects weak (< 32 bytes) or reused/derived secrets in production mode.

use bhojantra_core::brand;
use serde::Serialize;

pub const MIN_SECRET_LEN: usize = 32;

#[derive(Debug, Clone, Serialize)]
pub struct ServerConfig {
    pub bind_addr: String,
    pub app_url: String,
    pub db_configured: bool,
    pub production_mode: bool,
    pub allowed_origins: Vec<String>,
    pub messaging_gateway_url: Option<String>,
    #[serde(skip_serializing)]
    pub session_secret: String,
    #[serde(skip_serializing)]
    pub csrf_secret: String,
    #[serde(skip_serializing)]
    pub backup_enc_key: String,
    #[serde(skip_serializing)]
    pub realtime_ticket_secret: String,
    #[serde(skip_serializing)]
    pub totp_enc_key: String,
}

impl ServerConfig {
    pub fn from_env() -> Result<Self, String> {
        let production_mode = std::env::var("BHOJANTRA_ENV")
            .map(|v| v.eq_ignore_ascii_case("production") || v.eq_ignore_ascii_case("prod"))
            .unwrap_or(false);
        let bind_addr = std::env::var("BHOJANTRA_BIND_ADDR")
            .unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
        let app_url = std::env::var("BHOJANTRA_APP_URL")
            .unwrap_or_else(|_| format!("https://app.{}", brand::DEFAULT_DOMAIN));
        let db_configured = std::env::var("BHOJANTRA_DB_URL")
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
        let allowed_origins: Vec<String> = std::env::var("BHOJANTRA_ALLOWED_ORIGINS")
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_else(|_| {
                vec![
                    app_url.clone(),
                    "http://127.0.0.1:8080".to_owned(),
                    "http://localhost:8080".to_owned(),
                ]
            });
        let messaging_gateway_url = std::env::var("BHOJANTRA_MESSAGING_URL")
            .ok()
            .filter(|v| !v.trim().is_empty());

        let load_secret = |name: &str, dev_fallback: &str| -> String {
            std::env::var(name)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| if production_mode { String::new() } else { dev_fallback.to_owned() })
        };

        let cfg = Self {
            bind_addr,
            app_url,
            db_configured,
            production_mode,
            allowed_origins,
            messaging_gateway_url,
            session_secret: load_secret("BHOJANTRA_SESSION_SECRET", "dev-session-secret-0123456789abcdef-bhojantra"),
            csrf_secret: load_secret("BHOJANTRA_CSRF_SECRET", "dev-csrf-secret-0123456789abcdef-bhojantra"),
            backup_enc_key: load_secret("BHOJANTRA_BACKUP_ENC_KEY", "dev-backup-enc-key-0123456789abcdef-bhojantra"),
            realtime_ticket_secret: load_secret("BHOJANTRA_REALTIME_TICKET_SECRET", "dev-realtime-secret-0123456789abcdef-bhojantra"),
            totp_enc_key: load_secret("BHOJANTRA_TOTP_ENC_KEY", "dev-totp-enc-key-0123456789abcdef-bhojantra"),
        };
        cfg.validate_secrets()?;
        Ok(cfg)
    }

    /// Ensures all 5 dedicated secrets are >= 32 bytes AND pairwise distinct
    /// (prevents derived-key coupling when rotating parent keys).
    pub fn validate_secrets(&self) -> Result<(), String> {
        let pairs = [
            ("BHOJANTRA_SESSION_SECRET", self.session_secret.as_str()),
            ("BHOJANTRA_CSRF_SECRET", self.csrf_secret.as_str()),
            ("BHOJANTRA_BACKUP_ENC_KEY", self.backup_enc_key.as_str()),
            ("BHOJANTRA_REALTIME_TICKET_SECRET", self.realtime_ticket_secret.as_str()),
            ("BHOJANTRA_TOTP_ENC_KEY", self.totp_enc_key.as_str()),
        ];
        for (name, val) in pairs {
            if val.len() < MIN_SECRET_LEN {
                return Err(format!("{name} must be set and at least {MIN_SECRET_LEN} bytes"));
            }
        }
        for i in 0..pairs.len() {
            for j in (i + 1)..pairs.len() {
                if pairs[i].1 == pairs[j].1 {
                    return Err(format!(
                        "{} and {} must be distinct dedicated secrets",
                        pairs[i].0, pairs[j].0
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn is_origin_allowed(&self, origin: Option<&str>) -> bool {
        let Some(orig) = origin.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        self.allowed_origins.iter().any(|allowed| allowed == orig)
    }

    #[cfg(test)]
    pub fn dev_default() -> Self {
        Self {
            bind_addr: "127.0.0.1:8080".into(),
            app_url: format!("https://app.{}", brand::DEFAULT_DOMAIN),
            db_configured: false,
            production_mode: false,
            allowed_origins: vec![
                format!("https://app.{}", brand::DEFAULT_DOMAIN),
                "http://127.0.0.1:8080".into(),
            ],
            messaging_gateway_url: None,
            session_secret: "dev-session-secret-0123456789abcdef-bhojantra".into(),
            csrf_secret: "dev-csrf-secret-0123456789abcdef-bhojantra".into(),
            backup_enc_key: "dev-backup-enc-key-0123456789abcdef-bhojantra".into(),
            realtime_ticket_secret: "dev-realtime-secret-0123456789abcdef-bhojantra".into(),
            totp_enc_key: "dev-totp-enc-key-0123456789abcdef-bhojantra".into(),
        }
    }
}
