//! Company Vault & Discovery API client (`vault_api.rs`).

use super::{encode_path_segment, encode_query_component, ApiResult, DaemonClient};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultSourceRow {
    pub source_id: String,
    pub kind: String,
    pub location: String,
    pub scope: String,
    #[serde(default)]
    pub labels: Vec<String>,
    pub clearance: String,
    pub retention_days: i64,
    pub enabled: bool,
    #[serde(default)]
    pub last_polled_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateVaultSourceRequest {
    pub kind: String,
    pub location: String,
    pub scope: String,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clearance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retention_days: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteVaultSourceResponse {
    pub deleted: bool,
    pub source_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiscoveryStatusResponse {
    pub has_domain: bool,
    pub confirmed: bool,
    #[serde(default)]
    pub sources_profiled: usize,
    #[serde(default)]
    pub domain: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiscoveryDraftResponse {
    pub draft: Value,
    #[serde(default)]
    pub validation_warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiscoveryConfirmResponse {
    pub confirmed: bool,
    pub confirmed_at: String,
    #[serde(default)]
    pub coworkers_provisioned: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultDigestRunResponse {
    #[serde(default)]
    pub digests_written: usize,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultTreeScope {
    pub scope: String,
    #[serde(default)]
    pub nodes: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultNoteResponse {
    pub path: String,
    pub scope: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub anomaly_count: Option<u64>,
    #[serde(default)]
    pub frontmatter: Value,
    #[serde(default)]
    pub content_md: String,
    #[serde(default)]
    pub links: Vec<String>,
    #[serde(default)]
    pub resolved_links: Vec<Value>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultBacklinkRow {
    pub source_path: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub snippet: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultTagRow {
    pub tag: String,
    pub count: usize,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultGraphResponse {
    #[serde(default)]
    pub nodes: Vec<Value>,
    #[serde(default)]
    pub edges: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultCalendarResponse {
    pub month: String,
    #[serde(default)]
    pub days: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultSearchHit {
    #[serde(default)]
    pub doc_id: Option<String>,
    #[serde(default)]
    pub title: String,
    pub path: String,
    pub scope: String,
    #[serde(default)]
    pub snippet: String,
    #[serde(default)]
    pub score: f64,
}

#[derive(Debug, Deserialize)]
struct SourcesEnvelope {
    #[serde(default)]
    sources: Vec<VaultSourceRow>,
}

#[derive(Debug, Deserialize)]
struct SourceEnvelope {
    source: VaultSourceRow,
}

#[derive(Debug, Deserialize)]
struct ProfilesEnvelope {
    #[serde(default)]
    profiles: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct TreeEnvelope {
    #[serde(default)]
    scopes: Vec<VaultTreeScope>,
}

#[derive(Debug, Deserialize)]
struct BacklinksEnvelope {
    #[serde(default)]
    backlinks: Vec<VaultBacklinkRow>,
}

#[derive(Debug, Deserialize)]
struct TagsEnvelope {
    #[serde(default)]
    tags: Vec<VaultTagRow>,
}

#[derive(Debug, Deserialize)]
struct SearchEnvelope {
    #[serde(default)]
    hits: Vec<VaultSearchHit>,
}

impl DaemonClient {
    pub async fn list_vault_sources(&self) -> ApiResult<Vec<VaultSourceRow>> {
        let env: SourcesEnvelope = self.get_json("/api/vault/sources", true).await?;
        Ok(env.sources)
    }

    pub async fn create_vault_source(
        &self,
        req: &CreateVaultSourceRequest,
    ) -> ApiResult<VaultSourceRow> {
        let env: SourceEnvelope = self.post_json("/api/vault/sources", req).await?;
        Ok(env.source)
    }

    pub async fn delete_vault_source(&self, id: &str) -> ApiResult<DeleteVaultSourceResponse> {
        let path = format!("/api/vault/sources/{}", encode_path_segment(id));
        self.delete_json(&path).await
    }

    pub async fn discovery_status(&self) -> ApiResult<DiscoveryStatusResponse> {
        self.get_json("/api/discovery/status", true).await
    }

    pub async fn run_discovery_profile(&self, source_id: Option<&str>) -> ApiResult<Vec<Value>> {
        let body = match source_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => json!({ "source_id": id }),
            None => json!({}),
        };
        let env: ProfilesEnvelope = self.post_json("/api/discovery/profile", &body).await?;
        Ok(env.profiles)
    }

    pub async fn run_discovery_draft(
        &self,
        source_ids: Option<&[String]>,
    ) -> ApiResult<DiscoveryDraftResponse> {
        let body = match source_ids {
            Some(ids) => json!({ "source_ids": ids }),
            None => json!({}),
        };
        self.post_json("/api/discovery/draft", &body).await
    }

    pub async fn confirm_discovery(&self, domain: &Value) -> ApiResult<DiscoveryConfirmResponse> {
        self.post_json("/api/discovery/confirm", &json!({ "domain": domain }))
            .await
    }

    pub async fn discovery_baselines(
        &self,
        scope: Option<&str>,
        entity: Option<&str>,
        metric: Option<&str>,
    ) -> ApiResult<Value> {
        let mut parts = Vec::new();
        if let Some(s) = scope.map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("scope={}", encode_query_component(s)));
        }
        if let Some(e) = entity.map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("entity={}", encode_query_component(e)));
        }
        if let Some(m) = metric.map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("metric={}", encode_query_component(m)));
        }
        let path = if parts.is_empty() {
            "/api/discovery/baselines".to_owned()
        } else {
            format!("/api/discovery/baselines?{}", parts.join("&"))
        };
        self.get_json(&path, true).await
    }

    pub async fn run_vault_digest(
        &self,
        date: &str,
        scope: Option<&str>,
    ) -> ApiResult<VaultDigestRunResponse> {
        let mut body = json!({ "date": date.trim() });
        if let Some(sc) = scope.map(str::trim).filter(|s| !s.is_empty()) {
            body["scope"] = json!(sc);
        }
        self.post_json("/api/vault/digest/run", &body).await
    }

    pub async fn get_vault_tree(&self, scope: Option<&str>) -> ApiResult<Vec<VaultTreeScope>> {
        let path = scope_path("/api/vault/tree", scope);
        let env: TreeEnvelope = self.get_json(&path, true).await?;
        Ok(env.scopes)
    }

    pub async fn get_vault_note(&self, note_path: &str) -> ApiResult<VaultNoteResponse> {
        let path = format!("/api/vault/note?path={}", encode_query_component(note_path));
        self.get_json(&path, true).await
    }

    pub async fn get_vault_backlinks(
        &self,
        note_path: &str,
    ) -> ApiResult<Vec<VaultBacklinkRow>> {
        let path = format!(
            "/api/vault/backlinks?path={}",
            encode_query_component(note_path)
        );
        let env: BacklinksEnvelope = self.get_json(&path, true).await?;
        Ok(env.backlinks)
    }

    pub async fn get_vault_tags(&self, scope: Option<&str>) -> ApiResult<Vec<VaultTagRow>> {
        let path = scope_path("/api/vault/tags", scope);
        let env: TagsEnvelope = self.get_json(&path, true).await?;
        Ok(env.tags)
    }

    pub async fn get_vault_graph(&self, scope: Option<&str>) -> ApiResult<VaultGraphResponse> {
        let path = scope_path("/api/vault/graph", scope);
        self.get_json(&path, true).await
    }

    pub async fn get_vault_calendar(
        &self,
        month: &str,
        scope: Option<&str>,
    ) -> ApiResult<VaultCalendarResponse> {
        let mut path = format!("/api/vault/calendar?month={}", encode_query_component(month));
        if let Some(sc) = scope.map(str::trim).filter(|s| !s.is_empty()) {
            path.push_str("&scope=");
            path.push_str(&encode_query_component(sc));
        }
        self.get_json(&path, true).await
    }

    pub async fn search_vault(
        &self,
        query: &str,
        scope: Option<&str>,
        limit: usize,
    ) -> ApiResult<Vec<VaultSearchHit>> {
        let mut path = format!(
            "/api/vault/search?q={}&limit={}",
            encode_query_component(query),
            limit.clamp(1, 100)
        );
        if let Some(sc) = scope.map(str::trim).filter(|s| !s.is_empty()) {
            path.push_str("&scope=");
            path.push_str(&encode_query_component(sc));
        }
        let env: SearchEnvelope = self.get_json(&path, true).await?;
        Ok(env.hits)
    }
}

fn scope_path(base: &str, scope: Option<&str>) -> String {
    match scope.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sc) => format!("{base}?scope={}", encode_query_component(sc)),
        None => base.to_owned(),
    }
}
