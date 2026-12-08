//! User registry (`ring_users`, CONTRACTS 2.1) with token-hash lookup.

use crate::caller::Caller;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use sovereign_types::{Result, SovereignError};
use std::path::{Path, PathBuf};

/// Exact CONTRACTS 2.1 `ring_users` schema (additive; safe on any ring.sqlite).
pub const RING_USERS_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS ring_users (
  user_id          TEXT PRIMARY KEY,
  display_name     TEXT NOT NULL,
  token_hash       TEXT NOT NULL UNIQUE,
  groups_json      TEXT NOT NULL DEFAULT '[]',
  clearances_json  TEXT NOT NULL DEFAULT '["internal"]',
  enabled          INTEGER NOT NULL DEFAULT 1,
  created_at       TEXT NOT NULL
);
"#;

/// Stateless registry handle; opens `ring.sqlite` per operation so it never
/// contends with the daemon's long-lived Ring connection.
#[derive(Debug, Clone)]
pub struct UserStore {
    path: PathBuf,
}

/// Validated new-user request (token is plaintext here, hashed on write, never stored).
#[derive(Debug, Clone)]
pub struct NewUser {
    pub user_id: String,
    pub display_name: String,
    pub groups: Vec<String>,
    pub clearances: Vec<String>,
    pub token: String,
}

impl NewUser {
    /// Validate ids, names and tokens; normalize groups and clearances.
    pub fn new(
        user_id: &str,
        display_name: &str,
        groups: Vec<String>,
        clearances: Vec<String>,
        token: &str,
    ) -> Result<Self> {
        let user_id = user_id.trim().to_owned();
        if user_id.is_empty() || user_id.len() > 128 {
            return Err(SovereignError::InvalidInput(
                "user_id must be 1..=128 chars".into(),
            ));
        }
        if !user_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-' | '.'))
        {
            return Err(SovereignError::InvalidInput(
                "user_id may only contain letters, digits and :_-.".into(),
            ));
        }
        let display_name = display_name.trim().to_owned();
        if display_name.is_empty() {
            return Err(SovereignError::InvalidInput(
                "display_name must not be empty".into(),
            ));
        }
        if token.trim().is_empty() {
            return Err(SovereignError::InvalidInput("token must not be empty".into()));
        }
        let normalized = Caller::new(&user_id, groups, clearances);
        Ok(Self {
            user_id: normalized.user_id,
            display_name,
            groups: normalized.groups,
            clearances: normalized.clearances,
            token: token.trim().to_owned(),
        })
    }
}

/// Stored user row (never carries the plaintext token).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRecord {
    pub user_id: String,
    pub display_name: String,
    pub groups: Vec<String>,
    pub clearances: Vec<String>,
    pub enabled: bool,
    pub created_at: String,
}

impl UserRecord {
    /// Authorization context for this user.
    pub fn to_caller(&self) -> Caller {
        Caller {
            user_id: self.user_id.clone(),
            groups: self.groups.clone(),
            clearances: self.clearances.clone(),
        }
    }
}

impl UserStore {
    /// Open (creating parent dirs) and ensure the `ring_users` table exists.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_owned();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    SovereignError::Io(format!(
                        "failed to create user db dir '{}': {e}",
                        parent.display()
                    ))
                })?;
            }
        }
        let store = Self { path };
        store.ensure_schema()?;
        Ok(store)
    }

    /// Canonical ring database path under a data dir.
    pub fn ring_db_path(data_dir: &Path) -> PathBuf {
        data_dir.join("ring").join("ring.sqlite")
    }

    /// `hex(SHA-256(token))` lookup key (CONTRACTS 2.1 `token_hash`).
    pub fn token_hash_hex(token: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(token.trim().as_bytes());
        hex::encode(hasher.finalize())
    }

    fn connect(&self) -> Result<Connection> {
        let conn = Connection::open(&self.path)
            .map_err(|e| SovereignError::Internal(format!("sqlite error: {e}")))?;
        conn.busy_timeout(std::time::Duration::from_millis(5000))
            .map_err(|e| SovereignError::Internal(format!("sqlite error: {e}")))?;
        conn.execute_batch(RING_USERS_SCHEMA)
            .map_err(|e| SovereignError::Internal(format!("sqlite error: {e}")))?;
        Ok(conn)
    }

    fn ensure_schema(&self) -> Result<()> {
        self.connect().map(|_| ())
    }

    /// Insert a user; duplicate ids or token hashes fail loudly.
    pub fn add_user(&self, spec: &NewUser) -> Result<UserRecord> {
        let conn = self.connect()?;
        let created_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let groups_json = serde_json::to_string(&spec.groups)
            .map_err(|e| SovereignError::Internal(format!("failed to encode groups: {e}")))?;
        let clearances_json = serde_json::to_string(&spec.clearances)
            .map_err(|e| SovereignError::Internal(format!("failed to encode clearances: {e}")))?;
        conn.execute(
            "INSERT INTO ring_users (user_id, display_name, token_hash, groups_json, clearances_json, enabled, created_at) VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6)",
            params![
                spec.user_id,
                spec.display_name,
                Self::token_hash_hex(&spec.token),
                groups_json,
                clearances_json,
                created_at,
            ],
        )
        .map_err(|e| {
            if e.to_string().contains("UNIQUE constraint failed") {
                SovereignError::InvalidInput(format!(
                    "user '{}' already exists or token is already registered",
                    spec.user_id
                ))
            } else {
                SovereignError::Internal(format!("sqlite error: {e}"))
            }
        })?;
        Ok(UserRecord {
            user_id: spec.user_id.clone(),
            display_name: spec.display_name.clone(),
            groups: spec.groups.clone(),
            clearances: spec.clearances.clone(),
            enabled: true,
            created_at,
        })
    }

    /// Look up a user by plaintext bearer token.
    pub fn find_by_token(&self, token: &str) -> Result<Option<UserRecord>> {
        let conn = self.connect()?;
        conn.query_row(
            "SELECT user_id, display_name, token_hash, groups_json, clearances_json, enabled, created_at FROM ring_users WHERE token_hash = ?1",
            params![Self::token_hash_hex(token)],
            |row| {
                let groups_json: String = row.get(3)?;
                let clearances_json: String = row.get(4)?;
                let enabled_int: i64 = row.get(5)?;
                Ok(UserRecord {
                    user_id: row.get(0)?,
                    display_name: row.get(1)?,
                    groups: serde_json::from_str(&groups_json).unwrap_or_default(),
                    clearances: serde_json::from_str(&clearances_json).unwrap_or_default(),
                    enabled: enabled_int != 0,
                    created_at: row.get(6)?,
                })
            },
        )
        .optional()
        .map_err(|e| SovereignError::Internal(format!("sqlite error: {e}")))
    }

    /// Look up a user by id.
    pub fn find_by_id(&self, user_id: &str) -> Result<Option<UserRecord>> {
        let conn = self.connect()?;
        conn.query_row(
            "SELECT user_id, display_name, token_hash, groups_json, clearances_json, enabled, created_at FROM ring_users WHERE user_id = ?1",
            params![user_id.trim()],
            |row| {
                let groups_json: String = row.get(3)?;
                let clearances_json: String = row.get(4)?;
                let enabled_int: i64 = row.get(5)?;
                Ok(UserRecord {
                    user_id: row.get(0)?,
                    display_name: row.get(1)?,
                    groups: serde_json::from_str(&groups_json).unwrap_or_default(),
                    clearances: serde_json::from_str(&clearances_json).unwrap_or_default(),
                    enabled: enabled_int != 0,
                    created_at: row.get(6)?,
                })
            },
        )
        .optional()
        .map_err(|e| SovereignError::Internal(format!("sqlite error: {e}")))
    }
}
