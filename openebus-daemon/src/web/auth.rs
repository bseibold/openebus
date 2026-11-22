//! Access control: who may do what.
//!
//! Each route needs a [`Permission`]. Callers without credentials get the
//! configured anonymous permissions; callers with HTTP Basic credentials get
//! those of their user. Finer rules (e.g. per address or command) can be added
//! as further permissions or as checks on the [`Identity`] without changing
//! how routes declare what they need.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Mutex;

use argon2::{Argon2, PasswordHash, PasswordVerifier};
use axum::http::{HeaderMap, StatusCode, header};
use base64::Engine;
use serde::Serialize;
use utoipa::ToSchema;

use crate::config::{ApiConfig, Permission};

/// Who is calling and what they may do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Identity {
    /// User name; `None` for anonymous access.
    pub user: Option<String>,
    pub permissions: BTreeSet<Permission>,
}

impl Identity {
    pub fn may(&self, permission: Permission) -> bool {
        self.permissions.contains(&permission)
    }
}

/// Why access was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denied {
    /// Credentials missing (and needed) or wrong: 401.
    Unauthenticated,
    /// Logged in, but without the permission: 403.
    Forbidden,
}

impl Denied {
    pub fn status(self) -> StatusCode {
        match self {
            Self::Unauthenticated => StatusCode::UNAUTHORIZED,
            Self::Forbidden => StatusCode::FORBIDDEN,
        }
    }
}

pub const REALM: &str = "Basic realm=\"openebus-daemon\", charset=\"UTF-8\"";

struct User {
    password_hash: String,
    permissions: BTreeSet<Permission>,
}

pub struct Auth {
    anonymous: BTreeSet<Permission>,
    users: HashMap<String, User>,
    /// Credentials (header values) already verified: argon2 is slow on
    /// purpose, and Basic auth sends them with every request.
    verified: Mutex<HashSet<String>>,
}

impl Auth {
    pub fn new(config: &ApiConfig) -> anyhow::Result<Self> {
        let mut users = HashMap::new();
        for u in &config.users {
            PasswordHash::new(&u.password_hash)
                .map_err(|e| anyhow::anyhow!("api user {}: invalid password_hash: {e}", u.name))?;
            let user = User {
                password_hash: u.password_hash.clone(),
                permissions: u.permissions.iter().copied().collect(),
            };
            if users.insert(u.name.clone(), user).is_some() {
                anyhow::bail!("api user {} defined twice", u.name);
            }
        }
        Ok(Self {
            anonymous: config.anonymous.iter().copied().collect(),
            users,
            verified: Mutex::default(),
        })
    }

    /// Identifies the caller from the request headers.
    pub async fn identify(&self, headers: &HeaderMap) -> Result<Identity, Denied> {
        let Some(value) = headers.get(header::AUTHORIZATION) else {
            return Ok(Identity {
                user: None,
                permissions: self.anonymous.clone(),
            });
        };
        let value = value.to_str().map_err(|_| Denied::Unauthenticated)?;
        let encoded = value
            .strip_prefix("Basic ")
            .ok_or(Denied::Unauthenticated)?;
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(encoded.trim())
            .map_err(|_| Denied::Unauthenticated)?;
        let decoded = String::from_utf8(decoded).map_err(|_| Denied::Unauthenticated)?;
        let (name, password) = decoded.split_once(':').ok_or(Denied::Unauthenticated)?;
        let user = self.users.get(name).ok_or(Denied::Unauthenticated)?;
        let known = self
            .verified
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(value);
        if !known {
            let hash = user.password_hash.clone();
            let password = password.to_string();
            let ok = tokio::task::spawn_blocking(move || verify(&password, &hash))
                .await
                .unwrap_or(false);
            if !ok {
                return Err(Denied::Unauthenticated);
            }
            let mut verified = self.verified.lock().unwrap_or_else(|e| e.into_inner());
            if verified.len() > 100 {
                verified.clear();
            }
            verified.insert(value.to_string());
        }
        Ok(Identity {
            user: Some(name.to_string()),
            permissions: user.permissions.clone(),
        })
    }

    /// Identifies the caller and checks `permission`.
    pub async fn require(
        &self,
        headers: &HeaderMap,
        permission: Permission,
    ) -> Result<Identity, Denied> {
        let identity = self.identify(headers).await?;
        if identity.may(permission) {
            Ok(identity)
        } else if identity.user.is_none() {
            Err(Denied::Unauthenticated)
        } else {
            Err(Denied::Forbidden)
        }
    }
}

fn verify(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|h| {
            Argon2::default()
                .verify_password(password.as_bytes(), &h)
                .is_ok()
        })
        .unwrap_or(false)
}

/// Argon2id hash (PHC string) of `password` with a random salt.
pub fn hash_password(password: &str) -> anyhow::Result<String> {
    use argon2::password_hash::{PasswordHasher, SaltString, rand_core::OsRng};
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| anyhow::anyhow!("hashing: {e}"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::config::ApiUser;

    pub fn basic(user: &str, password: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        let token = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
        h.insert(
            header::AUTHORIZATION,
            format!("Basic {token}").parse().unwrap(),
        );
        h
    }

    pub fn test_config() -> ApiConfig {
        ApiConfig {
            users: vec![
                ApiUser {
                    name: "admin".into(),
                    password_hash: hash_password("secret").unwrap(),
                    permissions: vec![Permission::Read, Permission::Send],
                },
                ApiUser {
                    name: "viewer".into(),
                    password_hash: hash_password("view").unwrap(),
                    permissions: vec![Permission::Read],
                },
            ],
            ..ApiConfig::default()
        }
    }

    #[tokio::test]
    async fn permissions() {
        let auth = Auth::new(&test_config()).unwrap();
        let none = HeaderMap::new();
        assert!(auth.require(&none, Permission::Read).await.is_ok());
        assert_eq!(
            auth.require(&none, Permission::Send).await,
            Err(Denied::Unauthenticated)
        );
        let admin = auth
            .require(&basic("admin", "secret"), Permission::Send)
            .await
            .unwrap();
        assert_eq!(admin.user.as_deref(), Some("admin"));
        // cached the second time
        assert!(
            auth.require(&basic("admin", "secret"), Permission::Send)
                .await
                .is_ok()
        );
        assert_eq!(
            auth.require(&basic("admin", "wrong"), Permission::Read)
                .await,
            Err(Denied::Unauthenticated)
        );
        assert_eq!(
            auth.require(&basic("nobody", "secret"), Permission::Read)
                .await,
            Err(Denied::Unauthenticated)
        );
        assert_eq!(
            auth.require(&basic("viewer", "view"), Permission::Send)
                .await,
            Err(Denied::Forbidden)
        );
    }

    #[test]
    fn config_errors() {
        let mut config = test_config();
        config.users[1].password_hash = "plain".into();
        assert!(Auth::new(&config).is_err());
        let mut config = test_config();
        config.users[1].name = "admin".into();
        assert!(Auth::new(&config).is_err());
    }
}
