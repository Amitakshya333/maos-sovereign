use async_trait::async_trait;
use serde_json::{json, Value};
use sovereign_agent::ring::persona::{
    build_cache_stable_system_prompt, fill_role_template, RoleTemplateGlossary, AVATAR_GLYPHS,
    D4_AVATAR_PALETTE,
};
use sovereign_agent::ring::{
    load_recipes_dir, upsert_memory, AutoApprove, DocExtractor, ExtractFuture, ExtractedText,
    LocalFileHost, MailCaller, MailFuture, MailPolicyConfig, MailTransport, OutgoingMail, Recipe,
    RingBotPersona, RingEvent, RingResult, RingRoots, RingRuntime, RingRuntimeConfig, RingStore,
    StartRun,
};
use sovereign_agent::{AgentAuditSink, AgentLlm, ApprovalHub};
use sovereign_llm::{CompletionOptions, CompletionResponse};
use sovereign_types::{ChatMessage, ChatRole, ModelRole, Result as SovResult, SovereignError};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use uuid::Uuid;

struct TestEnv {
    root: PathBuf,
    desktop: PathBuf,
    downloads: PathBuf,
    documents: PathBuf,
    workspace: PathBuf,
    data_dir: PathBuf,
    quarantine: PathBuf,
}

impl TestEnv {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("maos_cw02_{name}_{}", Uuid::new_v4().simple()));
        let desktop = root.join("desktop");
        let downloads = root.join("downloads");
        let documents = root.join("documents");
        let workspace = root.join("workspace");
        let data_dir = root.join("data");
        let quarantine = data_dir.join("ring").join("quarantine");
        for d in [&desktop, &downloads, &documents, &workspace, &quarantine] {
            fs::create_dir_all(d).unwrap();
        }
        Self {
            root,
            desktop,
            downloads,
            documents,
            workspace,
            data_dir,
            quarantine,
        }
    }

    fn roots(&self) -> RingRoots {
        let mut map = BTreeMap::new();
        map.insert(
            "desktop".into(),
            self.desktop.to_string_lossy().into_owned(),
        );
        map.insert(
            "downloads".into(),
            self.downloads.to_string_lossy().into_owned(),
        );
        map.insert(
            "documents".into(),
            self.documents.to_string_lossy().into_owned(),
        );
        RingRoots::from_config(&map, &self.workspace, std::slice::from_ref(&self.data_dir)).unwrap()
    }

    fn host(&self) -> Arc<LocalFileHost> {
        Arc::new(LocalFileHost::new(self.roots(), self.quarantine.clone()))
    }

    fn store(&self) -> Arc<RingStore> {
        Arc::new(RingStore::open(self.data_dir.join("ring").join("ring.sqlite")).unwrap())
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[derive(Default)]
struct MemAuditSink {
    events: Mutex<Vec<Value>>,
}

impl AgentAuditSink for MemAuditSink {
    fn record_event(&self, payload: Value) -> SovResult<u64> {
        let mut g = self.events.lock().unwrap();
        g.push(payload);
        Ok(g.len() as u64)
    }
}

struct CapturingLlm {
    outputs: Mutex<VecDeque<String>>,
    requests: Mutex<Vec<(bool, Vec<ChatMessage>)>>,
}

impl CapturingLlm {
    fn new(outputs: Vec<String>) -> Self {
        Self {
            outputs: Mutex::new(VecDeque::from(outputs)),
            requests: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl AgentLlm for CapturingLlm {
    async fn stream_completion(
        &self,
        _role: ModelRole,
        messages: Vec<ChatMessage>,
        opts: CompletionOptions,
        delta_tx: mpsc::UnboundedSender<String>,
    ) -> SovResult<CompletionResponse> {
        self.requests
            .lock()
            .unwrap()
            .push((opts.json_schema.is_none(), messages));
        let content =
            self.outputs.lock().unwrap().pop_front().ok_or_else(|| {
                SovereignError::Internal("capturing llm outputs exhausted".into())
            })?;
        let _ = delta_tx.send(content.clone());
        Ok(CompletionResponse {
            content,
            tool_calls: Vec::new(),
            model: "test-7b".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        })
    }
}

struct StubTextExtractor;

impl DocExtractor for StubTextExtractor {
    fn extract<'a>(&'a self, bytes: Vec<u8>, name: &'a str) -> ExtractFuture<'a, ExtractedText> {
        Box::pin(async move {
            Ok(ExtractedText {
                pages: vec![String::from_utf8_lossy(&bytes).into_owned()],
                kind: if name.ends_with(".pdf") { "pdf" } else { "txt" }.to_owned(),
                truncated: false,
                requires_review: false,
                tables: Vec::new(),
            })
        })
    }
}

fn load_shipped_recipes() -> Vec<Recipe> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("recipes");
    load_recipes_dir(&dir).unwrap()
}

fn req(prompt: &str, thread_id: Option<String>, auto_approve: AutoApprove) -> StartRun {
    StartRun {
        prompt: prompt.to_owned(),
        mode: sovereign_agent::ring::RunMode::Run,
        auto_approve,
        user_id: "local:test".to_owned(),
        client: "gui".to_owned(),
        thread_id,
        ..StartRun::default()
    }
}

struct StubMailTransport;

impl MailTransport for StubMailTransport {
    fn smtp_host(&self) -> &str {
        "127.0.0.1"
    }
    fn check_credentials(&self, _caller: &MailCaller) -> RingResult<()> {
        Ok(())
    }
    fn send<'a>(&'a self, _caller: &'a MailCaller, _msg: &'a OutgoingMail) -> MailFuture<'a, String> {
        Box::pin(async move { Ok("<stub@company.local>".to_owned()) })
    }
}

async fn collect_events(
    rt: &Arc<RingRuntime>,
    run_id: &str,
    approvals: Option<&Arc<ApprovalHub>>,
) -> Vec<RingEvent> {
    let mut rx = rt.subscribe(run_id, 0).unwrap();
    let mut out = Vec::new();
    while let Some(ev) = rx.recv().await {
        if ev.event == "approval_required" {
            if let (Some(hub), Some(aid)) = (approvals, ev.data["id"].as_str()) {
                let _ = hub.resolve(aid, true);
            }
        }
        let terminal = ev.event == "done" || ev.event == "error";
        out.push(ev);
        if terminal {
            break;
        }
    }
    out
}

#[tokio::test]
async fn cw02_sse_events_emitted_before_done_for_every_recipe() {
    let recipes = load_shipped_recipes();

    // 1. doc_summary -> reply (with citations), activity_summary, thread_files before done
    {
        let env = TestEnv::new("events_doc");
        fs::write(env.downloads.join("notes_q4.txt"), b"Revenue was 420.00.").unwrap();
        let llm = Arc::new(CapturingLlm::new(vec![
            json!({ "source": { "root": "downloads", "rel": "" } }).to_string(),
            json!({ "name_filter": "notes_q4.txt" }).to_string(),
            json!({ "file": "f1" }).to_string(),
            "Revenue was 420.00 per notes_q4.txt.".to_owned(),
        ]));
        let rt = Arc::new(
            RingRuntime::new(
                env.store(),
                env.host(),
                Arc::new(env.roots()),
                env.quarantine.clone(),
                recipes.clone(),
                llm,
                Arc::new(ApprovalHub::new()),
                Arc::new(MemAuditSink::default()),
                RingRuntimeConfig::default(),
            )
            .with_extractor(Arc::new(StubTextExtractor)),
        );
        let rid = rt
            .start_run(req(
                "Summarize downloads:/notes_q4.txt",
                None,
                AutoApprove::Safe,
            ))
            .unwrap();
        let evs = collect_events(&rt, &rid, None).await;
        let done_pos = evs.iter().position(|e| e.event == "done").unwrap();
        assert_eq!(evs[done_pos].data["status"], json!("completed"));

        let reply_pos = evs
            .iter()
            .position(|e| e.event == "reply")
            .expect("missing reply SSE event");
        assert!(reply_pos < done_pos);
        assert!(evs[reply_pos].data["text_md"]
            .as_str()
            .unwrap()
            .contains("420.00"));
        assert!(!evs[reply_pos].data["citations"]
            .as_array()
            .unwrap()
            .is_empty());

        let act_pos = evs
            .iter()
            .position(|e| e.event == "activity_summary")
            .expect("missing activity_summary SSE event");
        assert!(act_pos < done_pos);
        assert_eq!(evs[act_pos].data["on_device"], json!(true));
        assert!(!evs[act_pos].data["steps"].as_array().unwrap().is_empty());
        assert!(evs[act_pos].data["tools_used"].as_u64().unwrap() >= 1);

        let tf_pos = evs
            .iter()
            .position(|e| e.event == "thread_files")
            .expect("missing thread_files SSE event");
        assert!(tf_pos < done_pos);
        let files = evs[tf_pos].data["files"].as_array().unwrap();
        assert!(files
            .iter()
            .any(|f| f["name"] == json!("notes_q4.txt") && f["role"] == json!("read")));
    }

    // 2. file_organize -> card (expires_at: null, allow_always: true, pending -> resolved), inbox_item, reply, activity_summary
    {
        let env = TestEnv::new("events_card");
        fs::write(env.downloads.join("alpha.txt"), b"alpha").unwrap();
        let approvals = Arc::new(ApprovalHub::new());
        let llm = Arc::new(CapturingLlm::new(vec![
            json!({
                "source": { "root": "downloads", "rel": "" },
                "dest": { "root": "desktop", "rel": "Sorted" }
            })
            .to_string(),
            json!({ "name_filter": null }).to_string(),
            json!({ "groups": [{ "folder": "Notes", "files": ["f1"] }] }).to_string(),
        ]));
        let rt = Arc::new(RingRuntime::new(
            env.store(),
            env.host(),
            Arc::new(env.roots()),
            env.quarantine.clone(),
            recipes.clone(),
            llm,
            Arc::clone(&approvals),
            Arc::new(MemAuditSink::default()),
            RingRuntimeConfig::default(),
        ));
        let rid = rt
            .start_run(req(
                "Organize my Downloads into project folders on the Desktop",
                None,
                AutoApprove::Safe,
            ))
            .unwrap();
        let evs = collect_events(&rt, &rid, Some(&approvals)).await;
        let done = evs.iter().find(|e| e.event == "done").unwrap();
        assert_eq!(done.data["status"], json!("completed"));

        let cards: Vec<&RingEvent> = evs.iter().filter(|e| e.event == "card").collect();
        assert!(
            cards.len() >= 2,
            "expected pending + resolved card SSE events: {cards:?}"
        );
        assert_eq!(cards[0].data["kind"], json!("approval"));
        assert_eq!(cards[0].data["status"], json!("pending"));
        assert_eq!(cards[0].data["expires_at"], Value::Null);
        assert_eq!(cards[0].data["payload"]["allow_always"], json!(true));
        assert!(cards.iter().any(|c| c.data["status"] == json!("resolved")));

        let inbox = evs
            .iter()
            .find(|e| e.event == "inbox_item")
            .expect("expected inbox_item for approval card");
        assert_eq!(inbox.data["tab"], json!("needs_you"));
        assert_eq!(inbox.data["source"], json!("run"));
        assert!(evs.iter().any(|e| e.event == "reply"));
        assert!(evs.iter().any(|e| e.event == "activity_summary"));
    }

    // 3. remember -> memory_changed SSE event emitted before done
    {
        let env = TestEnv::new("events_mem");
        let approvals = Arc::new(ApprovalHub::new());
        let llm = Arc::new(CapturingLlm::new(vec![
            json!({ "kind": "preference", "key": "report_format", "value": "xlsx" }).to_string(),
        ]));
        let rt = Arc::new(RingRuntime::new(
            env.store(),
            env.host(),
            Arc::new(env.roots()),
            env.quarantine.clone(),
            recipes.clone(),
            llm,
            Arc::clone(&approvals),
            Arc::new(MemAuditSink::default()),
            RingRuntimeConfig::default(),
        ));
        let rid = rt
            .start_run(req(
                "Remember that I prefer xlsx report format",
                None,
                AutoApprove::Safe,
            ))
            .unwrap();
        let evs = collect_events(&rt, &rid, Some(&approvals)).await;
        let done_pos = evs.iter().position(|e| e.event == "done").unwrap();
        assert_eq!(evs[done_pos].data["status"], json!("completed"));
        let mc_pos = evs
            .iter()
            .position(|e| e.event == "memory_changed")
            .expect("missing memory_changed SSE event");
        assert!(mc_pos < done_pos);
        assert_eq!(evs[mc_pos].data["op"], json!("add"));
        assert!(evs[mc_pos].data["journal_id"]
            .as_str()
            .unwrap()
            .starts_with("mj_"));
    }
}

#[tokio::test]
async fn cw02_strict_email_card_disables_allow_always() {
    let env = TestEnv::new("events_mail");
    let store = env.store();
    sovereign_agent::ring::create_contact(
        &store,
        "local:test",
        "Supervisor",
        "ops@company.local",
        "supervisor",
        "",
        "manual",
        &["company.local".to_owned()],
    )
    .unwrap();
    let approvals = Arc::new(ApprovalHub::new());
    let llm = Arc::new(CapturingLlm::new(vec![
        json!({ "recipient": "ops@company.local" }).to_string(),
        json!({ "subject": "Status", "body": "All checks are complete." }).to_string(),
    ]));
    let mut cfg = RingRuntimeConfig::default();
    let mail_cfg = MailPolicyConfig {
        enabled: true,
        from_address: "assistant@company.local".to_owned(),
        allowed_recipient_domains: vec!["company.local".to_owned()],
        send_delay_secs: 0,
        ..MailPolicyConfig::default()
    };
    cfg.default_model_name = "test-7b".to_owned();
    let rt = Arc::new(
        RingRuntime::new(
            store,
            env.host(),
            Arc::new(env.roots()),
            env.quarantine.clone(),
            load_shipped_recipes(),
            llm,
            Arc::clone(&approvals),
            Arc::new(MemAuditSink::default()),
            cfg,
        )
        .with_mail(mail_cfg, Some(Arc::new(StubMailTransport)), None),
    );
    let rid = rt
        .start_run(req(
            "Email ops@company.local about status update",
            None,
            AutoApprove::Safe,
        ))
        .unwrap();
    let evs = collect_events(&rt, &rid, Some(&approvals)).await;
    let email_card = evs
        .iter()
        .find(|e| e.event == "card" && e.data["status"] == json!("pending"))
        .unwrap_or_else(|| panic!("expected email approval card: {evs:?}"));
    assert_eq!(email_card.data["expires_at"], Value::Null);
    assert_eq!(email_card.data["payload"]["tier"], json!("strict"));
    assert_eq!(email_card.data["payload"]["allow_always"], json!(false));
}

#[test]
fn cw02_role_templates_fill_and_fallback_without_industry_words() {
    // 1. fill_role_template resolved glossary
    let tpl = "You assist {org_kind} with {entity_singular} tracking across {entity_plural}.";
    let custom = RoleTemplateGlossary {
        org_kind: Some("precision labs".to_owned()),
        entity_singular: Some("instrument".to_owned()),
        entity_plural: Some("instruments".to_owned()),
        location_singular: Some("lab".to_owned()),
    };
    let filled = fill_role_template(tpl, &custom);
    assert_eq!(
        filled,
        "You assist precision labs with instrument tracking across instruments."
    );
    assert!(!filled.contains('{') && !filled.contains('}'));

    // 2. fill_role_template empty glossary falls back to generic neutral words
    let fallback = fill_role_template(tpl, &RoleTemplateGlossary::default());
    assert_eq!(
        fallback,
        "You assist organisation with item tracking across items."
    );
    assert!(!fallback.contains('{') && !fallback.contains('}'));

    // 3. Shipped 5 bots + 5 templates exist, valid A10 fields, zero industry words
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    let bots_dir = root.join("bots");
    let templates_dir = bots_dir.join("templates");

    let banned = [
        "hospital",
        "patient",
        "doctor",
        "nurse",
        "factory",
        "plant",
        "turbine",
        "boiler",
        "cnc",
        "conveyor",
        "warehouse",
        "freight",
        "pallet",
        "vessel",
        "berth",
        "tariff",
        "shipment",
        "bill of lading",
        "p&id",
    ];

    for (bot_file, exp_color, exp_glyph, exp_tpl) in [
        ("lead.toml", "teal", "monogram", "lead"),
        ("analyst.toml", "indigo", "analyst", "analyst"),
        ("doc-writer.toml", "rose", "writer", "writer"),
        ("engineer.toml", "amber", "specialist", "specialist"),
        ("inspector.toml", "emerald", "monitor", "monitor"),
    ] {
        let raw = fs::read_to_string(bots_dir.join(bot_file))
            .unwrap_or_else(|e| panic!("missing {bot_file}: {e}"));
        let lower = raw.to_ascii_lowercase();
        for w in banned {
            assert!(!lower.contains(w), "{bot_file} contains banned word '{w}'");
        }
        let val: toml::Value = toml::from_str(&raw).unwrap();
        assert_eq!(val["avatar_color"].as_str(), Some(exp_color), "{bot_file}");
        assert_eq!(val["avatar_glyph"].as_str(), Some(exp_glyph), "{bot_file}");
        assert_eq!(val["role_template"].as_str(), Some(exp_tpl), "{bot_file}");
        assert!(
            val["persona"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty() && s.chars().count() <= 300),
            "{bot_file} missing/long persona"
        );
        assert!(
            val["greeting"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty()),
            "{bot_file} missing greeting"
        );
        assert!(val["memory_cap_chars"].as_integer().unwrap_or(0) > 0);
    }

    for tpl_name in ["analyst", "monitor", "writer", "librarian", "specialist"] {
        let path = templates_dir.join(format!("{tpl_name}.toml"));
        let raw = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("missing template {}: {e}", path.display()));
        let lower = raw.to_ascii_lowercase();
        for w in banned {
            assert!(
                !lower.contains(w),
                "{tpl_name}.toml contains banned word '{w}'"
            );
        }
        let val: toml::Value = toml::from_str(&raw).unwrap();
        let color = val["avatar_color"].as_str().unwrap_or("");
        assert!(
            D4_AVATAR_PALETTE.contains(&color),
            "{tpl_name} color {color}"
        );
        let glyph = val["avatar_glyph"].as_str().unwrap_or("");
        assert!(AVATAR_GLYPHS.contains(&glyph), "{tpl_name} glyph {glyph}");
        let sys = val["system_prompt"].as_str().unwrap_or("");
        let resolved = fill_role_template(sys, &RoleTemplateGlossary::default());
        assert!(
            !resolved.contains('{'),
            "{tpl_name} unresolved placeholder: {resolved}"
        );
    }
}

#[tokio::test]
async fn cw02_prompt_layout_system_block_byte_identical_across_turns() {
    let persona = RingBotPersona {
        id: "analyst".to_owned(),
        name: "Analyst".to_owned(),
        description: "Analyzes data".to_owned(),
        system_prompt: "Analyze tables for {entity_plural} in {org_kind}.".to_owned(),
        ring_tools: vec!["read_document".to_owned()],
        role_template: "analyst".to_owned(),
        persona: "Calm, precise. Cites sources.".to_owned(),
        avatar_color: "indigo".to_owned(),
        avatar_glyph: "analyst".to_owned(),
        greeting: "Ready.".to_owned(),
        memory_cap_chars: 2400,
    };
    let sys_prompt = build_cache_stable_system_prompt(
        &persona,
        "Base house rules.",
        Some(&RoleTemplateGlossary::default()),
    );
    assert!(sys_prompt.contains("<identity>"));
    assert!(sys_prompt.contains("Calm, precise. Cites sources."));
    assert!(sys_prompt.contains("<role>"));
    assert!(sys_prompt.contains("items in organisation"));
    assert!(sys_prompt.contains("<rules>"));
    assert!(sys_prompt.contains("Memory is not evidence: verify with a tool; newer evidence wins"));
    assert!(!sys_prompt.contains("<memory>"));
    assert!(!sys_prompt.contains("<now>"));

    // Runtime multi-turn verification: turn 1 vs turn 2 with new memory + read thread doc.
    let env = TestEnv::new("cache_prompt");
    let store = env.store();
    fs::write(env.downloads.join("brief.txt"), b"Candidate metric: 98.4").unwrap();
    let llm = Arc::new(CapturingLlm::new(vec![
        // Turn 1: doc_summary
        json!({ "source": { "root": "downloads", "rel": "" } }).to_string(),
        json!({ "name_filter": "brief.txt" }).to_string(),
        json!({ "file": "f1" }).to_string(),
        "Metric in brief.txt is 98.4.".to_owned(),
        // Turn 2: follow-up with memory added
        "It states 98.4.".to_owned(),
    ]));
    let rt = Arc::new(
        RingRuntime::new(
            Arc::clone(&store),
            env.host(),
            Arc::new(env.roots()),
            env.quarantine.clone(),
            load_shipped_recipes(),
            Arc::clone(&llm) as Arc<dyn AgentLlm>,
            Arc::new(ApprovalHub::new()),
            Arc::new(MemAuditSink::default()),
            RingRuntimeConfig::default(),
        )
        .with_extractor(Arc::new(StubTextExtractor)),
    );

    let r1 = rt
        .start_run(req(
            "Summarize downloads:/brief.txt",
            None,
            AutoApprove::Safe,
        ))
        .unwrap();
    let ev1 = collect_events(&rt, &r1, None).await;
    let tid = ev1.iter().find(|e| e.event == "done").unwrap().data["thread_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Inject a saved memory between Turn 1 and Turn 2 matching the follow-up query tokens.
    upsert_memory(
        &store,
        "local:test",
        "preference",
        "document_metric",
        "Keep document metric answers concise.",
        Some(&r1),
    )
    .unwrap();

    let r2 = rt
        .start_run(req(
            "tell me more about that document metric",
            Some(tid),
            AutoApprove::Safe,
        ))
        .unwrap();
    let ev2 = collect_events(&rt, &r2, None).await;
    assert_eq!(
        ev2.iter().find(|e| e.event == "done").unwrap().data["status"],
        json!("completed")
    );

    let captured = llm.requests.lock().unwrap();
    let prose_msgs: Vec<&Vec<ChatMessage>> = captured
        .iter()
        .filter(|(is_prose, _)| *is_prose)
        .map(|(_, msgs)| msgs)
        .collect();
    assert_eq!(prose_msgs.len(), 2);
    assert_eq!(prose_msgs[0][0].role, ChatRole::System);
    assert_eq!(prose_msgs[1][0].role, ChatRole::System);
    // Cache-stable system block MUST be byte-identical and contain P2.2 markers
    assert_eq!(prose_msgs[0][0].content, prose_msgs[1][0].content);
    assert!(prose_msgs[0][0].content.contains("<identity>"));
    assert!(prose_msgs[0][0].content.contains("<role>"));
    assert!(prose_msgs[0][0].content.contains("<rules>"));
    assert!(prose_msgs[0][0]
        .content
        .contains("Memory is not evidence: verify with a tool; newer evidence wins"));
    assert!(!prose_msgs[0][0].content.contains("<memory>"));
    assert!(!prose_msgs[0][0].content.contains("<context>"));
    assert!(!prose_msgs[0][0].content.contains("<now>"));

    // Volatile sections sit strictly in User message on Turn 2
    let user_t2 = &prose_msgs[1].last().unwrap().content;
    assert!(user_t2.contains("<memory>"), "user_t2={user_t2}");
    assert!(user_t2.contains("<context>"), "user_t2={user_t2}");
    assert!(user_t2.contains("<now>"), "user_t2={user_t2}");
    assert!(user_t2.contains("Keep document metric answers concise."));
}
