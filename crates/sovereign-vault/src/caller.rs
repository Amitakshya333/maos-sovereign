//! Caller identity and clearance levels (CONTRACTS 4.1).

use serde::{Deserialize, Serialize};

/// Authorization context attached to every KB, vault, series, records and facts query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caller {
    pub user_id: String,
    pub groups: Vec<String>,
    pub clearances: Vec<String>,
}

impl Caller {
    /// Build a caller, trimming whitespace and lowercasing clearances.
    pub fn new(user_id: &str, groups: Vec<String>, clearances: Vec<String>) -> Self {
        Self {
            user_id: user_id.trim().to_owned(),
            groups: groups
                .iter()
                .map(|g| g.trim().to_owned())
                .filter(|g| !g.is_empty())
                .collect(),
            clearances: clearances
                .iter()
                .map(|c| c.trim().to_ascii_lowercase())
                .filter(|c| !c.is_empty())
                .collect(),
        }
    }

    /// Workstation identity: the daemon session token maps here (admin, sees all).
    pub fn workstation_admin() -> Self {
        Self {
            user_id: workstation_user_id(),
            groups: vec!["*".to_owned()],
            clearances: vec![
                "public".to_owned(),
                "internal".to_owned(),
                "confidential".to_owned(),
                "restricted".to_owned(),
            ],
        }
    }

    /// True when the caller bypasses row filtering (workstation mode / admin).
    pub fn is_admin(&self) -> bool {
        self.groups.iter().any(|g| g == "*" || g == "admin")
    }

    /// Highest hierarchy level in `clearances`, or -1 when none (fail closed).
    pub fn max_clearance_level(&self) -> i64 {
        self.clearances
            .iter()
            .filter_map(|c| ClearanceLevel::parse(c))
            .map(|level| level.level())
            .max()
            .unwrap_or(-1)
    }

    /// Private scope owned by this caller (`private:<user_id>`).
    pub fn private_scope(&self) -> String {
        format!("private:{}", self.user_id)
    }
}

/// Workstation user id derived from the OS login (mirrors daemon behavior).
pub fn workstation_user_id() -> String {
    let var = if cfg!(windows) { "USERNAME" } else { "USER" };
    let name = std::env::var(var)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_owned());
    format!("local:{name}")
}

/// Sensitivity hierarchy level: public < internal < confidential < restricted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClearanceLevel(i64);

impl ClearanceLevel {
    /// Public rows: visible to every authenticated caller.
    pub const PUBLIC: Self = Self(0);
    /// Default level for new sources (PLAN P6).
    pub const INTERNAL: Self = Self(1);
    /// Restricted-circulation rows.
    pub const CONFIDENTIAL: Self = Self(2);
    /// Highest level; per-scope builds and red-team canaries live here.
    pub const RESTRICTED: Self = Self(3);

    /// Parse a level name (case-insensitive, trimmed) or return `None`.
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "public" => Some(Self::PUBLIC),
            "internal" => Some(Self::INTERNAL),
            "confidential" => Some(Self::CONFIDENTIAL),
            "restricted" => Some(Self::RESTRICTED),
            _ => None,
        }
    }

    /// Numeric level (`0..=3`).
    pub fn level(self) -> i64 {
        self.0
    }

    /// Canonical level name.
    pub fn name(self) -> &'static str {
        match self.0 {
            0 => "public",
            1 => "internal",
            2 => "confidential",
            _ => "restricted",
        }
    }
}
