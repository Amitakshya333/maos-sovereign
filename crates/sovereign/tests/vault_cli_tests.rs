//! Integration tests for `sovereign::vault_cli` using mock axum servers on `127.0.0.1:0`.

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use clap::Parser;
use serde_json::{json, Value};
use sovereign::cli_output::{CliExit, TerminalCapabilities, ENVELOPE_VERSION};
use sovereign::config::SovereignConfig;
use sovereign::daemon_client::{ApiError, DaemonClient};
use sovereign::vault_cli::{
    fetch_discovery_result, fetch_vault_result, format_discovery_human, format_vault_human,
    source_scope_for_path, utc_ymd_from_unix_days, validate_calendar_month, vault_result_json,
    DiscoveryCliArgs, DiscoveryCommand, DiscoveryFetchResult, VaultCliArgs, VaultCliError,
    VaultCommand, VaultFetchResult,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

struct TempEnv {
    root: PathBuf,
    cfg: SovereignConfig,
}

impl TempEnv {
    fn new(label: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "sovereign-vault-cli-{label}-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let data_dir = root.join("data");
        let workspace = root.join("workspace");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&workspace).unwrap();
        let cfg_path = root.join("sovereign.toml");
        let cfg_toml = format!(
            "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"{}\"\nworkspace_root = \"{}\"\n",
            data_dir.to_string_lossy().replace('\\', "/"),
            workspace.to_string_lossy().replace('\\', "/"),
        );
        fs::write(&cfg_path, cfg_toml).unwrap();
        let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
        Self { root, cfg }
    }
}

impl Drop for TempEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct MockServer {
    url: String,
    handle: JoinHandle<()>,
}

impl MockServer {
    async fn spawn(app: Router) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            url: format!("http://{addr}"),
            handle,
        }
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

#[derive(Debug, Clone, Default)]
struct Capture {
    body: Arc<Mutex<Option<Value>>>,
    query: Arc<Mutex<Option<BTreeMap<String, String>>>>,
}

fn ascii_caps() -> TerminalCapabilities {
    TerminalCapabilities {
        stdin_tty: false,
        stdout_tty: false,
        stderr_tty: false,
        color: false,
        unicode: false,
    }
}

fn unicode_caps() -> TerminalCapabilities {
    TerminalCapabilities {
        stdin_tty: true,
        stdout_tty: true,
        stderr_tty: true,
        color: false,
        unicode: true,
    }
}

fn color_caps() -> TerminalCapabilities {
    TerminalCapabilities {
        stdin_tty: true,
        stdout_tty: true,
        stderr_tty: true,
        color: true,
        unicode: true,
    }
}

async fn unused_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    port
}

fn client_for(url: &str) -> DaemonClient {
    DaemonClient::new(url, "tok").unwrap()
}

fn assert_no_unsafe_chars(text: &str) {
    assert!(!text.contains('\x1b'), "raw ESC leaked:\n{text}");
    for ch in text.chars() {
        assert!(ch == '\n' || !ch.is_control(), "control char {ch:?} leaked:\n{text}");
        assert_ne!(ch, '\u{202E}', "bidi override leaked:\n{text}");
        assert_ne!(ch, '\u{061C}', "arabic letter mark leaked:\n{text}");
        assert_ne!(ch, '\u{009B}', "C1 CSI leaked:\n{text}");
    }
}

// -- sample payloads ---------------------------------------------------------

fn sample_source() -> Value {
    json!({
        "source_id": "src_ops",
        "kind": "watched_folder",
        "location": "/srv/ops",
        "scope": "operations",
        "labels": ["internal", "ops"],
        "clearance": "internal",
        "retention_days": 90,
        "enabled": true,
        "last_polled_at": "2026-01-01T00:00:00Z"
    })
}

fn sample_source_2() -> Value {
    json!({
        "source_id": "src_research",
        "kind": "watched_folder",
        "location": "/srv/research",
        "scope": "research",
        "labels": [],
        "clearance": "confidential",
        "retention_days": 30,
        "enabled": false,
        "last_polled_at": null
    })
}

fn sample_sources() -> Value {
    json!({ "sources": [sample_source(), sample_source_2()] })
}

fn sample_note() -> Value {
    json!({
        "path": "ops/intro.md",
        "scope": "operations",
        "title": "Intro",
        "kind": "note",
        "date": "2026-01-02",
        "anomaly_count": 1,
        "frontmatter": { "owner": "team", "tags": ["ops"] },
        "content_md": "# Intro\n\nHello vault.",
        "links": ["ops/other.md"],
        "resolved_links": [],
        "tags": ["ops"],
        "sha256": "a".repeat(64)
    })
}

fn sample_profile() -> Value {
    json!({
        "source_id": "src_ops",
        "kind": "watched_folder",
        "row_count": 12,
        "entity_columns": ["id"],
        "metric_columns": ["count"],
        "timestamp_column": "ts",
        "sample_headings": ["Intro"]
    })
}

// -- capture handlers --------------------------------------------------------

async fn create_source_capture(
    State(cap): State<Capture>,
    Json(body): Json<Value>,
) -> Json<Value> {
    *cap.body.lock().unwrap() = Some(body);
    Json(json!({ "source": sample_source() }))
}

async fn digest_capture(State(cap): State<Capture>, Json(body): Json<Value>) -> Json<Value> {
    *cap.body.lock().unwrap() = Some(body);
    Json(json!({ "digests_written": 2, "notes": ["operations/digest.md"] }))
}

async fn profile_capture(State(cap): State<Capture>, Json(body): Json<Value>) -> Json<Value> {
    *cap.body.lock().unwrap() = Some(body);
    Json(json!({ "profiles": [sample_profile()] }))
}

async fn draft_capture(State(cap): State<Capture>, Json(body): Json<Value>) -> Json<Value> {
    *cap.body.lock().unwrap() = Some(body);
    Json(json!({
        "draft": { "entities": [{ "name": "Ops" }] },
        "validation_warnings": ["check scope"]
    }))
}

async fn confirm_capture(State(cap): State<Capture>, Json(body): Json<Value>) -> Json<Value> {
    *cap.body.lock().unwrap() = Some(body);
    Json(json!({
        "confirmed": true,
        "confirmed_at": "2026-01-01T00:00:00Z",
        "coworkers_provisioned": ["lead"]
    }))
}

async fn list_sources_capture_state(
    State(_cap): State<Capture>,
) -> Json<Value> {
    Json(sample_sources())
}

async fn calendar_capture(
    State(cap): State<Capture>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Json<Value> {
    let month = query.get("month").cloned().unwrap_or_default();
    *cap.query.lock().unwrap() = Some(query);
    Json(json!({
        "month": month,
        "days": [{ "date": "2026-03-02", "count": 3, "title": "Digest" }]
    }))
}

async fn baselines_capture(
    State(cap): State<Capture>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Json<Value> {
    *cap.query.lock().unwrap() = Some(query);
    Json(json!({ "anomalies": [{ "metric": "count", "value": 3, "scope": "operations" }] }))
}

async fn search_capture(
    State(cap): State<Capture>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Json<Value> {
    *cap.query.lock().unwrap() = Some(query);
    Json(json!({
        "hits": [{
            "doc_id": "d1",
            "title": "Intro",
            "path": "ops/intro.md",
            "scope": "operations",
            "snippet": "hello vault world",
            "score": 0.87
        }]
    }))
}

async fn unauthorized_sources() -> (StatusCode, Json<Value>) {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "error": { "code": "unauthorized", "message": "bad token" } })),
    )
}

async fn not_found_note() -> (StatusCode, Json<Value>) {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "not_found: unknown note" })),
    )
}

// -- pure helper tests -------------------------------------------------------

#[test]
fn source_scope_derivation_slugs_basename() {
    assert_eq!(source_scope_for_path("/srv/ops-docs"), "ops-docs");
    assert_eq!(source_scope_for_path("/srv/Team Reports/"), "team-reports");
    assert_eq!(source_scope_for_path("notes"), "notes");
    assert_eq!(source_scope_for_path("/a/b!!c"), "b-c");
    assert_eq!(source_scope_for_path("/"), "operations");
    assert_eq!(source_scope_for_path(""), "operations");
}

#[test]
fn utc_date_from_unix_days_matches_known_dates() {
    assert_eq!(utc_ymd_from_unix_days(0), "1970-01-01");
    assert_eq!(utc_ymd_from_unix_days(1), "1970-01-02");
    assert_eq!(utc_ymd_from_unix_days(20_000), "2024-10-04");
    assert_eq!(utc_ymd_from_unix_days(20_600), "2026-05-27");
}

#[test]
fn calendar_month_validation() {
    assert!(validate_calendar_month("2026-01").is_ok());
    assert!(validate_calendar_month("1999-12").is_ok());
    for bad in ["2026-13", "2026-00", "2026-1", "26-01", "2026/01", "abcd-ef", ""] {
        let err = validate_calendar_month(bad).unwrap_err();
        assert_eq!(err.exit_code(), CliExit::Usage, "{bad}");
        assert_eq!(err.code(), "usage");
    }
}

#[test]
fn api_error_exit_code_mapping() {
    let cases = [
        (VaultCliError::Api(ApiError::connection("refused")), CliExit::Usage),
        (
            VaultCliError::Api(ApiError {
                status: 401,
                code: "unauthorized".to_owned(),
                message: "bad".to_owned(),
                run_id: None,
            }),
            CliExit::Failed,
        ),
        (
            VaultCliError::Api(ApiError {
                status: 403,
                code: "forbidden".to_owned(),
                message: "no".to_owned(),
                run_id: None,
            }),
            CliExit::Failed,
        ),
        (
            VaultCliError::Api(ApiError {
                status: 404,
                code: "not_found".to_owned(),
                message: "gone".to_owned(),
                run_id: None,
            }),
            CliExit::Usage,
        ),
        (
            VaultCliError::Api(ApiError {
                status: 500,
                code: "http_500".to_owned(),
                message: "boom".to_owned(),
                run_id: None,
            }),
            CliExit::Failed,
        ),
        (VaultCliError::Usage("bad input".to_owned()), CliExit::Usage),
    ];
    for (err, expected) in cases {
        assert_eq!(err.exit_code(), expected, "{err:?}");
    }
}

// -- clap parsing ------------------------------------------------------------

#[derive(Debug, Parser)]
#[command(name = "sovereign", bin_name = "sovereign")]
enum RootCli {
    Vault(VaultCliArgs),
    Discovery(DiscoveryCliArgs),
}

#[test]
fn vault_cli_parses_all_subcommands_and_global_flags() {
    let parsed = RootCli::try_parse_from([
        "sovereign", "vault", "--json", "--no-color", "--ascii", "--url", "http://127.0.0.1:7341",
        "--token", "secret", "--port", "7341", "--connect-only", "sources",
    ])
    .unwrap();
    match parsed {
        RootCli::Vault(args) => {
            assert!(args.json && args.no_color && args.ascii && args.connect_only);
            assert_eq!(args.url.as_deref(), Some("http://127.0.0.1:7341"));
            assert_eq!(args.token.as_deref(), Some("secret"));
            assert_eq!(args.port, Some(7341));
            assert!(matches!(args.command, VaultCommand::Sources));
        }
        other => panic!("unexpected root variant: {other:?}"),
    }

    // Global flags also work after the subcommand.
    let parsed = RootCli::try_parse_from(["sovereign", "vault", "search", "hello world", "--scope", "ops", "--json"]).unwrap();
    match parsed {
        RootCli::Vault(args) => {
            assert!(args.json);
            match args.command {
                VaultCommand::Search { query, scope } => {
                    assert_eq!(query, "hello world");
                    assert_eq!(scope.as_deref(), Some("ops"));
                }
                other => panic!("unexpected command: {other:?}"),
            }
        }
        other => panic!("unexpected root variant: {other:?}"),
    }

    let cases: Vec<Vec<&str>> = vec![
        vec!["sovereign", "vault", "add-source", "/srv/docs", "--label", "ops"],
        vec!["sovereign", "vault", "delete-source", "src_1"],
        vec!["sovereign", "vault", "digest", "--source", "src_1"],
        vec!["sovereign", "vault", "tree", "--scope", "ops"],
        vec!["sovereign", "vault", "note", "ops/intro.md"],
        vec!["sovereign", "vault", "backlinks", "ops/intro.md"],
        vec!["sovereign", "vault", "tags", "--scope", "ops"],
        vec!["sovereign", "vault", "graph", "--scope", "ops"],
        vec!["sovereign", "vault", "calendar", "--month", "2026-03"],
        vec!["sovereign", "vault", "calendar"],
    ];
    for argv in cases {
        assert!(RootCli::try_parse_from(argv.clone()).is_ok(), "parse failed: {argv:?}");
    }

    // There is intentionally NO export subcommand.
    assert!(RootCli::try_parse_from(["sovereign", "vault", "export"]).is_err());
    assert!(RootCli::try_parse_from(["sovereign", "vault", "export", "x"]).is_err());
}

#[test]
fn discovery_cli_parses_all_subcommands() {
    let parsed = RootCli::try_parse_from([
        "sovereign", "discovery", "--json", "--connect-only", "confirm", "--file", "/tmp/domain.json",
    ])
    .unwrap();
    match parsed {
        RootCli::Discovery(args) => {
            assert!(args.json && args.connect_only);
            match args.command {
                DiscoveryCommand::Confirm { file } => {
                    assert_eq!(file.to_string_lossy(), "/tmp/domain.json");
                }
                other => panic!("unexpected command: {other:?}"),
            }
        }
        other => panic!("unexpected root variant: {other:?}"),
    }

    let cases: Vec<Vec<&str>> = vec![
        vec!["sovereign", "discovery", "status"],
        vec!["sovereign", "discovery", "profile", "--source", "src_1"],
        vec!["sovereign", "discovery", "draft", "--source", "src_1"],
        vec!["sovereign", "discovery", "draft"],
        vec!["sovereign", "discovery", "baselines", "--source", "src_1"],
        vec!["sovereign", "discovery", "profile"],
    ];
    for argv in cases {
        assert!(RootCli::try_parse_from(argv.clone()).is_ok(), "parse failed: {argv:?}");
    }
}

// -- vault round-trips -------------------------------------------------------

#[tokio::test]
async fn sources_roundtrip_json_and_human() {
    let app = Router::new().route("/api/vault/sources", get(|| async { Json(sample_sources()) }));
    let srv = MockServer::spawn(app).await;
    let result = fetch_vault_result(&client_for(&srv.url), &VaultCommand::Sources).await.unwrap();
    match &result {
        VaultFetchResult::Sources(rows) => {
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].source_id, "src_ops");
            assert_eq!(rows[0].scope, "operations");
            assert_eq!(rows[1].retention_days, 30);
        }
        other => panic!("unexpected result: {other:?}"),
    }
    let envelope = vault_result_json(&result);
    assert_eq!(envelope["v"], ENVELOPE_VERSION);
    assert_eq!(envelope["sources"][0]["source_id"], "src_ops");
    assert_eq!(envelope["sources"][1]["scope"], "research");

    let ascii = format_vault_human(&result, &ascii_caps());
    assert!(ascii.is_ascii(), "ascii human:\n{ascii}");
    assert!(!ascii.contains('\x1b'));
    assert!(ascii.contains("src_ops"), "{ascii}");
    assert!(ascii.contains("/srv/ops"), "{ascii}");
    assert!(ascii.contains("operations"), "{ascii}");
    assert!(ascii.contains("internal, ops"), "{ascii}");

    let unicode = format_vault_human(&result, &unicode_caps());
    assert!(unicode.contains('\u{2500}'), "unicode rule:\n{unicode}");
    let colored = format_vault_human(&result, &color_caps());
    assert!(colored.contains("\x1b["), "color human:\n{colored:?}");
}

#[tokio::test]
async fn add_source_sends_defaults_and_label() {
    let cap = Capture::default();
    let app = Router::new()
        .route("/api/vault/sources", post(create_source_capture))
        .with_state(cap.clone());
    let srv = MockServer::spawn(app).await;
    let result = fetch_vault_result(
        &client_for(&srv.url),
        &VaultCommand::AddSource {
            path: "/srv/ops-docs".to_owned(),
            label: Some("ops".to_owned()),
        },
    )
    .await
    .unwrap();
    assert!(matches!(result, VaultFetchResult::Source(_)));
    let body = cap.body.lock().unwrap().clone().expect("captured body");
    assert_eq!(body["kind"], "watched_folder");
    assert_eq!(body["location"], "/srv/ops-docs");
    assert_eq!(body["scope"], "ops-docs");
    assert_eq!(body["labels"], json!(["ops"]));
    let human = format_vault_human(&result, &ascii_caps());
    assert!(human.contains("src_ops"), "{human}");
    assert_eq!(vault_result_json(&result)["v"], 1);
}

#[tokio::test]
async fn delete_source_roundtrip() {
    let app = Router::new().route(
        "/api/vault/sources/{id}",
        delete(|| async { Json(json!({ "deleted": true, "source_id": "src_ops" })) }),
    );
    let srv = MockServer::spawn(app).await;
    let result = fetch_vault_result(
        &client_for(&srv.url),
        &VaultCommand::DeleteSource { id: "src_ops".to_owned() },
    )
    .await
    .unwrap();
    match &result {
        VaultFetchResult::Deleted(deleted) => {
            assert!(deleted.deleted);
            assert_eq!(deleted.source_id, "src_ops");
        }
        other => panic!("unexpected result: {other:?}"),
    }
    assert_eq!(vault_result_json(&result)["source_id"], "src_ops");
    assert!(format_vault_human(&result, &ascii_caps()).contains("src_ops"));
}

#[tokio::test]
async fn digest_all_scopes_sends_date_without_scope() {
    let cap = Capture::default();
    let app = Router::new()
        .route("/api/vault/digest/run", post(digest_capture))
        .with_state(cap.clone());
    let srv = MockServer::spawn(app).await;
    let result = fetch_vault_result(&client_for(&srv.url), &VaultCommand::Digest { source: None })
        .await
        .unwrap();
    let body = cap.body.lock().unwrap().clone().expect("captured body");
    assert!(body.get("scope").is_none(), "body: {body}");
    let date = body["date"].as_str().expect("date");
    assert_eq!(date.len(), 10, "date: {date}");
    assert_eq!(date.as_bytes()[4], b'-');
    match &result {
        VaultFetchResult::Digest(digest) => assert_eq!(digest.digests_written, 2),
        other => panic!("unexpected result: {other:?}"),
    }
    let human = format_vault_human(&result, &ascii_caps());
    assert!(human.contains("operations/digest.md"), "{human}");
}

#[tokio::test]
async fn digest_by_source_resolves_scope_and_unknown_source_fails() {
    let cap = Capture::default();
    let app = Router::new()
        .route("/api/vault/sources", get(list_sources_capture_state))
        .route("/api/vault/digest/run", post(digest_capture))
        .with_state(cap.clone());
    let srv = MockServer::spawn(app).await;
    let client = client_for(&srv.url);

    fetch_vault_result(&client, &VaultCommand::Digest { source: Some("src_ops".to_owned()) })
        .await
        .unwrap();
    let body = cap.body.lock().unwrap().clone().expect("captured body");
    assert_eq!(body["scope"], "operations");

    let err = fetch_vault_result(&client, &VaultCommand::Digest { source: Some("nope".to_owned()) })
        .await
        .unwrap_err();
    assert_eq!(err.exit_code(), CliExit::Usage);
    assert!(err.message().contains("nope"), "{err}");
}

#[tokio::test]
async fn tree_note_backlinks_tags_graph_roundtrips() {
    let app = Router::new()
        .route("/api/vault/tree", get(|| async {
            Json(json!({
                "scopes": [{
                    "scope": "operations",
                    "nodes": [{ "label": "ops", "children": [{ "label": "intro.md" }] }]
                }]
            }))
        }))
        .route("/api/vault/note", get(|| async { Json(sample_note()) }))
        .route("/api/vault/backlinks", get(|| async {
            Json(json!({
                "backlinks": [{ "source_path": "ops/other.md", "title": "Other", "snippet": "links to intro" }]
            }))
        }))
        .route("/api/vault/tags", get(|| async {
            Json(json!({
                "tags": [
                    { "tag": "ops", "count": 2, "notes": ["ops/intro.md", "ops/other.md"] },
                    { "tag": "research", "count": 1, "notes": ["research/a.md"] }
                ]
            }))
        }))
        .route("/api/vault/graph", get(|| async {
            Json(json!({
                "nodes": [{ "id": "ops/intro.md", "label": "Intro" }, { "id": "ops/other.md" }],
                "edges": [{ "source": "ops/other.md", "target": "ops/intro.md" }]
            }))
        }));
    let srv = MockServer::spawn(app).await;
    let client = client_for(&srv.url);

    let tree = fetch_vault_result(&client, &VaultCommand::Tree { scope: Some("operations".to_owned()) })
        .await
        .unwrap();
    assert_eq!(vault_result_json(&tree)["scopes"][0]["scope"], "operations");
    let human = format_vault_human(&tree, &ascii_caps());
    assert!(human.contains("operations"), "{human}");
    assert!(human.contains("intro.md"), "{human}");

    let note = fetch_vault_result(&client, &VaultCommand::Note { path: "ops/intro.md".to_owned() })
        .await
        .unwrap();
    assert_eq!(vault_result_json(&note)["note"]["path"], "ops/intro.md");
    let human = format_vault_human(&note, &ascii_caps());
    assert!(human.contains("Hello vault."), "{human}");
    assert!(human.contains("owner: team"), "{human}");
    assert!(human.contains("ops/other.md"), "{human}");

    let backlinks = fetch_vault_result(
        &client,
        &VaultCommand::Backlinks { path: "ops/intro.md".to_owned() },
    )
    .await
    .unwrap();
    assert_eq!(vault_result_json(&backlinks)["backlinks"][0]["source_path"], "ops/other.md");
    assert!(format_vault_human(&backlinks, &ascii_caps()).contains("links to intro"));

    let tags = fetch_vault_result(&client, &VaultCommand::Tags { scope: None }).await.unwrap();
    assert_eq!(vault_result_json(&tags)["tags"].as_array().unwrap().len(), 2);
    let human = format_vault_human(&tags, &ascii_caps());
    assert!(human.contains("research"), "{human}");
    assert!(human.contains("ops/intro.md"), "{human}");

    let graph = fetch_vault_result(&client, &VaultCommand::Graph { scope: None }).await.unwrap();
    let envelope = vault_result_json(&graph);
    assert_eq!(envelope["v"], 1);
    assert_eq!(envelope["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(envelope["edges"].as_array().unwrap().len(), 1);
    let human = format_vault_human(&graph, &ascii_caps());
    assert!(human.contains("ops/other.md -> ops/intro.md"), "{human}");
}

#[tokio::test]
async fn calendar_explicit_month_and_default_month_shape() {
    let cap = Capture::default();
    let app = Router::new()
        .route("/api/vault/calendar", get(calendar_capture))
        .with_state(cap.clone());
    let srv = MockServer::spawn(app).await;
    let client = client_for(&srv.url);

    let result = fetch_vault_result(
        &client,
        &VaultCommand::Calendar { month: Some("2026-03".to_owned()) },
    )
    .await
    .unwrap();
    assert_eq!(vault_result_json(&result)["month"], "2026-03");
    assert!(format_vault_human(&result, &ascii_caps()).contains("2026-03-02"));
    {
        let query = cap.query.lock().unwrap().clone().expect("query");
        assert_eq!(query.get("month").map(String::as_str), Some("2026-03"));
    }

    fetch_vault_result(&client, &VaultCommand::Calendar { month: None }).await.unwrap();
    let query = cap.query.lock().unwrap().clone().expect("query");
    let default_month = query.get("month").expect("default month").clone();
    let parts: Vec<&str> = default_month.split('-').collect();
    assert_eq!(parts.len(), 2, "{default_month}");
    assert_eq!(parts[0].len(), 4);
    assert!((1..=12).contains(&parts[1].parse::<u32>().unwrap()), "{default_month}");

    let err = fetch_vault_result(
        &client,
        &VaultCommand::Calendar { month: Some("2026-13".to_owned()) },
    )
    .await
    .unwrap_err();
    assert_eq!(err.exit_code(), CliExit::Usage);
}

#[tokio::test]
async fn search_roundtrip_captures_query_scope_limit() {
    let cap = Capture::default();
    let app = Router::new()
        .route("/api/vault/search", get(search_capture))
        .with_state(cap.clone());
    let srv = MockServer::spawn(app).await;
    let result = fetch_vault_result(
        &client_for(&srv.url),
        &VaultCommand::Search { query: "hello world".to_owned(), scope: Some("operations".to_owned()) },
    )
    .await
    .unwrap();
    assert_eq!(vault_result_json(&result)["hits"][0]["path"], "ops/intro.md");
    let human = format_vault_human(&result, &ascii_caps());
    assert!(human.contains("hello vault world"), "{human}");
    assert!(human.contains("ops/intro.md"), "{human}");
    let query = cap.query.lock().unwrap().clone().expect("query");
    assert_eq!(query.get("q").map(String::as_str), Some("hello world"));
    assert_eq!(query.get("scope").map(String::as_str), Some("operations"));
    assert_eq!(query.get("limit").map(String::as_str), Some("20"));
}

#[tokio::test]
async fn vault_human_sanitizes_untrusted_source_fields() {
    let evil = "ok\x1b[31mRED\x1b[0m \u{009B}31mC1 \x1b]0;spoof\x07OSC \u{202E}txt.exe \u{061C}bidi";
    let mut evil_source = sample_source();
    evil_source["location"] = json!(evil);
    evil_source["labels"] = json!([evil]);
    let app = Router::new().route(
        "/api/vault/sources",
        get(move || {
            let payload = json!({ "sources": [evil_source.clone()] });
            async move { Json(payload) }
        }),
    );
    let srv = MockServer::spawn(app).await;
    let result = fetch_vault_result(&client_for(&srv.url), &VaultCommand::Sources).await.unwrap();
    let human = format_vault_human(&result, &ascii_caps());
    assert_no_unsafe_chars(&human);
    assert!(human.contains("RED"), "{human}");
    assert!(human.contains("txt.exe"), "{human}");
    // JSON remains a faithful v1 envelope of the typed rows.
    assert_eq!(vault_result_json(&result)["v"], 1);
}

#[tokio::test]
async fn auth_and_not_found_errors_map_to_exit_codes() {
    let app = Router::new()
        .route("/api/vault/sources", get(unauthorized_sources))
        .route("/api/vault/note", get(not_found_note));
    let srv = MockServer::spawn(app).await;
    let client = client_for(&srv.url);

    let err = fetch_vault_result(&client, &VaultCommand::Sources).await.unwrap_err();
    assert_eq!(err.exit_code(), CliExit::Failed, "{err:?}");
    assert_eq!(err.status(), Some(401));

    let err = fetch_vault_result(&client, &VaultCommand::Note { path: "missing.md".to_owned() })
        .await
        .unwrap_err();
    assert_eq!(err.exit_code(), CliExit::Usage, "{err:?}");
    assert_eq!(err.status(), Some(404));
}

// -- discovery round-trips ---------------------------------------------------

#[tokio::test]
async fn discovery_status_roundtrip() {
    let app = Router::new().route("/api/discovery/status", get(|| async {
        Json(json!({
            "has_domain": true,
            "confirmed": false,
            "sources_profiled": 2,
            "domain": { "name": "acme" }
        }))
    }));
    let srv = MockServer::spawn(app).await;
    let result = fetch_discovery_result(&client_for(&srv.url), &DiscoveryCommand::Status).await.unwrap();
    match &result {
        DiscoveryFetchResult::Status(status) => {
            assert!(status.has_domain);
            assert!(!status.confirmed);
            assert_eq!(status.sources_profiled, 2);
        }
        other => panic!("unexpected result: {other:?}"),
    }
    let envelope = sovereign::vault_cli::discovery_result_json(&result);
    assert_eq!(envelope["v"], 1);
    assert_eq!(envelope["has_domain"], true);
    let human = format_discovery_human(&result, &ascii_caps());
    assert!(human.contains("Sources profiled"), "{human}");
    assert!(human.contains("name: acme"), "{human}");
}

#[tokio::test]
async fn discovery_profile_and_draft_capture_bodies() {
    let cap = Capture::default();
    let app = Router::new()
        .route("/api/discovery/profile", post(profile_capture))
        .route("/api/discovery/draft", post(draft_capture))
        .with_state(cap.clone());
    let srv = MockServer::spawn(app).await;
    let client = client_for(&srv.url);

    let result = fetch_discovery_result(
        &client,
        &DiscoveryCommand::Profile { source: Some("src_ops".to_owned()) },
    )
    .await
    .unwrap();
    assert_eq!(cap.body.lock().unwrap().clone().unwrap()["source_id"], "src_ops");
    assert!(format_discovery_human(&result, &ascii_caps()).contains("row_count: 12"));

    let result = fetch_discovery_result(
        &client,
        &DiscoveryCommand::Draft { source: Some("src_ops".to_owned()) },
    )
    .await
    .unwrap();
    assert_eq!(
        cap.body.lock().unwrap().clone().unwrap()["source_ids"],
        json!(["src_ops"])
    );
    let human = format_discovery_human(&result, &ascii_caps());
    assert!(human.contains("warning: check scope"), "{human}");
    assert!(human.contains("name: Ops"), "{human}");
    assert_eq!(sovereign::vault_cli::discovery_result_json(&result)["v"], 1);
}

#[tokio::test]
async fn discovery_baselines_resolve_source_scope() {
    let cap = Capture::default();
    let app = Router::new()
        .route("/api/vault/sources", get(list_sources_capture_state))
        .route("/api/discovery/baselines", get(baselines_capture))
        .with_state(cap.clone());
    let srv = MockServer::spawn(app).await;
    let client = client_for(&srv.url);

    let result = fetch_discovery_result(
        &client,
        &DiscoveryCommand::Baselines { source: Some("src_ops".to_owned()) },
    )
    .await
    .unwrap();
    assert_eq!(sovereign::vault_cli::discovery_result_json(&result)["v"], 1);
    assert!(format_discovery_human(&result, &ascii_caps()).contains("metric: count"));
    let query = cap.query.lock().unwrap().clone().expect("query");
    assert_eq!(query.get("scope").map(String::as_str), Some("operations"));

    let result = fetch_discovery_result(&client, &DiscoveryCommand::Baselines { source: None })
        .await
        .unwrap();
    assert!(matches!(result, DiscoveryFetchResult::Baselines(_)));
    let query = cap.query.lock().unwrap().clone().expect("query");
    assert!(!query.contains_key("scope"), "query: {query:?}");
}

#[tokio::test]
async fn discovery_confirm_reads_local_json_file() {
    let env = TempEnv::new("confirm");
    let cap = Capture::default();
    let app = Router::new()
        .route("/api/discovery/confirm", post(confirm_capture))
        .with_state(cap.clone());
    let srv = MockServer::spawn(app).await;
    let client = client_for(&srv.url);

    let file = env.root.join("domain.json");
    fs::write(&file, json!({ "name": "acme", "entities": [] }).to_string()).unwrap();
    let result = fetch_discovery_result(&client, &DiscoveryCommand::Confirm { file: file.clone() })
        .await
        .unwrap();
    match &result {
        DiscoveryFetchResult::Confirmed(confirmed) => {
            assert!(confirmed.confirmed);
            assert_eq!(confirmed.coworkers_provisioned, vec!["lead".to_owned()]);
        }
        other => panic!("unexpected result: {other:?}"),
    }
    assert_eq!(cap.body.lock().unwrap().clone().unwrap()["domain"]["name"], "acme");
    assert!(format_discovery_human(&result, &ascii_caps()).contains("lead"));

    let bad = env.root.join("bad.json");
    fs::write(&bad, "{not json").unwrap();
    let err = fetch_discovery_result(&client, &DiscoveryCommand::Confirm { file: bad })
        .await
        .unwrap_err();
    assert_eq!(err.exit_code(), CliExit::Usage);
    assert!(err.message().contains("not valid JSON"), "{err}");

    let missing = env.root.join("missing.json");
    let err = fetch_discovery_result(&client, &DiscoveryCommand::Confirm { file: missing })
        .await
        .unwrap_err();
    assert_eq!(err.exit_code(), CliExit::Usage);
    assert!(err.message().contains("cannot read confirm file"), "{err}");
}

// -- run_*_cli smoke tests (stdout goes to the test harness) -----------------

#[tokio::test]
async fn run_vault_and_discovery_cli_succeed_against_mock() {
    let env = TempEnv::new("run");
    let app = Router::new()
        .route("/api/vault/sources", get(|| async { Json(sample_sources()) }))
        .route("/api/discovery/status", get(|| async {
            Json(json!({ "has_domain": true, "confirmed": true, "sources_profiled": 1 }))
        }));
    let srv = MockServer::spawn(app).await;

    let vault_args = VaultCliArgs {
        json: true,
        url: Some(srv.url.clone()),
        token: Some("tok".to_owned()),
        port: None,
        connect_only: true,
        no_color: true,
        ascii: true,
        command: VaultCommand::Sources,
    };
    assert_eq!(
        sovereign::vault_cli::run_vault_cli(&env.cfg, vault_args).await,
        CliExit::Ok.to_exit_code()
    );

    let discovery_args = DiscoveryCliArgs {
        json: false,
        url: Some(srv.url.clone()),
        token: Some("tok".to_owned()),
        port: None,
        connect_only: true,
        no_color: true,
        ascii: true,
        command: DiscoveryCommand::Status,
    };
    assert_eq!(
        sovereign::vault_cli::run_discovery_cli(&env.cfg, discovery_args).await,
        CliExit::Ok.to_exit_code()
    );
}

#[tokio::test]
async fn run_vault_cli_unreachable_daemon_exits_usage() {
    let env = TempEnv::new("unreachable");
    let port = unused_port().await;
    let args = VaultCliArgs {
        json: true,
        url: Some(format!("http://127.0.0.1:{port}")),
        token: Some("tok".to_owned()),
        port: None,
        connect_only: true,
        no_color: true,
        ascii: true,
        command: VaultCommand::Sources,
    };
    assert_eq!(
        sovereign::vault_cli::run_vault_cli(&env.cfg, args).await,
        CliExit::Usage.to_exit_code()
    );
}
