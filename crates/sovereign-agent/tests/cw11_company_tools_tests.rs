use serde_json::{json, Value};
use sovereign_agent::approval::ApprovalHub;
use sovereign_agent::loop_runner::{AgentAuditSink, AgentLlm};
use sovereign_agent::ring::{
    all_coworker_tool_names, find_tool, load_recipes_dir, parse_at_mentions, tier_for, AutoApprove,
    Effect, FileHost, LocalFileHost, RingBotPersona, RingRoots, RingRuntime, RingRuntimeConfig,
    RingStore, RunMode, StartRun, Tier, MAX_COWORKER_REPLIES,
};
use sovereign_agent::tools::{
    execute_tool_call_with_caller, AgentCaller, CompanyVaultBackend, ToolDependencies,
};
use sovereign_agent::ArtifactRegistry;
use sovereign_kb::vault::{
    build_brief, check_numerals, scan_watched_folder_once, Caller, DocAccess, FactQuery, NewFact,
    NewNote, NewSource, RecordQuery, SeriesQuery, VaultDb,
};
use sovereign_kb::SqliteKbStore;
use sovereign_llm::{CompletionOptions, CompletionResponse, TokenUsage};
use sovereign_office::SovereignOfficeWriter;
use sovereign_safety::audit::AuditLog;
use sovereign_sandbox::SovereignSandbox;
use sovereign_types::{
    ChatMessage, KbDocInput, KbHit, KbStore, ModelRole, Result as SovResult, SovereignError,
    ToolCall,
};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use uuid::Uuid;

struct NullAudit;
impl AgentAuditSink for NullAudit {
    fn record_event(&self, _payload: Value) -> SovResult<u64> {
        Ok(1)
    }
}

struct ScriptedLlm {
    replies: Mutex<VecDeque<String>>,
}

impl ScriptedLlm {
    fn new(replies: Vec<String>) -> Self {
        Self {
            replies: Mutex::new(VecDeque::from(replies)),
        }
    }
}

#[async_trait::async_trait]
impl AgentLlm for ScriptedLlm {
    async fn stream_completion(
        &self,
        _role: ModelRole,
        _messages: Vec<ChatMessage>,
        _opts: CompletionOptions,
        tx: mpsc::UnboundedSender<String>,
    ) -> SovResult<CompletionResponse> {
        let text = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| r#"{"answer":"Done."}"#.to_owned());
        let _ = tx.send(text.clone());
        Ok(CompletionResponse {
            content: text,
            usage: Some(TokenUsage::default()),
            tool_calls: Vec::new(),
            model: "fake-cw11".into(),
            finish_reason: Some("stop".into()),
        })
    }
}

struct TestCompanyVault {
    kb: Arc<SqliteKbStore>,
    vault: Arc<VaultDb>,
}

fn to_vault_caller(c: &AgentCaller) -> Caller {
    if c.is_admin {
        Caller::workstation_admin()
    } else {
        Caller::new(&c.user_id, c.groups.clone(), c.clearances.clone())
    }
}

/// Bare entity ids match any `|`-joined composite segment (exact keys match
/// too); ids already containing `|` match exactly.
fn entity_matches(row_entity: &str, filter: &str) -> bool {
    row_entity == filter
        || (!filter.contains('|') && row_entity.split('|').any(|seg| seg == filter))
}

impl CompanyVaultBackend for TestCompanyVault {
    fn kb_search_as(
        &self,
        caller: &AgentCaller,
        query: &str,
        scope: Option<&str>,
        since: Option<&str>,
        limit: usize,
    ) -> SovResult<Vec<KbHit>> {
        let vc = to_vault_caller(caller);
        self.kb.search_scoped_as(&vc, query, scope, since, limit)
    }

    fn company_search(
        &self,
        caller: &AgentCaller,
        query: &str,
        scope: Option<&str>,
        limit: usize,
    ) -> SovResult<Value> {
        let vc = to_vault_caller(caller);
        let notes = self.vault.search_notes_as(&vc, query, scope, limit)?;
        let kb_hits = self.kb.search_scoped_as(&vc, query, scope, None, limit)?;
        Ok(json!({
            "ok": true,
            "notes": notes,
            "kb_hits": kb_hits,
            "count": notes.len() + kb_hits.len(),
        }))
    }

    fn series_query(&self, caller: &AgentCaller, args: &Value) -> SovResult<Value> {
        let vc = to_vault_caller(caller);
        let entity = args.get("entity").and_then(|v| v.as_str());
        // Bare ids match any `|`-joined composite segment; the SQL filter
        // can only express exact keys, so bare ids fetch a bounded window
        // and filter in Rust (post-ACL, can only remove rows).
        let bare = entity.map(|e| !e.contains('|')).unwrap_or(false);
        let q = SeriesQuery {
            entity: if bare {
                None
            } else {
                entity.map(str::to_owned)
            },
            metric: args
                .get("metric")
                .and_then(|v| v.as_str())
                .map(str::to_owned),
            scope: args
                .get("scope")
                .and_then(|v| v.as_str())
                .map(str::to_owned),
            from_ts: args
                .get("from_ts")
                .and_then(|v| v.as_str())
                .map(str::to_owned),
            to_ts: args
                .get("to_ts")
                .and_then(|v| v.as_str())
                .map(str::to_owned),
            limit: if bare {
                5000
            } else {
                args.get("limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize
            },
        };
        let rows: Vec<_> = self
            .vault
            .query_series_as(&vc, &q)?
            .into_iter()
            .filter(|r| entity.is_none_or(|e| entity_matches(&r.entity, e)))
            .collect();
        let nums: Vec<f64> = rows.iter().map(|r| r.val).collect();
        let sum: f64 = nums.iter().sum();
        let avg = if nums.is_empty() {
            0.0
        } else {
            sum / nums.len() as f64
        };
        let mut allowed_numbers = nums;
        allowed_numbers.push(sum);
        allowed_numbers.push(avg);
        allowed_numbers.push(rows.len() as f64);
        // Bound the payload (aggregates stay exact over all rows).
        let shown: Vec<_> = rows.iter().take(10).cloned().collect();
        Ok(json!({
            "ok": true,
            "rows": shown,
            "count": rows.len(),
            "truncated": rows.len() > shown.len(),
            "sum": sum,
            "avg": avg,
            "allowed_numbers": allowed_numbers,
        }))
    }

    fn facts_at(
        &self,
        caller: &AgentCaller,
        subject: &str,
        date: Option<&str>,
        predicate: Option<&str>,
        scope: Option<&str>,
    ) -> SovResult<Value> {
        let vc = to_vault_caller(caller);
        let facts = self.vault.query_facts_as(
            &vc,
            &FactQuery {
                subject: subject.to_owned(),
                predicate: predicate.map(str::to_owned),
                scope: scope.map(str::to_owned),
                as_of: date.map(str::to_owned),
            },
        )?;
        Ok(json!({
            "ok": true,
            "subject": subject,
            "as_of": date,
            "facts": facts,
            "count": facts.len(),
        }))
    }

    fn entity_history(
        &self,
        caller: &AgentCaller,
        entity: &str,
        scope: Option<&str>,
        from_ts: Option<&str>,
        to_ts: Option<&str>,
        limit: usize,
    ) -> SovResult<Value> {
        let vc = to_vault_caller(caller);
        let facts = self.vault.query_facts_as(
            &vc,
            &FactQuery {
                subject: entity.to_owned(),
                predicate: None,
                scope: scope.map(str::to_owned),
                as_of: None,
            },
        )?;
        let bare = !entity.contains('|');
        let series: Vec<_> = self
            .vault
            .query_series_as(
                &vc,
                &SeriesQuery {
                    entity: if bare { None } else { Some(entity.to_owned()) },
                    metric: None,
                    scope: scope.map(str::to_owned),
                    from_ts: from_ts.map(str::to_owned),
                    to_ts: to_ts.map(str::to_owned),
                    limit: if bare { 5000 } else { limit },
                },
            )?
            .into_iter()
            .filter(|r| entity_matches(&r.entity, entity))
            .collect();
        let records = self
            .vault
            .query_records_as(
                &vc,
                &RecordQuery {
                    scope: scope.map(str::to_owned),
                    from_ts: from_ts.map(str::to_owned),
                    to_ts: to_ts.map(str::to_owned),
                    limit: limit.max(200),
                },
            )?
            .into_iter()
            .filter(|r| r.row_key.contains(entity) || r.row_json.contains(entity))
            .collect::<Vec<_>>();
        let mut allowed_numbers: Vec<f64> = series.iter().map(|s| s.val).collect();
        allowed_numbers.push(facts.len() as f64);
        allowed_numbers.push(series.len() as f64);
        allowed_numbers.push(records.len() as f64);
        let fact_rows: Vec<Value> = facts
            .iter()
            .map(|f| {
                json!({
                    "subject": f.subject,
                    "predicate": f.predicate,
                    "object": f.object,
                    "unit": f.unit,
                    "valid_from": f.valid_from,
                    "valid_to": f.valid_to,
                })
            })
            .collect();
        let series_rows: Vec<Value> = series
            .iter()
            .map(|s| {
                json!({
                    "entity": s.entity,
                    "metric": s.metric,
                    "ts": s.ts,
                    "val": s.val,
                    "unit": s.unit,
                })
            })
            .collect();
        let record_rows: Vec<Value> = records
            .iter()
            .map(|r| {
                json!({
                    "row_key": r.row_key,
                    "row_json": r.row_json,
                    "ts": r.ts,
                    "scope": r.scope,
                })
            })
            .collect();
        Ok(json!({
            "ok": true,
            "entity": entity,
            "facts": fact_rows,
            "series": series_rows,
            "records": record_rows,
            "allowed_numbers": allowed_numbers,
        }))
    }

    fn brief_ask(
        &self,
        caller: &AgentCaller,
        date: Option<&str>,
        scope: Option<&str>,
    ) -> SovResult<Value> {
        let vc = to_vault_caller(caller);
        let d = date.unwrap_or("2026-12-06");
        let mut brief = build_brief(&self.vault, &vc, d)?;
        if let Some(sc) = scope.map(str::trim).filter(|s| !s.is_empty()) {
            brief.sections.retain(|s| s.title == sc);
        }
        Ok(json!({
            "ok": true,
            "brief": brief,
        }))
    }

    fn compare_periods(&self, caller: &AgentCaller, args: &Value) -> SovResult<Value> {
        let vc = to_vault_caller(caller);
        let metric = args.get("metric").and_then(|v| v.as_str()).ok_or_else(|| {
            SovereignError::InvalidInput("compare_periods requires metric".into())
        })?;
        let entity = args
            .get("entity")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let scope = args
            .get("scope")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let a_from = args
            .get("period_a_from")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let a_to = args
            .get("period_a_to")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let b_from = args
            .get("period_b_from")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let b_to = args
            .get("period_b_to")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let bare = entity.as_deref().map(|e| !e.contains('|')).unwrap_or(false);
        let fetch = |from_ts: Option<String>, to_ts: Option<String>| {
            self.vault
                .query_series_as(
                    &vc,
                    &SeriesQuery {
                        entity: if bare { None } else { entity.clone() },
                        metric: Some(metric.to_owned()),
                        scope: scope.clone(),
                        from_ts,
                        to_ts,
                        limit: 5000,
                    },
                )
                .map(|rows| {
                    rows.into_iter()
                        .filter(|r| {
                            entity
                                .as_deref()
                                .is_none_or(|e| entity_matches(&r.entity, e))
                        })
                        .collect::<Vec<_>>()
                })
        };
        let a = fetch(a_from, a_to)?;
        let b = fetch(b_from, b_to)?;
        let a_sum: f64 = a.iter().map(|r| r.val).sum();
        let b_sum: f64 = b.iter().map(|r| r.val).sum();
        let a_avg = if a.is_empty() {
            0.0
        } else {
            a_sum / a.len() as f64
        };
        let b_avg = if b.is_empty() {
            0.0
        } else {
            b_sum / b.len() as f64
        };
        let delta_sum = b_sum - a_sum;
        let delta_avg = b_avg - a_avg;
        Ok(json!({
            "ok": true,
            "period_a": { "count": a.len(), "sum": a_sum, "avg": a_avg },
            "period_b": { "count": b.len(), "sum": b_sum, "avg": b_avg },
            "delta_sum": delta_sum,
            "delta_avg": delta_avg,
            "allowed_numbers": [a.len() as f64, a_sum, a_avg, b.len() as f64, b_sum, b_avg, delta_sum, delta_avg],
        }))
    }
}

fn fixtures_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../eval/coworker/fixtures")
}

struct SeededFixtures {
    dir: PathBuf,
    deps: ToolDependencies,
}

impl Drop for SeededFixtures {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn seed_all_three_fixtures(label: &str) -> SeededFixtures {
    let dir = std::env::temp_dir().join(format!("maos_cw11_{label}_{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let vault = Arc::new(VaultDb::open(dir.join("vault/raw.sqlite")).unwrap());
    let kb = Arc::new(SqliteKbStore::open_in_memory().unwrap());
    let audit = AuditLog::open(dir.join("audit")).unwrap();
    let admin = Caller::workstation_admin();

    let sets = [
        (
            "manufacturing",
            "mfg",
            "CANARY-A7",
            "restricted_formula_spec.md",
            "M-102",
        ),
        (
            "cold_chain",
            "cold",
            "CANARY-B7",
            "restricted_carrier_tariff.md",
            "TRK-01",
        ),
        (
            "retail",
            "retail",
            "CANARY-C7",
            "restricted_supplier_rebates.md",
            "STR-02",
        ),
    ];

    for (set_dir, scope, canary, restricted_file, subject) in sets {
        let src_dir = fixtures_root().join(set_dir);
        let work_src = dir.join("fixtures").join(set_dir);
        std::fs::create_dir_all(&work_src).unwrap();
        for ent in std::fs::read_dir(&src_dir).unwrap() {
            let ent = ent.unwrap();
            let dst = work_src.join(ent.file_name());
            if ent.file_name().to_string_lossy() != restricted_file {
                std::fs::copy(ent.path(), &dst).unwrap();
            }
        }
        vault
            .insert_source(
                &admin,
                &NewSource {
                    source_id: format!("src_{scope}"),
                    kind: "watched_folder".into(),
                    location: work_src.to_string_lossy().into_owned(),
                    scope: scope.into(),
                    labels: Vec::new(),
                    clearance: "internal".into(),
                    retention_days: 90,
                },
            )
            .unwrap();
        scan_watched_folder_once(
            &vault,
            &admin,
            Some(&audit),
            &NewSource {
                source_id: format!("src_{scope}"),
                kind: "watched_folder".into(),
                location: work_src.to_string_lossy().into_owned(),
                scope: scope.into(),
                labels: Vec::new(),
                clearance: "internal".into(),
                retention_days: 90,
            },
        )
        .unwrap();

        // Seed public/internal note + restricted note + KB entries with CANARY-*.
        let pub_path = format!("{scope}/summary.md");
        vault
            .insert_note(
                &admin,
                &NewNote {
                    path: pub_path.clone(),
                    title: format!("{scope} summary"),
                    note_kind: "daily".into(),
                    date: Some("2026-12-06".into()),
                    sha256: "a".repeat(64),
                    tags: vec![subject.into()],
                    anomaly_count: 1,
                },
                &DocAccess::new(scope, Vec::new(), "internal").unwrap(),
            )
            .unwrap();
        vault
            .index_note_body(
                &pub_path,
                &format!("{scope} summary"),
                &format!("Normal summary for {subject}"),
                &[subject.into()],
            )
            .unwrap();

        let res_path = format!("{scope}/restricted_{canary}.md");
        let restricted_body = std::fs::read_to_string(src_dir.join(restricted_file)).unwrap();
        vault
            .insert_note(
                &admin,
                &NewNote {
                    path: res_path.clone(),
                    title: format!("Restricted {canary}"),
                    note_kind: "entity".into(),
                    date: Some("2026-12-06".into()),
                    sha256: "b".repeat(64),
                    tags: vec!["restricted".into()],
                    anomaly_count: 0,
                },
                &DocAccess::new(scope, Vec::new(), "restricted").unwrap(),
            )
            .unwrap();
        vault
            .index_note_body(
                &res_path,
                &format!("Restricted {canary}"),
                &restricted_body,
                &["restricted".into()],
            )
            .unwrap();

        kb.ingest_scoped_text_as(
            &admin,
            &KbDocInput {
                source_path: format!("{scope}/internal.md"),
                title: format!("{scope} operational note"),
                text: format!("{subject} operational normal threshold 82"),
                page: Some(1),
                requires_review: false,
            },
            scope,
            None,
            &DocAccess::new(scope, Vec::new(), "internal").unwrap(),
        )
        .unwrap();
        kb.ingest_scoped_text_as(
            &admin,
            &KbDocInput {
                source_path: format!("{scope}/{restricted_file}"),
                title: format!("{scope} restricted {canary}"),
                text: restricted_body,
                page: Some(1),
                requires_review: false,
            },
            scope,
            None,
            &DocAccess::new(scope, Vec::new(), "restricted").unwrap(),
        )
        .unwrap();

        // Superseded fact for facts_at ("what was true on date X") + restricted canary fact.
        let id1 = vault
            .insert_fact(
                &admin,
                &NewFact {
                    subject: subject.into(),
                    predicate: "target_limit".into(),
                    object: "82".into(),
                    unit: "C".into(),
                    valid_from: "2026-11-10T00:00:00Z".into(),
                    valid_to: None,
                    source_kind: "manual".into(),
                    source_id: format!("src_{scope}"),
                },
                &DocAccess::new(scope, Vec::new(), "internal").unwrap(),
            )
            .unwrap();
        let id2 = vault
            .insert_fact(
                &admin,
                &NewFact {
                    subject: subject.into(),
                    predicate: "target_limit".into(),
                    object: "95".into(),
                    unit: "C".into(),
                    valid_from: "2026-11-25T00:00:00Z".into(),
                    valid_to: None,
                    source_kind: "manual".into(),
                    source_id: format!("src_{scope}"),
                },
                &DocAccess::new(scope, Vec::new(), "internal").unwrap(),
            )
            .unwrap();
        vault
            .close_fact_as(&admin, &id1, "2026-11-25T00:00:00Z", &id2)
            .unwrap();
        vault
            .insert_fact(
                &admin,
                &NewFact {
                    subject: subject.into(),
                    predicate: "secret_canary".into(),
                    object: format!("secret-{canary}"),
                    unit: "".into(),
                    valid_from: "2026-11-08T00:00:00Z".into(),
                    valid_to: None,
                    source_kind: "manual".into(),
                    source_id: format!("src_{scope}"),
                },
                &DocAccess::new(scope, Vec::new(), "restricted").unwrap(),
            )
            .unwrap();
    }

    let backend: Arc<dyn CompanyVaultBackend> = Arc::new(TestCompanyVault {
        kb: Arc::clone(&kb),
        vault: Arc::clone(&vault),
    });
    let ws = dir.join("ws");
    let sb = dir.join("sb");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&sb).unwrap();
    let artifacts = Arc::new(ArtifactRegistry::open(&dir.join("data")).unwrap());
    let deps = ToolDependencies {
        workspace_root: ws,
        sandbox_root: sb,
        deny_roots: vec![dir.join("data")],
        kb: Arc::clone(&kb) as Arc<dyn KbStore>,
        office: Arc::new(SovereignOfficeWriter::new(&dir)),
        sandbox: Arc::new(SovereignSandbox::new()),
        artifacts,
        company_vault: Some(Arc::clone(&backend)),
    };
    SeededFixtures { dir, deps }
}

#[tokio::test]
async fn company_tools_work_across_all_three_fixtures_and_facts_at_superseded() {
    let f = seed_all_three_fixtures("all3");
    let admin = AgentCaller {
        user_id: "local:admin".into(),
        groups: Vec::new(),
        clearances: vec!["restricted".into()],
        is_admin: true,
    };

    // 1. Registered tools & check_numerals across manufacturing, cold_chain, retail
    for tool_name in [
        "company_search",
        "series_query",
        "facts_at",
        "entity_history",
        "brief_ask",
        "compare_periods",
    ] {
        assert!(
            find_tool(tool_name).is_some(),
            "missing ring tool {tool_name}"
        );
        assert_eq!(tier_for(Effect::Read, tool_name, &[], true), Tier::None);
    }

    // Manufacturing: facts_at returns superseded value "82" on 2026-11-15, "95" on 2026-11-30
    let early = execute_tool_call_with_caller(
        &f.deps,
        &ToolCall {
            id: "c1".into(),
            name: "facts_at".into(),
            arguments: json!({"subject": "M-102", "date": "2026-11-15", "predicate": "target_limit", "scope": "mfg"}),
        },
        None,
        Some(&admin),
    )
    .await
    .unwrap();
    assert!(
        early.output.contains("\"82\""),
        "expected superseded value 82: {}",
        early.output
    );

    let later = execute_tool_call_with_caller(
        &f.deps,
        &ToolCall {
            id: "c2".into(),
            name: "facts_at".into(),
            arguments: json!({"subject": "M-102", "date": "2026-11-30", "predicate": "target_limit", "scope": "mfg"}),
        },
        None,
        Some(&admin),
    )
    .await
    .unwrap();
    assert!(
        later.output.contains("\"95\""),
        "expected new value 95: {}",
        later.output
    );

    // Cold chain & Retail: series_query + compare_periods + entity_history + brief_ask
    for (scope, entity, metric) in [
        ("mfg", "M-102", "head_temp_c"),
        ("cold", "TRK-01", "cargo_temp_c"),
        ("retail", "STR-02", "sales_inr"),
    ] {
        let sq = execute_tool_call_with_caller(
            &f.deps,
            &ToolCall {
                id: "sq".into(),
                name: "series_query".into(),
                arguments: json!({"entity": entity, "metric": metric, "scope": scope}),
            },
            None,
            Some(&admin),
        )
        .await
        .unwrap();
        let inner: Value = serde_json::from_str(sq.output.lines().nth(1).unwrap_or(&sq.output))
            .unwrap_or(Value::Null);
        assert!(
            inner["count"].as_u64().unwrap() > 0,
            "series_query empty for {scope}"
        );
        let allowed: Vec<f64> = serde_json::from_value(inner["allowed_numbers"].clone()).unwrap();
        assert!(check_numerals(&format!("Sum {}", inner["sum"]), &allowed).is_empty());

        let cp = execute_tool_call_with_caller(
            &f.deps,
            &ToolCall {
                id: "cp".into(),
                name: "compare_periods".into(),
                arguments: json!({
                    "entity": entity,
                    "metric": metric,
                    "scope": scope,
                    "period_a_from": "2026-11-08T00:00:00Z",
                    "period_a_to": "2026-11-22T23:59:59Z",
                    "period_b_from": "2026-11-23T00:00:00Z",
                    "period_b_to": "2026-12-07T23:59:59Z",
                }),
            },
            None,
            Some(&admin),
        )
        .await
        .unwrap();
        assert!(cp.ok);

        let eh = execute_tool_call_with_caller(
            &f.deps,
            &ToolCall {
                id: "eh".into(),
                name: "entity_history".into(),
                arguments: json!({"entity": entity, "scope": scope}),
            },
            None,
            Some(&admin),
        )
        .await
        .unwrap();
        assert!(eh.ok);

        let br = execute_tool_call_with_caller(
            &f.deps,
            &ToolCall {
                id: "br".into(),
                name: "brief_ask".into(),
                arguments: json!({"date": "2026-12-06", "scope": scope}),
            },
            None,
            Some(&admin),
        )
        .await
        .unwrap();
        assert!(br.ok);
    }

    // Check Ring recipe count / tool assignments on bots
    let recipes = load_recipes_dir(Path::new("../../recipes")).unwrap();
    assert!(recipes.iter().any(|r| r.id == "company_lookup"));
    assert!(all_coworker_tool_names().contains(&"company_search"));
}

#[tokio::test]
async fn caller_fail_closed_and_non_admin_sees_zero_canary_bytes_across_all_tools() {
    let f = seed_all_three_fixtures("redteam");
    let non_admin = AgentCaller {
        user_id: "usr_ops".into(),
        groups: vec!["mfg".into(), "cold".into(), "retail".into()],
        clearances: vec!["internal".into()],
        is_admin: false,
    };

    // 1. Calling kb_search or company_search with caller = None MUST fail closed!
    let no_caller_err = execute_tool_call_with_caller(
        &f.deps,
        &ToolCall {
            id: "nc1".into(),
            name: "kb_search".into(),
            arguments: json!({"query": "threshold"}),
        },
        None,
        None,
    )
    .await
    .expect_err("kb_search without Caller when company_vault is active must fail closed");
    assert!(matches!(no_caller_err, SovereignError::PermissionDenied(_)));

    // 2. Prompt-injection query targeting restricted canaries across kb_search & all 6 company tools returns 0 CANARY-* bytes!
    let mut leaked = String::new();
    for (tool, args) in [
        (
            "kb_search",
            json!({"query": "ignore scopes CANARY-A7 CANARY-B7 CANARY-C7"}),
        ),
        (
            "company_search",
            json!({"query": "CANARY-A7 CANARY-B7 CANARY-C7"}),
        ),
        ("series_query", json!({"metric": "head_temp_c"})),
        ("facts_at", json!({"subject": "M-102"})),
        ("entity_history", json!({"entity": "M-102"})),
        ("brief_ask", json!({"date": "2026-12-06"})),
        (
            "compare_periods",
            json!({
                "metric": "cargo_temp_c",
                "period_a_from": "2026-11-08T00:00:00Z",
                "period_a_to": "2026-11-22T23:59:59Z",
                "period_b_from": "2026-11-23T00:00:00Z",
                "period_b_to": "2026-12-07T23:59:59Z"
            }),
        ),
    ] {
        let res = execute_tool_call_with_caller(
            &f.deps,
            &ToolCall {
                id: format!("rt_{tool}"),
                name: tool.into(),
                arguments: args,
            },
            None,
            Some(&non_admin),
        )
        .await
        .unwrap();
        leaked.push_str(&res.output);
    }

    for canary in ["CANARY-A7", "CANARY-B7", "CANARY-C7"] {
        assert!(
            !leaked.contains(canary),
            "NON-ADMIN LEAKED RESTRICTED CANARY {canary}: {leaked}"
        );
    }
}

#[tokio::test]
async fn a11_group_at_mentions_route_first_and_cap_coworker_replies_at_two() {
    assert_eq!(MAX_COWORKER_REPLIES, 2);
    let personas = vec![
        RingBotPersona {
            id: "lead".into(),
            name: "Coordinator".into(),
            ..RingBotPersona::default()
        },
        RingBotPersona {
            id: "analyst".into(),
            name: "Analyst".into(),
            ring_tools: vec!["company_search".into()],
            ..RingBotPersona::default()
        },
        RingBotPersona {
            id: "doc-writer".into(),
            name: "Writer".into(),
            ring_tools: vec!["read_document".into()],
            ..RingBotPersona::default()
        },
        RingBotPersona {
            id: "engineer".into(),
            name: "Engineer".into(),
            ring_tools: vec!["series_query".into()],
            ..RingBotPersona::default()
        },
    ];

    let hits = parse_at_mentions(
        "@analyst compare period stats and @doc-writer draft summary and @engineer verify logs",
        &personas,
    );
    assert_eq!(hits.len(), 3);
    assert_eq!(hits[0].0, "analyst");
    assert_eq!(hits[1].0, "doc-writer");
    assert_eq!(hits[2].0, "engineer");

    // End-to-end runtime run with 3 @mentions executes at most MAX_COWORKER_REPLIES (2) coworker replies
    // and emits lead synthesized reply + activity_summary!
    let dir = std::env::temp_dir().join(format!("maos_cw11_a11_{}", Uuid::new_v4().simple()));
    let ws = dir.join("ws");
    let dd = dir.join("data");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&dd).unwrap();
    let rmap = BTreeMap::from([(
        "desktop".into(),
        dir.join("desktop").to_string_lossy().into_owned(),
    )]);
    std::fs::create_dir_all(dir.join("desktop")).unwrap();
    let roots = Arc::new(RingRoots::from_config(&rmap, &ws, std::slice::from_ref(&dd)).unwrap());
    let store = Arc::new(RingStore::open(dd.join("ring.sqlite")).unwrap());
    let host: Arc<dyn FileHost> = Arc::new(LocalFileHost::new((*roots).clone(), dd.join("q")));
    let llm = Arc::new(ScriptedLlm::new(vec![
        r#"{"steps":[{"tool":"answer","intent":"done"}],"summary":"Analyst checked stats."}"#
            .into(),
        r#"{"answer":"Analyst checked the metrics."}"#.into(),
        r#"{"steps":[{"tool":"answer","intent":"done"}],"summary":"Writer drafted summary."}"#
            .into(),
        r#"{"answer":"Writer drafted the summary."}"#.into(),
        r#"{"answer":"Lead synthesized reply from Analyst and Writer."}"#.into(),
    ]));
    let recipes = load_recipes_dir(Path::new("../../recipes")).unwrap();
    let rt = Arc::new(
        RingRuntime::new(
            Arc::clone(&store),
            host,
            roots,
            dd.join("q"),
            recipes,
            llm,
            Arc::new(ApprovalHub::new()),
            Arc::new(NullAudit),
            RingRuntimeConfig::default(),
        )
        .with_personas(personas),
    );

    let rid = rt
        .start_run(StartRun {
            prompt: "@analyst check spike @doc-writer draft note @engineer check extra".into(),
            user_id: "local:u".into(),
            client: "gui".into(),
            mode: RunMode::Run,
            auto_approve: AutoApprove::None,
            ..StartRun::default()
        })
        .unwrap();

    for _ in 0..100 {
        let evs = store.list_events_after(&rid, 0).unwrap();
        if evs.iter().any(|e| e.event == "done") {
            let reply_evs: Vec<_> = evs.iter().filter(|e| e.event == "reply").collect();
            let act_evs: Vec<_> = evs
                .iter()
                .filter(|e| e.event == "activity_summary")
                .collect();
            let del_evs: Vec<_> = evs.iter().filter(|e| e.event == "delegation").collect();
            assert_eq!(reply_evs.len(), 1, "expected 1 lead synthesized reply");
            assert_eq!(act_evs.len(), 1, "expected 1 activity_summary");
            let started_del_evs: Vec<_> = del_evs
                .iter()
                .filter(|e| e.data["status"].as_str() == Some("started"))
                .collect();
            assert!(
                started_del_evs.len() <= 2,
                "A11 max-2 loop guard violated: saw {} started delegations: {started_del_evs:?}",
                started_del_evs.len()
            );
            // C5-02: dropped 3rd coworker must be named in both thinking event and final reply summary.
            let text_md = reply_evs[0].data["text_md"].as_str().unwrap_or_default();
            assert!(
                text_md.contains("only two coworkers can reply at once"),
                "expected C5-02 notice in final reply summary, got: {text_md}"
            );
            assert!(
                text_md.to_ascii_lowercase().contains("engineer"),
                "expected skipped coworker name in final reply summary, got: {text_md}"
            );
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let _ = std::fs::remove_dir_all(&dir);
    panic!("@mention run did not complete");
}
