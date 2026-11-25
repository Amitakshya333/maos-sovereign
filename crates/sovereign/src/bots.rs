use serde::{Deserialize, Serialize};
use sovereign_agent::AgentPersona;
use sovereign_types::{ModelRole, Result, SovereignError};
use std::collections::HashMap;
use std::path::Path;

const CANONICAL_ORDER: [&str; 5] = ["lead", "analyst", "engineer", "doc-writer", "inspector"];

#[derive(Debug, Clone, Deserialize)]
pub struct BotConfig {
    pub id: String,
    pub name: String,
    pub description: String,
    pub model_role: ModelRole,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub system_prompt: String,
}

/// Public bot metadata returned by `GET /api/bots`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotPublic {
    pub id: String,
    pub name: String,
    pub description: String,
    pub model_role: ModelRole,
    pub tools: Vec<String>,
}

impl From<BotConfig> for BotPublic {
    fn from(cfg: BotConfig) -> Self {
        Self {
            id: cfg.id,
            name: cfg.name,
            description: cfg.description,
            model_role: cfg.model_role,
            tools: cfg.tools,
        }
    }
}

impl From<BotConfig> for AgentPersona {
    fn from(cfg: BotConfig) -> Self {
        Self {
            id: cfg.id,
            name: cfg.name,
            description: cfg.description,
            model_role: cfg.model_role,
            tools: cfg.tools,
            system_prompt: cfg.system_prompt,
        }
    }
}

/// Load `bots/*.toml` public metadata from `bots_dir`.
pub fn load_bots(bots_dir: &Path) -> Result<Vec<BotPublic>> {
    Ok(load_agent_personas(bots_dir)?
        .into_iter()
        .map(|p| BotPublic {
            id: p.id,
            name: p.name,
            description: p.description,
            model_role: p.model_role,
            tools: p.tools,
        })
        .collect())
}

/// Load full `bots/*.toml` personas (including `system_prompt`) from `bots_dir`.
///
/// If `bots_dir` does not exist, logs a warning and returns an empty roster so the daemon
/// can start before `bots/*.toml` files are installed.
pub fn load_agent_personas(bots_dir: &Path) -> Result<Vec<AgentPersona>> {
    if !bots_dir.exists() {
        tracing::warn!(
            bots_dir = %bots_dir.display(),
            "bots directory missing; starting with empty bot roster"
        );
        return Ok(Vec::new());
    }
    if !bots_dir.is_dir() {
        return Err(SovereignError::InvalidInput(format!(
            "bots_dir '{}' is not a directory",
            bots_dir.display()
        )));
    }

    let mut toml_paths = Vec::new();
    let entries = std::fs::read_dir(bots_dir).map_err(|e| {
        SovereignError::Io(format!(
            "failed to read bots directory '{}': {e}",
            bots_dir.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|e| {
            SovereignError::Io(format!(
                "failed reading entry in '{}': {e}",
                bots_dir.display()
            ))
        })?;
        let path = entry.path();
        if path.is_file() && path.extension().is_some_and(|ext| ext == "toml") {
            toml_paths.push(path);
        }
    }
    toml_paths.sort();

    let mut bots = Vec::new();
    let mut seen_ids = HashMap::<String, String>::new();
    for path in toml_paths {
        let raw = std::fs::read_to_string(&path).map_err(|e| {
            SovereignError::Io(format!("failed to read bot file '{}': {e}", path.display()))
        })?;
        let cfg: BotConfig = toml::from_str(&raw).map_err(|e| {
            SovereignError::InvalidInput(format!("invalid bot TOML '{}': {e}", path.display()))
        })?;
        let id = cfg.id.trim();
        let name = cfg.name.trim();
        if id.is_empty() || name.is_empty() {
            return Err(SovereignError::InvalidInput(format!(
                "bot file '{}' must define non-empty id and name",
                path.display()
            )));
        }
        if let Some(prev) = seen_ids.insert(id.to_owned(), path.display().to_string()) {
            return Err(SovereignError::InvalidInput(format!(
                "duplicate bot id '{id}' in '{}' and '{prev}'",
                path.display()
            )));
        }
        bots.push(AgentPersona::from(cfg));
    }

    bots.sort_by(|a, b| {
        let rank = |id: &str| {
            CANONICAL_ORDER
                .iter()
                .position(|&known| known == id)
                .unwrap_or(CANONICAL_ORDER.len())
        };
        rank(&a.id).cmp(&rank(&b.id)).then_with(|| a.id.cmp(&b.id))
    });

    if bots.is_empty() {
        tracing::warn!(
            bots_dir = %bots_dir.display(),
            "no bot TOML files found; starting with empty bot roster"
        );
    }

    Ok(bots)
}
