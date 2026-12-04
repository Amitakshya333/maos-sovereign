use serde::{Deserialize, Serialize};
use sovereign_agent::ring::RingBotPersona;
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
    pub ring_tools: Vec<String>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ring_tools: Vec<String>,
}

impl From<BotConfig> for BotPublic {
    fn from(cfg: BotConfig) -> Self {
        Self {
            id: cfg.id,
            name: cfg.name,
            description: cfg.description,
            model_role: cfg.model_role,
            tools: cfg.tools,
            ring_tools: cfg.ring_tools,
        }
    }
}

impl From<BotConfig> for RingBotPersona {
    fn from(cfg: BotConfig) -> Self {
        Self {
            id: cfg.id,
            name: cfg.name,
            description: cfg.description,
            system_prompt: cfg.system_prompt,
            ring_tools: cfg.ring_tools,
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
    Ok(read_bot_configs(bots_dir)?
        .into_iter()
        .map(BotPublic::from)
        .collect())
}

/// Load Ring delegation personas (`ring_tools`, system prompts) from `bots_dir`.
pub fn load_ring_bots(bots_dir: &Path) -> Result<Vec<RingBotPersona>> {
    Ok(read_bot_configs(bots_dir)?
        .into_iter()
        .map(RingBotPersona::from)
        .collect())
}

/// Load full `bots/*.toml` personas (including `system_prompt`) from `bots_dir`.
///
/// If `bots_dir` does not exist, logs a warning and returns an empty roster so the daemon
/// can start before `bots/*.toml` files are installed.
pub fn load_agent_personas(bots_dir: &Path) -> Result<Vec<AgentPersona>> {
    Ok(read_bot_configs(bots_dir)?
        .into_iter()
        .map(AgentPersona::from)
        .collect())
}

fn read_bot_configs(bots_dir: &Path) -> Result<Vec<BotConfig>> {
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
        bots.push(cfg);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn bots_toml_ring_tools_parse_and_default_empty() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "maos_bots_ring_tools_{}_{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        std::fs::write(
            dir.join("analyst.toml"),
            r#"
id = "analyst"
name = "Plant Analyst"
description = "Analyzes files"
model_role = "reasoning"
tools = ["kb_search"]
ring_tools = ["read_document", "search_files"]
system_prompt = "Analyze carefully."
"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("legacy.toml"),
            r#"
id = "engineer"
name = "Engineer"
description = "No ring_tools key"
model_role = "code"
tools = ["read_file"]
system_prompt = "Default ring_tools."
"#,
        )
        .unwrap();

        let bots = load_ring_bots(&dir).unwrap();
        assert_eq!(bots.len(), 2);
        assert_eq!(bots[0].id, "analyst");
        assert_eq!(bots[0].ring_tools, vec!["read_document", "search_files"]);
        assert_eq!(bots[1].id, "engineer");
        assert!(bots[1].ring_tools.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
