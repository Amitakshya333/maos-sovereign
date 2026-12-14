//! CW-09 onboarding + discovery HTTP surface (CONTRACTS 5.1 `/api/vault/*`
//! sources, 5.2 `/api/discovery/*`). Caller-filtered reads; source setup and
//! domain confirm are admin-only. Nothing goes live unconfirmed: drafts never
//! touch `domain.toml`; only confirm writes it.

use crate::server::{api_error, AppState};
use crate::services::DaemonAuditSink;
use axum::body::Body;
use axum::extract::{Extension, Path as AxumPath, Query, State};
use axum::http::{Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sovereign_kb::vault::{
    build_brief, detect_anomalies, draft_prompt, list_daily_notes_as, list_links_as,
    list_note_index_as, list_note_tags_as, load_domain, local_today_ymd, note_backlinks_as,
    parse_draft_response, profile_source, run_digest, save_domain, search_notes_as,
    validate_digest_scope, validate_domain, AuditSink, BaselineQuery, Caller, DomainModel,
    NewSource, SourceRow, VaultDb,
};
use sovereign_llm::{CompletionOptions, JobPriority};
use sovereign_types::{ChatMessage, ChatRole, ModelRole, SovereignError};
use std::collections::BTreeMap;
use std::path::{Component, Path};
use std::sync::Arc;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/vault/sources", get(list_sources).post(create_source))
        .route("/vault/sources/{id}", axum::routing::delete(delete_source))
        .route("/discovery/status", get(discovery_status))
        .route(
            "/discovery/profile",
            post(discovery_profile).layer(middleware::from_fn(require_vault_admin)),
        )
        .route(
            "/discovery/draft",
            post(discovery_draft).layer(middleware::from_fn(require_vault_admin)),
        )
        .route(
            "/discovery/confirm",
            post(discovery_confirm).layer(middleware::from_fn(require_vault_admin)),
        )
        .route("/discovery/baselines", get(discovery_baselines))
        .route("/vault/digest/run", post(digest_run))
        .route("/vault/tree", get(vault_tree))
        .route("/vault/note", get(vault_note))
        .route("/vault/backlinks", get(vault_backlinks))
        .route("/vault/tags", get(vault_tags))
        .route("/vault/graph", get(vault_graph))
        .route("/vault/calendar", get(vault_calendar))
        .route("/vault/search", get(vault_search))
        .route("/inbox/brief", get(inbox_brief).put(inbox_brief_put))
}

/// Admin gate for vault/discovery mutations (CONTRACTS 5 exact message).
async fn require_vault_admin(req: Request<Body>, next: Next) -> Response {
    let allowed = req
        .extensions()
        .get::<Caller>()
        .is_some_and(Caller::is_admin);
    if !allowed {
        return api_error(StatusCode::FORBIDDEN, "forbidden: admin required");
    }
    next.run(req).await
}

fn vault_handle(state: &AppState) -> Option<Arc<VaultDb>> {
    state.vault.clone()
}

fn blocking_failed(task: &str, err: tokio::task::JoinError) -> Response {
    api_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("{task} failed: {err}"),
    )
}

fn clearance_name(level: i64) -> &'static str {
    match level {
        0 => "public",
        1 => "internal",
        2 => "confidential",
        _ => "restricted",
    }
}

#[derive(Debug, Serialize)]
struct VaultSourceShape {
    source_id: String,
    kind: String,
    location: String,
    scope: String,
    labels: Vec<String>,
    clearance: &'static str,
    retention_days: i64,
    enabled: bool,
    last_polled_at: Option<String>,
}

impl From<SourceRow> for VaultSourceShape {
    fn from(row: SourceRow) -> Self {
        Self {
            source_id: row.source_id,
            kind: row.kind,
            location: row.location,
            scope: row.scope,
            labels: row.labels,
            clearance: clearance_name(row.clearance_level),
            retention_days: row.retention_days,
            enabled: row.enabled,
            last_polled_at: row.last_polled_at,
        }
    }
}

// --- sources ---------------------------------------------------------------

async fn list_sources(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let Some(vault) = vault_handle(&state) else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable: vault disabled",
        );
    };
    let res = tokio::task::spawn_blocking(move || vault.list_sources(&caller)).await;
    match res {
        Ok(Ok(rows)) => {
            let sources: Vec<VaultSourceShape> =
                rows.into_iter().map(VaultSourceShape::from).collect();
            Json(serde_json::json!({ "sources": sources })).into_response()
        }
        Ok(Err(err)) => api_error(StatusCode::BAD_REQUEST, err.to_string()),
        Err(err) => blocking_failed("list sources task", err),
    }
}

#[derive(Debug, Deserialize)]
struct CreateSourceBody {
    kind: String,
    location: String,
    scope: String,
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    clearance: Option<String>,
    #[serde(default)]
    retention_days: Option<i64>,
}

async fn create_source(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<CreateSourceBody>,
) -> Response {
    if !caller.is_admin() {
        return api_error(StatusCode::FORBIDDEN, "forbidden: admin required");
    }
    let Some(vault) = vault_handle(&state) else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable: vault disabled",
        );
    };
    // The wizard sends `folder` for a plain watched directory.
    let kind = match body.kind.trim() {
        "folder" | "watched_folder" => "watched_folder".to_owned(),
        "drop_folder" => "drop_folder".to_owned(),
        other => {
            return api_error(
                StatusCode::BAD_REQUEST,
                format!("invalid_input: unsupported source kind '{other}'"),
            )
        }
    };
    let location = body.location.trim().to_owned();
    if location.is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalid_input: location must not be empty",
        );
    }
    let path = std::path::Path::new(&location);
    if !path.is_dir() {
        return api_error(
            StatusCode::BAD_REQUEST,
            format!("invalid_input: location is not an existing directory: {location}"),
        );
    }
    let canonical = match std::fs::canonicalize(path) {
        Ok(path) => path.to_string_lossy().into_owned(),
        Err(err) => {
            return api_error(
                StatusCode::BAD_REQUEST,
                format!("invalid_input: cannot canonicalize location: {err}"),
            )
        }
    };
    if body.scope.trim().is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalid_input: scope must not be empty",
        );
    }
    let retention_days = body.retention_days.unwrap_or(90);
    if retention_days < 0 {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalid_input: retention_days must not be negative",
        );
    }
    let mut id_bytes = [0u8; 6];
    rand::rng().fill_bytes(&mut id_bytes);
    let source_id = format!("src_{}", hex::encode(id_bytes));
    let spec = NewSource {
        source_id,
        kind,
        location: canonical,
        scope: body.scope.trim().to_owned(),
        labels: body.labels,
        clearance: body.clearance.unwrap_or_else(|| "internal".to_owned()),
        retention_days,
    };
    let res = tokio::task::spawn_blocking(move || {
        vault.insert_source(&caller, &spec)?;
        vault.get_source(&caller, &spec.source_id)?.ok_or_else(|| {
            sovereign_types::SovereignError::Internal("source vanished after insert".into())
        })
    })
    .await;
    match res {
        Ok(Ok(row)) => (
            StatusCode::CREATED,
            Json(serde_json::json!({ "source": VaultSourceShape::from(row) })),
        )
            .into_response(),
        Ok(Err(err)) => api_error(StatusCode::BAD_REQUEST, err.to_string()),
        Err(err) => blocking_failed("create source task", err),
    }
}

async fn delete_source(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !caller.is_admin() {
        return api_error(StatusCode::FORBIDDEN, "forbidden: admin required");
    }
    let Some(vault) = vault_handle(&state) else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable: vault disabled",
        );
    };
    let deleted_id = id.clone();
    let res = tokio::task::spawn_blocking(move || vault.delete_source(&caller, &id)).await;
    match res {
        Ok(Ok(true)) => {
            Json(serde_json::json!({ "deleted": true, "source_id": deleted_id })).into_response()
        }
        Ok(Ok(false)) => api_error(
            StatusCode::NOT_FOUND,
            format!("not_found: unknown source '{deleted_id}'"),
        ),
        Ok(Err(err)) => api_error(StatusCode::BAD_REQUEST, err.to_string()),
        Err(err) => blocking_failed("delete source task", err),
    }
}

// --- discovery -------------------------------------------------------------

async fn discovery_status(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let Some(vault) = vault_handle(&state) else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable: vault disabled",
        );
    };
    let domain_file = state.config.vault.domain_file.clone();
    let is_admin = caller.is_admin();
    let res = tokio::task::spawn_blocking(move || {
        let domain = match load_domain(&domain_file) {
            Ok(domain) => domain,
            Err(err) => {
                tracing::warn!("domain file unreadable, treating as absent: {err}");
                None
            }
        };
        let sources_profiled = vault.count_profiles(&caller)?;
        Ok::<_, sovereign_types::SovereignError>((domain, sources_profiled))
    })
    .await;
    match res {
        Ok(Ok((domain, sources_profiled))) => {
            let has_domain = state.config.vault.domain_file.is_file();
            let confirmed = domain.as_ref().is_some_and(|d| d.confirmed);
            let visible_domain = if is_admin { domain } else { None };
            Json(serde_json::json!({
                "has_domain": has_domain,
                "confirmed": confirmed,
                "sources_profiled": sources_profiled,
                "domain": visible_domain,
            }))
            .into_response()
        }
        Ok(Err(err)) => api_error(StatusCode::BAD_REQUEST, err.to_string()),
        Err(err) => blocking_failed("discovery status task", err),
    }
}

#[derive(Debug, Deserialize)]
struct ProfileBody {
    #[serde(default)]
    source_id: Option<String>,
}

#[derive(Debug, Serialize)]
struct SlimProfile {
    source_id: String,
    kind: String,
    row_count: usize,
    entity_columns: Vec<String>,
    metric_columns: Vec<String>,
    timestamp_column: Option<String>,
    sample_headings: Vec<String>,
}

async fn discovery_profile(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<ProfileBody>,
) -> Response {
    let Some(vault) = vault_handle(&state) else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable: vault disabled",
        );
    };
    let res = tokio::task::spawn_blocking(move || {
        let ids: Vec<(String, String)> = match body
            .source_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(id) => match vault.get_source(&caller, id)? {
                Some(row) => vec![(row.source_id, row.kind)],
                None => {
                    return Err(ProfileError::NotFound(id.to_owned()));
                }
            },
            None => vault
                .list_sources(&caller)?
                .into_iter()
                .map(|row| (row.source_id, row.kind))
                .collect(),
        };
        let mut profiles = Vec::new();
        for (source_id, kind) in ids {
            let profile = profile_source(&vault, &caller, &source_id, caller.is_admin())
                .map_err(ProfileError::Vault)?;
            profiles.push(SlimProfile {
                source_id: profile.source_id,
                kind,
                row_count: profile.row_count,
                entity_columns: profile
                    .entity_columns
                    .iter()
                    .map(|c| c.column.clone())
                    .collect(),
                metric_columns: profile
                    .numeric_columns
                    .iter()
                    .map(|c| c.column.clone())
                    .collect(),
                timestamp_column: profile.timestamp_column.map(|t| t.name),
                sample_headings: profile
                    .documents
                    .iter()
                    .flat_map(|d| d.headings.clone())
                    .take(8)
                    .collect(),
            });
        }
        Ok::<_, ProfileError>(profiles)
    })
    .await;
    match res {
        Ok(Ok(profiles)) => Json(serde_json::json!({ "profiles": profiles })).into_response(),
        Ok(Err(ProfileError::NotFound(id))) => api_error(
            StatusCode::NOT_FOUND,
            format!("not_found: unknown source '{id}'"),
        ),
        Ok(Err(ProfileError::Vault(err))) => api_error(StatusCode::BAD_REQUEST, err.to_string()),
        Err(err) => blocking_failed("discovery profile task", err),
    }
}

enum ProfileError {
    NotFound(String),
    Vault(sovereign_types::SovereignError),
}

impl From<sovereign_types::SovereignError> for ProfileError {
    fn from(err: sovereign_types::SovereignError) -> Self {
        ProfileError::Vault(err)
    }
}

#[derive(Debug, Deserialize)]
struct DraftBody {
    #[serde(default)]
    source_ids: Option<Vec<String>>,
}

async fn discovery_draft(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<DraftBody>,
) -> Response {
    let Some(vault) = vault_handle(&state) else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable: vault disabled",
        );
    };
    let Ok(_draft_guard) = state.discovery_draft_lock.try_lock() else {
        return api_error(
            StatusCode::CONFLICT,
            "conflict: discovery draft generation already in progress",
        );
    };
    let gpu = match state.gpu.clone() {
        Some(gpu) => gpu,
        None => {
            return api_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable: gpu coordinator not configured",
            )
        }
    };
    let wanted = body.source_ids.unwrap_or_default();
    let caller_for_parse = caller.clone();
    let res = tokio::task::spawn_blocking(move || {
        let ids: Vec<String> = if wanted.is_empty() {
            vault
                .list_sources(&caller)?
                .into_iter()
                .map(|row| row.source_id)
                .collect()
        } else {
            for id in &wanted {
                if vault.get_source(&caller, id)?.is_none() {
                    return Err(DraftResolveError::NotFound(id.clone()));
                }
            }
            wanted
        };
        if ids.is_empty() {
            return Err(DraftResolveError::Empty);
        }
        let mut profiles = Vec::new();
        for id in ids {
            profiles.push(
                profile_source(&vault, &caller, &id, false).map_err(DraftResolveError::Vault)?,
            );
        }
        Ok::<_, DraftResolveError>(draft_prompt(&profiles))
    })
    .await;
    let prompt = match res {
        Ok(Ok(prompt)) => prompt,
        Ok(Err(DraftResolveError::NotFound(id))) => {
            return api_error(
                StatusCode::NOT_FOUND,
                format!("not_found: unknown source '{id}'"),
            )
        }
        Ok(Err(DraftResolveError::Empty)) => {
            return api_error(
                StatusCode::BAD_REQUEST,
                "invalid_input: no visible sources to draft from",
            )
        }
        Ok(Err(DraftResolveError::Vault(err))) => {
            return api_error(StatusCode::BAD_REQUEST, err.to_string())
        }
        Err(err) => return blocking_failed("discovery draft profile task", err),
    };
    // Exactly one model call per draft; repair runs in code, never retries.
    let completion = gpu
        .complete(
            ModelRole::Reasoning,
            JobPriority::Interactive,
            vec![ChatMessage {
                role: ChatRole::User,
                content: prompt,
                tool_call_id: None,
                tool_calls: Vec::new(),
                images: Vec::new(),
            }],
            CompletionOptions {
                max_tokens: Some(2000),
                temperature: Some(0.0),
                tools: Vec::new(),
                json_schema: None,
                timeout_ms: Some(600_000),
                enable_thinking: Some(false),
                caller: Some("discovery".to_owned()),
            },
        )
        .await;
    let text = match completion {
        Ok(response) => response.content,
        Err(err) => {
            return api_error(
                StatusCode::BAD_GATEWAY,
                format!("draft_failed: model completion failed: {err}"),
            )
        }
    };
    // Re-profile for validation (fresh, deterministic, side-effect free).
    let Some(vault2) = vault_handle(&state) else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable: vault disabled",
        );
    };
    let res = tokio::task::spawn_blocking(move || {
        let caller = caller_for_parse;
        let rows = vault2.list_sources(&caller)?;
        let mut profiles = Vec::new();
        for row in rows {
            profiles.push(profile_source(&vault2, &caller, &row.source_id, false)?);
        }
        parse_draft_response(&text, &profiles)
    })
    .await;
    match res {
        Ok(Ok((draft, warnings))) => {
            Json(serde_json::json!({ "draft": draft, "validation_warnings": warnings }))
                .into_response()
        }
        Ok(Err(err)) => api_error(StatusCode::BAD_GATEWAY, format!("draft_rejected: {err}")),
        Err(err) => blocking_failed("discovery draft parse task", err),
    }
}

enum DraftResolveError {
    NotFound(String),
    Empty,
    Vault(sovereign_types::SovereignError),
}

impl From<sovereign_types::SovereignError> for DraftResolveError {
    fn from(err: sovereign_types::SovereignError) -> Self {
        DraftResolveError::Vault(err)
    }
}

#[derive(Debug, Deserialize)]
struct ConfirmBody {
    domain: DomainModel,
}

async fn discovery_confirm(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<ConfirmBody>,
) -> Response {
    let Some(vault) = vault_handle(&state) else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable: vault disabled",
        );
    };
    let domain_file = state.config.vault.domain_file.clone();
    let mut domain = body.domain;
    let res = tokio::task::spawn_blocking(move || {
        let mut wanted: Vec<String> = domain
            .entities
            .iter()
            .flat_map(|e| e.sources.clone())
            .collect();
        wanted.sort();
        wanted.dedup();
        let mut profiles = Vec::new();
        for id in wanted {
            if vault.get_source(&caller, &id)?.is_none() {
                return Err(ConfirmError::UnknownSource(id));
            }
            profiles.push(profile_source(&vault, &caller, &id, false)?);
        }
        let errors = validate_domain(&domain, &profiles);
        if !errors.is_empty() {
            return Err(ConfirmError::Invalid(errors.join("; ")));
        }
        domain.confirmed = true;
        domain.confirmed_at = sovereign_kb::vault::utc_now_stamp();
        save_domain(&domain_file, &domain)?;
        Ok::<_, ConfirmError>(domain)
    })
    .await;
    let domain = match res {
        Ok(Ok(domain)) => domain,
        Ok(Err(ConfirmError::UnknownSource(id))) => {
            return api_error(
                StatusCode::BAD_REQUEST,
                format!("invalid_input: unknown source '{id}'"),
            )
        }
        Ok(Err(ConfirmError::Invalid(msg))) => {
            return api_error(StatusCode::BAD_REQUEST, format!("invalid_input: {msg}"))
        }
        Ok(Err(ConfirmError::Vault(err))) => {
            return api_error(StatusCode::BAD_REQUEST, err.to_string())
        }
        Err(err) => return blocking_failed("discovery confirm task", err),
    };
    if let Err(err) = state.audit.append(serde_json::json!({
        "kind": "discovery_confirmed",
        "entities": domain.entities.iter().map(|e| &e.name).collect::<Vec<_>>(),
        "coworkers": domain.suggested_coworkers.iter().map(|c| &c.id).collect::<Vec<_>>(),
    })) {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("confirm audit failed: {err}"),
        );
    }
    Json(serde_json::json!({
        "confirmed": true,
        "confirmed_at": domain.confirmed_at,
        "coworkers_provisioned": domain.suggested_coworkers.iter().map(|c| &c.id).collect::<Vec<_>>(),
    }))
    .into_response()
}

enum ConfirmError {
    UnknownSource(String),
    Invalid(String),
    Vault(sovereign_types::SovereignError),
}

impl From<sovereign_types::SovereignError> for ConfirmError {
    fn from(err: sovereign_types::SovereignError) -> Self {
        ConfirmError::Vault(err)
    }
}

#[derive(Debug, Deserialize)]
struct BaselinesQuery {
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    entity: Option<String>,
    #[serde(default)]
    since: Option<String>,
}

async fn discovery_baselines(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<BaselinesQuery>,
) -> Response {
    let Some(vault) = vault_handle(&state) else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable: vault disabled",
        );
    };
    let clean = |value: Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let baseline_query = BaselineQuery {
        scope: clean(query.scope),
        entity: clean(query.entity),
        since: clean(query.since),
    };
    let res =
        tokio::task::spawn_blocking(move || detect_anomalies(&vault, &caller, &baseline_query))
            .await;
    match res {
        Ok(Ok(anomalies)) => Json(serde_json::json!({ "anomalies": anomalies })).into_response(),
        Ok(Err(err)) => api_error(StatusCode::BAD_REQUEST, err.to_string()),
        Err(err) => blocking_failed("discovery baselines task", err),
    }
}

// --- CW-10 nightly digest + vault viewer + brief (CONTRACTS 5.3-5.5) ---

/// Map vault errors to HTTP: caller errors 400, denials 403, rest 500.
fn vault_err(err: SovereignError) -> Response {
    match err {
        SovereignError::InvalidInput(msg) => api_error(StatusCode::BAD_REQUEST, msg),
        SovereignError::PolicyDenied(msg) => api_error(StatusCode::FORBIDDEN, msg),
        other => api_error(StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
    }
}

fn clean_opt(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

#[derive(Debug, Deserialize)]
struct DigestRunBody {
    #[serde(default)]
    scope: Option<String>,
    date: String,
}

/// Trigger the nightly digest now (admin only): one scope, or every known
/// scope when `scope` is omitted. Clears the brief cache on success.
async fn digest_run(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<DigestRunBody>,
) -> Response {
    if !caller.is_admin() {
        return api_error(StatusCode::FORBIDDEN, "forbidden: admin required");
    }
    let Some(vault) = vault_handle(&state) else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable: vault disabled",
        );
    };
    let notes_dir = state.config.vault.notes_dir.clone();
    let sink = DaemonAuditSink(state.audit.clone());
    let cache = state.brief_cache.clone();
    let res = tokio::task::spawn_blocking(move || {
        if let Some(scope) = clean_opt(&body.scope) {
            validate_digest_scope(&scope)?;
            let known = vault.list_source_scopes_as(&caller)?;
            if !known.iter().any(|s| s == &scope) {
                return Err(SovereignError::InvalidInput(format!(
                    "unknown scope '{scope}'"
                )));
            }
            let audit: &dyn AuditSink = &sink;
            run_digest(
                &vault,
                &caller,
                &notes_dir,
                Some(audit),
                Some(&scope),
                &body.date,
                None,
            )
        } else {
            let audit: &dyn AuditSink = &sink;
            run_digest(
                &vault,
                &caller,
                &notes_dir,
                Some(audit),
                None,
                &body.date,
                None,
            )
        }
    })
    .await;
    match res {
        Ok(Ok(report)) => {
            if let Ok(mut cached) = cache.lock() {
                cached.clear();
            }
            Json(serde_json::json!({
                "digests_written": report.digests_written,
                "scopes": report.scopes,
                "date": report.date,
                "notes": report.notes,
                "warnings": report.warnings,
            }))
            .into_response()
        }
        Ok(Err(err)) => vault_err(err),
        Err(err) => blocking_failed("digest run task", err),
    }
}

#[derive(Debug, Deserialize)]
struct ScopeFilter {
    #[serde(default)]
    scope: Option<String>,
}

async fn vault_tree(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<ScopeFilter>,
) -> Response {
    let Some(vault) = vault_handle(&state) else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable: vault disabled",
        );
    };
    let scope = clean_opt(&query.scope);
    let res =
        tokio::task::spawn_blocking(move || list_note_index_as(&vault, &caller, scope.as_deref()))
            .await;
    match res {
        Ok(Ok(rows)) => {
            let mut by_scope: BTreeMap<String, Vec<serde_json::Value>> = BTreeMap::new();
            for row in rows {
                let name = row.path.rsplit('/').next().unwrap_or(&row.path).to_owned();
                by_scope
                    .entry(row.scope.clone())
                    .or_default()
                    .push(serde_json::json!({
                        "path": row.path,
                        "kind": row.note_kind,
                        "name": name,
                        "title": row.title,
                        "date": row.date,
                        "tags": row.tags,
                        "anomaly_count": row.anomaly_count,
                    }));
            }
            let scopes: Vec<serde_json::Value> = by_scope
                .into_iter()
                .map(|(scope, nodes)| serde_json::json!({ "scope": scope, "nodes": nodes }))
                .collect();
            Json(serde_json::json!({ "scopes": scopes })).into_response()
        }
        Ok(Err(err)) => vault_err(err),
        Err(err) => blocking_failed("vault tree task", err),
    }
}

#[derive(Debug, Deserialize)]
struct NoteQuery {
    path: String,
}

/// Lexically safe note path: normal segments only (no parents, roots,
/// prefixes, backslashes, or control characters), so joins stay inside the
/// notes directory without touching the filesystem.
fn clean_note_path(raw: &str) -> Option<String> {
    let path = raw.trim();
    if path.is_empty() || path.len() > 512 {
        return None;
    }
    if path.contains('\\') || path.chars().any(|c| c.is_control()) {
        return None;
    }
    for component in Path::new(path).components() {
        if !matches!(component, Component::Normal(_)) {
            return None;
        }
    }
    Some(path.to_owned())
}

async fn vault_note(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<NoteQuery>,
) -> Response {
    let Some(vault) = vault_handle(&state) else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable: vault disabled",
        );
    };
    let Some(path) = clean_note_path(&query.path) else {
        return api_error(StatusCode::BAD_REQUEST, "invalid note path");
    };
    let notes_dir = state.config.vault.notes_dir.clone();
    let res = tokio::task::spawn_blocking(
        move || -> std::result::Result<Option<serde_json::Value>, SovereignError> {
            let row = match vault.get_note_as(&caller, &path)? {
                Some(r) => r,
                None => {
                    let Some(resolved) = vault.resolve_wikilink_as(&caller, None, &path)? else {
                        return Ok(None);
                    };
                    let Some(r) = vault.get_note_as(&caller, &resolved)? else {
                        return Ok(None);
                    };
                    r
                }
            };
            let Ok(body) = std::fs::read_to_string(notes_dir.join(&row.path)) else {
                return Ok(None);
            };
            let mut links = vault.note_links_as(&caller, &row.path)?;
            let resolved_links = vault.resolve_note_wikilinks_as(&caller, &row.path, &body)?;
            for item in &resolved_links {
                if let Some(target) = &item.target {
                    if !links.contains(target) {
                        links.push(target.clone());
                    }
                }
            }
            links.sort();
            Ok(Some(serde_json::json!({
                "path": row.path,
                "scope": row.scope,
                "title": row.title,
                "kind": row.note_kind,
                "date": row.date,
                "tags": row.tags,
                "anomaly_count": row.anomaly_count,
                "sha256": row.sha256,
                "content_md": body,
                "links": links,
                "resolved_links": resolved_links,
                "frontmatter": {
                    "title": row.title,
                    "kind": row.note_kind,
                    "scope": row.scope,
                    "date": row.date,
                    "tags": row.tags,
                },
            })))
        },
    )
    .await;
    match res {
        Ok(Ok(Some(shape))) => Json(shape).into_response(),
        Ok(Ok(None)) => api_error(
            StatusCode::NOT_FOUND,
            format!("not found: note '{}'", query.path.trim()),
        ),
        Ok(Err(err)) => vault_err(err),
        Err(err) => blocking_failed("vault note task", err),
    }
}

/// First ~160 chars past the frontmatter (falls back to the title).
fn note_snippet(body: &str, title: &str) -> String {
    let text = body
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .map(|(_, after)| after)
        .unwrap_or(body);
    let snippet: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(160)
        .collect();
    let snippet = snippet.trim().to_owned();
    if snippet.is_empty() {
        title.to_owned()
    } else {
        snippet
    }
}

async fn vault_backlinks(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<NoteQuery>,
) -> Response {
    let Some(vault) = vault_handle(&state) else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable: vault disabled",
        );
    };
    let Some(path) = clean_note_path(&query.path) else {
        return api_error(StatusCode::BAD_REQUEST, "invalid note path");
    };
    let notes_dir = state.config.vault.notes_dir.clone();
    let res = tokio::task::spawn_blocking(move || {
        let backs = note_backlinks_as(&vault, &caller, &path)?;
        let mut out = Vec::new();
        for (source_path, title) in backs {
            let snippet = std::fs::read_to_string(notes_dir.join(&source_path))
                .map(|body| note_snippet(&body, &title))
                .unwrap_or_else(|_| title.clone());
            out.push(serde_json::json!({
                "source_path": source_path,
                "title": title,
                "snippet": snippet,
            }));
        }
        Ok::<Vec<serde_json::Value>, SovereignError>(out)
    })
    .await;
    match res {
        Ok(Ok(backlinks)) => Json(serde_json::json!({
            "path": query.path.trim(),
            "backlinks": backlinks,
        }))
        .into_response(),
        Ok(Err(err)) => vault_err(err),
        Err(err) => blocking_failed("vault backlinks task", err),
    }
}

async fn vault_tags(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<ScopeFilter>,
) -> Response {
    let Some(vault) = vault_handle(&state) else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable: vault disabled",
        );
    };
    let scope = clean_opt(&query.scope);
    let res =
        tokio::task::spawn_blocking(move || list_note_tags_as(&vault, &caller, scope.as_deref()))
            .await;
    match res {
        Ok(Ok(rows)) => {
            let mut counts: BTreeMap<String, u64> = BTreeMap::new();
            for (tag, count, _tag_scope) in rows {
                *counts.entry(tag).or_default() += count;
            }
            let tags: Vec<serde_json::Value> = counts
                .into_iter()
                .map(|(tag, count)| serde_json::json!({ "tag": tag, "count": count }))
                .collect();
            Json(serde_json::json!({ "scope": clean_opt(&query.scope), "tags": tags }))
                .into_response()
        }
        Ok(Err(err)) => vault_err(err),
        Err(err) => blocking_failed("vault tags task", err),
    }
}

async fn vault_graph(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<ScopeFilter>,
) -> Response {
    let Some(vault) = vault_handle(&state) else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable: vault disabled",
        );
    };
    let scope = clean_opt(&query.scope);
    let res = tokio::task::spawn_blocking(move || {
        let rows = list_note_index_as(&vault, &caller, scope.as_deref())?;
        let edges = list_links_as(&vault, &caller, scope.as_deref())?;
        Ok::<_, SovereignError>((rows, edges))
    })
    .await;
    match res {
        Ok(Ok((rows, edges))) => {
            let mut degree: BTreeMap<String, u64> = BTreeMap::new();
            for edge in &edges {
                *degree.entry(edge.src.clone()).or_default() += 1;
                *degree.entry(edge.dst.clone()).or_default() += 1;
            }
            let nodes: Vec<serde_json::Value> = rows
                .into_iter()
                .map(|row| {
                    serde_json::json!({
                        "path": row.path,
                        "title": row.title,
                        "kind": row.note_kind,
                        "scope": row.scope,
                        "degree": degree.get(&row.path).copied().unwrap_or(0),
                    })
                })
                .collect();
            let edges: Vec<serde_json::Value> = edges
                .into_iter()
                .map(|edge| {
                    serde_json::json!({
                        "source": edge.src,
                        "target": edge.dst,
                        "kind": edge.kind,
                    })
                })
                .collect();
            Json(serde_json::json!({ "scope": clean_opt(&query.scope), "nodes": nodes, "edges": edges }))
                .into_response()
        }
        Ok(Err(err)) => vault_err(err),
        Err(err) => blocking_failed("vault graph task", err),
    }
}

#[derive(Debug, Deserialize)]
struct CalendarQuery {
    #[serde(default)]
    month: Option<String>,
    #[serde(default)]
    scope: Option<String>,
}

async fn vault_calendar(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<CalendarQuery>,
) -> Response {
    let Some(vault) = vault_handle(&state) else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable: vault disabled",
        );
    };
    let Some(month) = clean_opt(&query.month) else {
        return api_error(StatusCode::BAD_REQUEST, "month is required (YYYY-MM)");
    };
    let scope = clean_opt(&query.scope);
    let res = tokio::task::spawn_blocking(move || {
        list_daily_notes_as(&vault, &caller, &month, scope.as_deref()).map(|days| (month, days))
    })
    .await;
    match res {
        Ok(Ok((month, days))) => {
            let days: Vec<serde_json::Value> = days
                .into_iter()
                .map(|row| {
                    serde_json::json!({
                        "date": row.date,
                        "path": row.path,
                        "title": row.title,
                        "anomaly_count": row.anomaly_count,
                    })
                })
                .collect();
            Json(serde_json::json!({ "month": month, "days": days })).into_response()
        }
        Ok(Err(err)) => vault_err(err),
        Err(err) => blocking_failed("vault calendar task", err),
    }
}

#[derive(Debug, Deserialize)]
struct SearchQuery {
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

async fn vault_search(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<SearchQuery>,
) -> Response {
    let Some(vault) = vault_handle(&state) else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable: vault disabled",
        );
    };
    let q = query.q.as_deref().unwrap_or("").to_owned();
    let scope = clean_opt(&query.scope);
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    // Note: the query is deliberately not echoed: outsider responses must
    // carry zero entity bytes, even their own query string.
    let res = tokio::task::spawn_blocking(move || {
        search_notes_as(&vault, &caller, &q, scope.as_deref(), limit)
    })
    .await;
    match res {
        Ok(Ok(hits)) => Json(serde_json::json!({ "hits": hits })).into_response(),
        Ok(Err(err)) => vault_err(err),
        Err(err) => blocking_failed("vault search task", err),
    }
}

#[derive(Debug, Deserialize)]
struct BriefQuery {
    #[serde(default)]
    date: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedBriefBullet {
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scope: Option<String>,
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    ref_: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedBriefSection {
    title: String,
    #[serde(default)]
    bullets: Vec<SavedBriefBullet>,
}

#[derive(Debug, Deserialize)]
struct PutBriefBody {
    #[serde(default)]
    date: Option<String>,
    sections: Vec<SavedBriefSection>,
}

fn validate_ymd_date(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let b = trimmed.as_bytes();
    let invalid = || format!("invalid_date: '{trimmed}' must match YYYY-MM-DD");
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return Err(invalid());
    }
    let Ok(y) = trimmed[0..4].parse::<u32>() else {
        return Err(invalid());
    };
    let Ok(m) = trimmed[5..7].parse::<u32>() else {
        return Err(invalid());
    };
    let Ok(d) = trimmed[8..10].parse::<u32>() else {
        return Err(invalid());
    };
    let leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
    let max_d = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return Err(invalid()),
    };
    if (1..=max_d).contains(&d) {
        Ok(trimmed.to_owned())
    } else {
        Err(invalid())
    }
}

fn inbox_brief_file_path(data_dir: &Path, user_id: &str, date: &str) -> std::path::PathBuf {
    use std::fmt::Write;
    let mut user_hex = String::with_capacity(user_id.len() * 2);
    for b in user_id.as_bytes() {
        let _ = write!(&mut user_hex, "{b:02x}");
    }
    data_dir
        .join("inbox_briefs")
        .join(format!("{user_hex}_{date}.json"))
}

/// Deterministic daily brief, cached per caller + date (built without any
/// LLM call; the digest run clears the cache).
async fn inbox_brief(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<BriefQuery>,
) -> Response {
    let Some(vault) = vault_handle(&state) else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable: vault disabled",
        );
    };
    let raw_date = clean_opt(&query.date).unwrap_or_else(local_today_ymd);
    let date = match validate_ymd_date(&raw_date) {
        Ok(d) => d,
        Err(msg) => return api_error(StatusCode::BAD_REQUEST, msg),
    };
    let key = format!("{}|{date}", caller.user_id);
    if let Ok(cached) = state.brief_cache.lock() {
        if let Some(hit) = cached.get(&key) {
            return Json(hit.clone()).into_response();
        }
    }
    let saved_path = inbox_brief_file_path(&state.config.data_dir, &caller.user_id, &date);
    let cache = state.brief_cache.clone();
    let res = tokio::task::spawn_blocking(move || -> sovereign_types::Result<serde_json::Value> {
        if let Ok(bytes) = std::fs::read(&saved_path) {
            if let Ok(mut saved) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if let Some(obj) = saved.as_object_mut() {
                    obj.insert("date".to_owned(), serde_json::Value::String(date.clone()));
                    obj.insert("llm_used".to_owned(), serde_json::Value::Bool(false));
                }
                return Ok(saved);
            }
        }
        let brief = build_brief(&vault, &caller, &date)?;
        Ok(serde_json::to_value(&brief).unwrap_or(serde_json::Value::Null))
    })
    .await;
    match res {
        Ok(Ok(value)) => {
            if let Ok(mut cached) = cache.lock() {
                cached.insert(key, value.clone());
            }
            Json(value).into_response()
        }
        Ok(Err(err)) => vault_err(err),
        Err(err) => blocking_failed("inbox brief task", err),
    }
}

/// Save caller-edited daily brief JSON under `data_dir/inbox_briefs` (X-05, zero LLM calls).
async fn inbox_brief_put(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<BriefQuery>,
    Json(body): Json<PutBriefBody>,
) -> Response {
    if vault_handle(&state).is_none() {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable: vault disabled",
        );
    }
    let query_date = match clean_opt(&query.date) {
        Some(raw) => match validate_ymd_date(&raw) {
            Ok(d) => Some(d),
            Err(msg) => return api_error(StatusCode::BAD_REQUEST, msg),
        },
        None => None,
    };
    let body_date = match clean_opt(&body.date) {
        Some(raw) => match validate_ymd_date(&raw) {
            Ok(d) => Some(d),
            Err(msg) => return api_error(StatusCode::BAD_REQUEST, msg),
        },
        None => None,
    };
    let date = match (query_date, body_date) {
        (Some(qd), Some(bd)) if qd != bd => {
            return api_error(
                StatusCode::BAD_REQUEST,
                format!("date_mismatch: query date '{qd}' != body date '{bd}'"),
            );
        }
        (Some(d), _) | (_, Some(d)) => d,
        (None, None) => local_today_ymd(),
    };

    let payload = serde_json::json!({
        "date": date,
        "llm_used": false,
        "sections": body.sections,
    });
    let serialized = match serde_json::to_vec_pretty(&payload) {
        Ok(b) => b,
        Err(err) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("brief serialize failed: {err}"),
            );
        }
    };
    let target = inbox_brief_file_path(&state.config.data_dir, &caller.user_id, &date);
    match tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = target.with_extension(format!("json.{}.tmp", uuid::Uuid::new_v4().simple()));
        std::fs::write(&tmp, serialized)?;
        std::fs::rename(&tmp, &target)?;
        Ok(())
    })
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("save inbox brief failed: {err}"),
            );
        }
        Err(err) => return blocking_failed("save inbox brief task", err),
    }

    let key = format!("{}|{date}", caller.user_id);
    if let Ok(mut cached) = state.brief_cache.lock() {
        cached.insert(key, payload.clone());
    }
    Json(payload).into_response()
}
