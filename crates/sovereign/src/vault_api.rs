//! CW-09 onboarding + discovery HTTP surface (CONTRACTS 5.1 `/api/vault/*`
//! sources, 5.2 `/api/discovery/*`). Caller-filtered reads; source setup and
//! domain confirm are admin-only. Nothing goes live unconfirmed: drafts never
//! touch `domain.toml`; only confirm writes it.

use crate::server::{api_error, AppState};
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
    detect_anomalies, draft_prompt, load_domain, parse_draft_response, profile_source, save_domain,
    validate_domain, BaselineQuery, Caller, DomainModel, NewSource, SourceRow, VaultDb,
};
use sovereign_llm::{CompletionOptions, JobPriority};
use sovereign_types::{ChatMessage, ChatRole, ModelRole};
use std::sync::Arc;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/vault/sources", get(list_sources).post(create_source))
        .route("/vault/sources/{id}", axum::routing::delete(delete_source))
        .route("/discovery/status", get(discovery_status))
        .route("/discovery/profile", post(discovery_profile))
        .route("/discovery/draft", post(discovery_draft))
        .route(
            "/discovery/confirm",
            post(discovery_confirm).layer(middleware::from_fn(require_vault_admin)),
        )
        .route("/discovery/baselines", get(discovery_baselines))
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
            Json(serde_json::json!({
                "has_domain": has_domain,
                "confirmed": confirmed,
                "sources_profiled": sources_profiled,
                "domain": domain,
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
