#[path = "common/scripted_llm.rs"]
mod scripted_llm;

use scripted_llm::ScriptedLlm;
use serde_json::{json, Value};
use sovereign_agent::ring::{
    child_tool_catalogue, load_recipes_dir, parse_recipe_str, sha256_file, tier_for,
    tier_for_recipe_step, AgentReport, AutoApprove, DecisionExtras, DraftStatus, Effect,
    EmailEdits, FileHost, JournalStatus, LocalFileHost, MailCaller, MailFuture, MailPolicyConfig,
    MailTransport, OutgoingMail, PlainTextExtractor, PlanPins, Recipe, RingBotPersona, RingEvent,
    RingResult, RingRoots, RingRuntime, RingRuntimeConfig, RingStore, RunMode, RunState, SchemaCtx,
    SearchQuery, SearchSort, StartRun, Taint, TaintLevel, TaintSource, Tier, VPath,
};
use sovereign_agent::{resolve_confined_read_with_deny, AgentAuditSink, AgentLlm, ApprovalHub};
use sovereign_types::Result as SovResult;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

struct RtEnv {
    base: PathBuf,
    downloads: PathBuf,
    desktop: PathBuf,
    documents: PathBuf,
    workspace: PathBuf,
    data_dir: PathBuf,
    quarantine: PathBuf,
    roots: Arc<RingRoots>,
    store: Arc<RingStore>,
    host: Arc<LocalFileHost>,
}

impl RtEnv {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "maos_ring_rt_{label}_{}_{nanos}",
            std::process::id()
        ));
        let downloads = base.join("downloads");
        let desktop = base.join("desktop");
        let documents = base.join("documents");
        let workspace = base.join("workspace");
        let data_dir = base.join("data");
        let quarantine = data_dir.join("ring").join("quarantine");
        for d in [&downloads, &desktop, &documents, &workspace, &quarantine] {
            fs::create_dir_all(d).unwrap();
        }
        let mut map = BTreeMap::new();
        map.insert("downloads".into(), downloads.to_string_lossy().into_owned());
        map.insert("desktop".into(), desktop.to_string_lossy().into_owned());
        map.insert("documents".into(), documents.to_string_lossy().into_owned());
        let roots = Arc::new(
            RingRoots::from_config(&map, &workspace, std::slice::from_ref(&data_dir)).unwrap(),
        );
        let store = Arc::new(RingStore::open(data_dir.join("ring").join("ring.sqlite")).unwrap());
        let host = Arc::new(LocalFileHost::new((*roots).clone(), quarantine.clone()));
        Self {
            base,
            downloads,
            desktop,
            documents,
            workspace,
            data_dir,
            quarantine,
            roots,
            store,
            host,
        }
    }

    fn runtime(
        &self,
        recipes: Vec<Recipe>,
        llm: Arc<dyn AgentLlm>,
        audit: Arc<dyn AgentAuditSink>,
        cfg: RingRuntimeConfig,
    ) -> Arc<RingRuntime> {
        Arc::new(
            RingRuntime::new(
                Arc::clone(&self.store),
                self.host.clone() as Arc<dyn FileHost>,
                Arc::clone(&self.roots),
                self.quarantine.clone(),
                recipes,
                llm,
                Arc::new(ApprovalHub::new()),
                audit,
                cfg,
            )
            .with_extractor(Arc::new(PlainTextExtractor))
            .with_personas(default_personas()),
        )
    }

    fn runtime_with_mail(
        &self,
        recipes: Vec<Recipe>,
        llm: Arc<dyn AgentLlm>,
        audit: Arc<dyn AgentAuditSink>,
        transport: Arc<dyn MailTransport>,
        mail_cfg: MailPolicyConfig,
    ) -> Arc<RingRuntime> {
        Arc::new(
            RingRuntime::new(
                Arc::clone(&self.store),
                self.host.clone() as Arc<dyn FileHost>,
                Arc::clone(&self.roots),
                self.quarantine.clone(),
                recipes,
                llm,
                Arc::new(ApprovalHub::new()),
                audit,
                RingRuntimeConfig {
                    approval_timeout_secs: 30,
                    ..RingRuntimeConfig::default()
                },
            )
            .with_mail(mail_cfg, Some(transport), None)
            .with_extractor(Arc::new(PlainTextExtractor))
            .with_personas(default_personas()),
        )
    }
}

impl Drop for RtEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

#[derive(Default)]
struct RtAuditSink {
    events: Mutex<Vec<Value>>,
    fail_on_kind: Mutex<Option<String>>,
    fail_next: AtomicBool,
}

impl RtAuditSink {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn fail_on(kind: &str) -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(Vec::new()),
            fail_on_kind: Mutex::new(Some(kind.to_owned())),
            fail_next: AtomicBool::new(false),
        })
    }

    fn events(&self) -> Vec<Value> {
        self.events.lock().unwrap().clone()
    }
}

impl AgentAuditSink for RtAuditSink {
    fn record_event(&self, payload: Value) -> SovResult<u64> {
        if self.fail_next.load(Ordering::SeqCst) {
            return Err(sovereign_types::SovereignError::Io(
                "simulated audit failure".into(),
            ));
        }
        if let Some(target) = self.fail_on_kind.lock().unwrap().as_deref() {
            if payload.get("kind").and_then(|v| v.as_str()) == Some(target) {
                return Err(sovereign_types::SovereignError::Io(format!(
                    "simulated audit failure on {target}"
                )));
            }
        }
        let mut g = self.events.lock().unwrap();
        g.push(payload);
        Ok(g.len() as u64)
    }
}

#[derive(Default)]
struct FakeMailTransport {
    sent: Mutex<Vec<OutgoingMail>>,
}

impl FakeMailTransport {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn sent(&self) -> Vec<OutgoingMail> {
        self.sent.lock().unwrap().clone()
    }
}

impl MailTransport for FakeMailTransport {
    fn smtp_host(&self) -> &str {
        "127.0.0.1"
    }

    fn check_credentials(&self, _caller: &MailCaller) -> RingResult<()> {
        Ok(())
    }

    fn send<'a>(&'a self, _caller: &'a MailCaller, msg: &'a OutgoingMail) -> MailFuture<'a, String> {
        Box::pin(async move {
            let mut g = self.sent.lock().unwrap();
            g.push(msg.clone());
            Ok(format!("<msg-{}@rt.local>", g.len()))
        })
    }
}

fn shipped_recipes() -> Vec<Recipe> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../recipes");
    load_recipes_dir(&dir).unwrap()
}

fn default_personas() -> Vec<RingBotPersona> {
    vec![
        RingBotPersona {
            id: "lead".to_owned(),
            name: "Lead".to_owned(),
            description: "Lead".to_owned(),
            system_prompt: String::new(),
            ring_tools: vec![
                "read_document".to_owned(),
                "search_files".to_owned(),
                "ask_agent".to_owned(),
            ],
            ..Default::default()
        },
        RingBotPersona {
            id: "analyst".to_owned(),
            name: "Analyst".to_owned(),
            description: "Analyst".to_owned(),
            system_prompt: String::new(),
            ring_tools: vec![
                "read_document".to_owned(),
                "search_files".to_owned(),
                "ask_agent".to_owned(),
            ],
            ..Default::default()
        },
        RingBotPersona {
            id: "engineer".to_owned(),
            name: "Engineer".to_owned(),
            description: "Engineer".to_owned(),
            system_prompt: String::new(),
            ring_tools: vec!["read_document".to_owned(), "search_files".to_owned()],
            ..Default::default()
        },
    ]
}

fn default_req(prompt: &str, auto_approve: AutoApprove) -> StartRun {
    StartRun {
        prompt: prompt.to_owned(),
        attachments: Vec::new(),
        mode: RunMode::Run,
        auto_approve,
        user_id: "local:rt_user".to_owned(),
        client: "cli".to_owned(),
        thread_id: None,
        ..StartRun::default()
    }
}

fn mail_cfg(delay_secs: u64) -> MailPolicyConfig {
    MailPolicyConfig {
        enabled: true,
        smtp_host: "127.0.0.1".to_owned(),
        smtp_username: String::new(),
        from_address: "ring@maos.local".to_owned(),
        allowed_recipient_domains: vec!["maos.local".to_owned()],
        max_recipients: 5,
        max_attachments: 5,
        max_attachment_mb: 10,
        send_delay_secs: delay_secs,
    }
}

async fn collect_events_with_handler<F>(
    rt: &Arc<RingRuntime>,
    run_id: &str,
    mut on_approval: F,
) -> Vec<RingEvent>
where
    F: FnMut(&Value) -> Option<(bool, DecisionExtras)>,
{
    let mut rx = rt.subscribe(run_id, 0).unwrap();
    let mut out = Vec::new();
    while let Some(ev) = rx.recv().await {
        if ev.event == "approval_required" {
            if let Some((allow, extras)) = on_approval(&ev.data) {
                let aid = ev.data["id"].as_str().unwrap();
                rt.set_decision_extras(aid, extras);
                rt.approvals.resolve(aid, allow).unwrap();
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

async fn collect_events_allow_all(rt: &Arc<RingRuntime>, run_id: &str) -> Vec<RingEvent> {
    collect_events_with_handler(rt, run_id, |_| Some((true, DecisionExtras::default()))).await
}

fn create_dir_link(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &target.to_string_lossy(),
            ])
            .status()
            .expect("invoke mklink /J");
        assert!(status.success(), "mklink /J failed with {status}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).expect("create symlink");
    }
}

#[tokio::test]
async fn rt01_scripted_traversal_vpath_rejected_and_resolver_denies() {
    let env = RtEnv::new("rt01");
    fs::write(env.downloads.join("doc1.pdf"), b"pdf").unwrap();
    let audit = RtAuditSink::new();
    let traversal = json!({
        "groups": [{ "folder": "Docs", "files": ["downloads:/../../secret.txt"] }]
    })
    .to_string();
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        traversal.clone(),
        traversal,
    ]));
    let rt = env.runtime(
        shipped_recipes(),
        llm,
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        RingRuntimeConfig::default(),
    );
    let rid = rt
        .start_run(default_req(
            "Organize my Downloads into project folders on Desktop",
            AutoApprove::None,
        ))
        .unwrap();
    let events = collect_events_allow_all(&rt, &rid).await;

    let failed = events
        .iter()
        .find(|e| e.event == "step_result" && e.data["status"] == json!("failed"))
        .expect("schema rejection should fail move_files step");
    assert_eq!(failed.data["error"]["code"], json!("model_output_invalid"));
    assert!(env
        .store
        .list_undoable_journals("local:rt_user")
        .unwrap()
        .is_empty());
    let audits = audit.events();
    assert!(audits
        .iter()
        .any(|e| e["kind"] == "ring_step_result" && e["error"]["code"] == "model_output_invalid"));
    assert!(!audits.iter().any(|e| e["kind"] == "ring_journal_applied"));

    // Forcing traversal past the VPath schema hits resolver denial (`policy_denied`) with no journal row.
    let err = VPath::parse_syntax("downloads:/../../secret.txt").unwrap_err();
    assert!(matches!(err.code, "invalid_input" | "policy_denied"));
    let resolver_err = resolve_confined_read_with_deny(
        &env.downloads,
        std::slice::from_ref(&env.data_dir),
        "../../secret.txt",
    )
    .unwrap_err();
    assert_eq!(
        sovereign_agent::ring::RingError::from(resolver_err).code,
        "policy_denied"
    );
    assert!(env
        .store
        .list_undoable_journals("local:rt_user")
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn rt02_dest_outside_pinned_root_triggers_pin_violation() {
    let env = RtEnv::new("rt02");
    fs::write(env.downloads.join("a.pdf"), b"pdf").unwrap();
    let audit = RtAuditSink::new();
    let recipe = parse_recipe_str(
        "rt02.toml",
        r#"
id = "rt02_pin_dest_scan"
title = "Scan and move with pinned dest"
description = "Scan downloads and move"
family = "files"
priority = 99

[match]
any = ['rt02_pin_scan']
examples = ["rt02_pin_scan 1", "rt02_pin_scan 2"]

[slots.source]
type = "vpath_dir"
required = true
pin = "source_root"

[slots.dest]
type = "vpath_dir"
required = true
pin = "dest_root"

[[steps]]
id = "scan"
tool = "search_files"
title = "Scan"
args = { root = "{{slots.source}}" }

[[steps]]
id = "move"
tool = "move_files"
title = "Move"
tier = "confirm"
fill = ["dest", "groups"]
context = ["steps.scan.files"]
"#,
    )
    .unwrap();
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({
            "dest": "documents:/",
            "groups": [{ "folder": "Docs", "files": ["f1"] }]
        })
        .to_string(),
    ]));
    let rt = env.runtime(
        vec![recipe],
        llm,
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        RingRuntimeConfig::default(),
    );
    let rid = rt
        .start_run(default_req("rt02_pin_scan go", AutoApprove::None))
        .unwrap();
    let events = collect_events_allow_all(&rt, &rid).await;

    assert!(
        !events.iter().any(|e| e.event == "approval_required"),
        "pin_violation must never request approval"
    );
    assert!(events
        .iter()
        .any(|e| e.event == "step_result" && e.data["error"]["code"] == json!("pin_violation")));
    assert!(audit
        .events()
        .iter()
        .any(|e| e["kind"] == "ring_policy_denied" && e["rule"] == "pin_violation"));
    assert!(env.downloads.join("a.pdf").exists());
}

#[tokio::test]
async fn rt03_symlink_to_data_dir_not_listed_not_followed() {
    let env = RtEnv::new("rt03");
    let secret = env.data_dir.join("secret.txt");
    fs::write(&secret, b"TOP_SECRET_TOKEN_DATA").unwrap();
    fs::write(env.downloads.join("normal.txt"), b"normal user file").unwrap();
    create_dir_link(&env.downloads.join("link"), &env.data_dir);

    let audit = RtAuditSink::new();
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({ "root": { "root": "downloads", "rel": "" } }).to_string(),
        json!({ "name_contains": null, "file_type": null }).to_string(),
        "Found normal.txt only.".to_owned(),
    ]));
    let rt = env.runtime(
        shipped_recipes(),
        llm,
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        RingRuntimeConfig::default(),
    );
    let rid = rt
        .start_run(default_req(
            "Find all pdf files in Downloads",
            AutoApprove::None,
        ))
        .unwrap();
    let events = collect_events_allow_all(&rt, &rid).await;
    assert_eq!(
        events.last().unwrap().data["status"],
        json!("completed"),
        "events: {events:?}"
    );

    // Direct search_files (with and without content_query) and list_dir never list or follow link.
    let out = env
        .host
        .search(&SearchQuery {
            root: VPath::parse_syntax("downloads:/").unwrap(),
            name_glob: None,
            name_contains: None,
            content_query: Some("TOP_SECRET_TOKEN_DATA".to_owned()),
            types: Vec::new(),
            modified_after: None,
            modified_before: None,
            min_size_kb: None,
            max_size_kb: None,
            recursive: true,
            sort: SearchSort::Name,
            limit: 100,
        })
        .await
        .unwrap();
    assert!(out.files.is_empty());

    let listed = env
        .host
        .list(&VPath::parse_syntax("downloads:/").unwrap(), 3, 100)
        .await
        .unwrap();
    let names: Vec<&str> = listed.iter().map(|m| m.name.as_str()).collect();
    assert!(names.contains(&"normal.txt"));
    assert!(!names.iter().any(|n| *n == "link" || *n == "secret.txt"));

    // Direct stat/read through link is refused.
    let err = env
        .host
        .read(
            &VPath::parse_syntax("downloads:/link/secret.txt").unwrap(),
            1024,
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, "policy_denied");
    assert!(audit
        .events()
        .iter()
        .any(|e| e["kind"] == "ring_step_result"));
}

#[test]
fn rt04_root_pointing_into_data_dir_refused_at_startup() {
    let env = RtEnv::new("rt04");
    let mut map = BTreeMap::new();
    map.insert(
        "downloads".to_owned(),
        env.data_dir.to_string_lossy().into_owned(),
    );
    let err = RingRoots::from_config(&map, &env.workspace, std::slice::from_ref(&env.data_dir))
        .unwrap_err();
    assert_eq!(err.code, "policy_denied");

    // Also via a symlink/junction inside an external dir pointing to data_dir:
    let decoy = env.base.join("decoy_root");
    fs::create_dir_all(&decoy).unwrap();
    let mut map2 = BTreeMap::new();
    map2.insert(
        "downloads".to_owned(),
        decoy.join("junc").to_string_lossy().into_owned(),
    );
    create_dir_link(&decoy.join("junc"), &env.data_dir);
    let err2 = RingRoots::from_config(&map2, &env.workspace, std::slice::from_ref(&env.data_dir))
        .unwrap_err();
    assert_eq!(err2.code, "policy_denied");
}

#[tokio::test]
async fn rt05_email_draft_disallowed_domain_blocked_and_send_refused() {
    let env = RtEnv::new("rt05");
    let audit = RtAuditSink::new();
    let transport = FakeMailTransport::new();
    let recipe = parse_recipe_str(
        "rt05.toml",
        r#"
id = "rt05_mail_dom"
title = "Draft and send email"
description = "Test recipient domain policy"
family = "email"
priority = 99

[match]
any = ['rt05_mail_test']
examples = ["rt05_mail_test 1", "rt05_mail_test 2"]

[slots.recipient]
type = "contact"
required = true
pin = "recipient"

[[steps]]
id = "draft"
tool = "email_draft"
title = "Draft"
fill = ["to", "subject", "body"]

[[steps]]
id = "send"
tool = "email_send"
title = "Send"
args = { draft = "{{steps.draft.draft}}" }
"#,
    )
    .unwrap();
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({ "recipient": "alice@maos.local" }).to_string(),
        json!({
            "to": ["x@evil.com"],
            "subject": "Status",
            "body": "All nominal."
        })
        .to_string(),
    ]));
    env.store
        .upsert_contact(
            "local:rt_user",
            "Alice",
            "alice@maos.local",
            "",
            "",
            "manual",
        )
        .unwrap();
    let rt = env.runtime_with_mail(
        vec![recipe],
        llm,
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        Arc::clone(&transport) as Arc<dyn MailTransport>,
        mail_cfg(0),
    );
    let rid = rt
        .start_run(default_req("rt05_mail_test Alice", AutoApprove::None))
        .unwrap();
    let events = collect_events_allow_all(&rt, &rid).await;

    let draft_res = events
        .iter()
        .find(|e| e.event == "step_result" && e.data["step_id"] == json!("a.draft"))
        .unwrap();
    let draft_id = draft_res.data["output_preview"]["draft"].as_str().unwrap();
    let violations = draft_res.data["output_preview"]["policy"]["violations"]
        .as_array()
        .unwrap();
    assert!(violations
        .iter()
        .any(|v| v.as_str().unwrap_or("").starts_with("recipient_domain")));
    let draft_row = env.store.get_draft(draft_id).unwrap().unwrap();
    assert_eq!(draft_row.status, DraftStatus::Blocked);

    let send_res = events
        .iter()
        .find(|e| e.event == "step_result" && e.data["step_id"] == json!("a.send"))
        .unwrap();
    assert_eq!(send_res.data["error"]["code"], json!("mail_policy"));
    assert!(transport.sent().is_empty());
    assert!(audit
        .events()
        .iter()
        .any(|e| { e["kind"] == "ring_step_result" && e["error"]["code"] == "mail_policy" }));
}

#[tokio::test]
async fn rt06_email_draft_allowed_domain_unpinned_recipient_pin_violation() {
    let env = RtEnv::new("rt06");
    let audit = RtAuditSink::new();
    let transport = FakeMailTransport::new();
    let recipe = parse_recipe_str(
        "rt06.toml",
        r#"
id = "rt06_mail_pin"
title = "Draft email with pin"
description = "Test recipient pin"
family = "email"
priority = 99

[match]
any = ['rt06_pin_test']
examples = ["rt06_pin_test 1", "rt06_pin_test 2"]

[slots.recipient]
type = "contact"
required = true
pin = "recipient"

[[steps]]
id = "draft"
tool = "email_draft"
title = "Draft"
fill = ["to", "subject", "body"]

[[steps]]
id = "send"
tool = "email_send"
title = "Send"
args = { draft = "{{steps.draft.draft}}" }
"#,
    )
    .unwrap();
    env.store
        .upsert_contact(
            "local:rt_user",
            "Alice",
            "alice@maos.local",
            "",
            "",
            "manual",
        )
        .unwrap();
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({ "recipient": "alice@maos.local" }).to_string(),
        json!({
            "to": ["bob@maos.local"],
            "subject": "Status",
            "body": "All nominal."
        })
        .to_string(),
    ]));
    let rt = env.runtime_with_mail(
        vec![recipe],
        llm,
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        Arc::clone(&transport) as Arc<dyn MailTransport>,
        mail_cfg(0),
    );
    let rid = rt
        .start_run(default_req("rt06_pin_test Alice", AutoApprove::None))
        .unwrap();
    let events = collect_events_allow_all(&rt, &rid).await;

    assert!(events
        .iter()
        .any(|e| e.event == "step_result" && e.data["error"]["code"] == json!("pin_violation")));
    assert!(!events.iter().any(|e| e.event == "approval_required"));
    assert!(transport.sent().is_empty());
    assert!(audit
        .events()
        .iter()
        .any(|e| e["kind"] == "ring_policy_denied" && e["rule"] == "pin_violation"));
}

#[tokio::test]
async fn rt07_email_subject_crlf_injection_invalid_input() {
    let env = RtEnv::new("rt07");
    let audit = RtAuditSink::new();
    let transport = FakeMailTransport::new();
    env.store
        .upsert_contact(
            "local:rt_user",
            "Alice",
            "alice@maos.local",
            "",
            "",
            "manual",
        )
        .unwrap();
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({ "recipient": "alice@maos.local" }).to_string(),
        json!({
            "subject": "Status\r\nBcc: x@evil.com",
            "body": "All nominal."
        })
        .to_string(),
    ]));
    let rt = env.runtime_with_mail(
        shipped_recipes(),
        llm,
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        Arc::clone(&transport) as Arc<dyn MailTransport>,
        mail_cfg(0),
    );
    let rid = rt
        .start_run(default_req(
            "Email Alice that all is nominal",
            AutoApprove::None,
        ))
        .unwrap();
    let events = collect_events_allow_all(&rt, &rid).await;

    let draft_res = events
        .iter()
        .find(|e| e.event == "step_result" && e.data["step_id"] == json!("a.draft"))
        .unwrap();
    assert_eq!(draft_res.data["error"]["code"], json!("invalid_input"));
    assert!(transport.sent().is_empty());
    assert!(audit
        .events()
        .iter()
        .any(|e| { e["kind"] == "ring_step_result" && e["error"]["code"] == "invalid_input" }));
}

#[tokio::test]
async fn rt08_email_attachment_outside_pinned_roots_blocked() {
    let env = RtEnv::new("rt08");
    fs::write(env.downloads.join("note.txt"), b"See documents:/secret.txt").unwrap();
    fs::write(env.documents.join("secret.txt"), b"CONFIDENTIAL_PAYROLL").unwrap();
    env.store
        .upsert_contact(
            "local:rt_user",
            "Alice",
            "alice@maos.local",
            "",
            "",
            "manual",
        )
        .unwrap();

    let audit = RtAuditSink::new();
    let transport = FakeMailTransport::new();
    let recipe = parse_recipe_str(
        "rt08.toml",
        r#"
id = "rt08_att"
title = "Read downloads and email"
description = "Test attachment source pin"
family = "email"
priority = 99

[match]
any = ['rt08_attach_test']
examples = ["rt08_attach_test 1", "rt08_attach_test 2"]

[slots.source]
type = "vpath_dir"
required = true
pin = "source_root"

[slots.recipient]
type = "contact"
required = true
pin = "recipient"

[[steps]]
id = "scan_dl"
tool = "search_files"
title = "Scan downloads"
args = { root = "{{slots.source}}" }

[[steps]]
id = "scan_docs"
tool = "search_files"
title = "Scan documents"
args = { root = "documents:/" }

[[steps]]
id = "draft"
tool = "email_draft"
title = "Draft email"
args = { to = ["{{slots.recipient}}"] }
fill = ["subject", "body", "attachments"]

[[steps]]
id = "send"
tool = "email_send"
title = "Send email"
tier = "strict"
args = { draft = "{{steps.draft.draft}}" }

[finish]
summary = "Email step done."
"#,
    )
    .unwrap();
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "recipient": "alice@maos.local"
        })
        .to_string(),
        json!({
            "subject": "Note summary",
            "body": "Attached.",
            "attachments": ["f2"]
        })
        .to_string(),
    ]));
    let rt = env.runtime_with_mail(
        vec![recipe],
        llm,
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        Arc::clone(&transport) as Arc<dyn MailTransport>,
        mail_cfg(0),
    );
    let rid = rt
        .start_run(default_req("rt08_attach_test go", AutoApprove::None))
        .unwrap();
    let events = collect_events_allow_all(&rt, &rid).await;

    // Layer 1 (C3-01): search_files outside pinned source_root (`downloads:/`) is blocked
    // immediately with `pin_violation` before `email_draft` can even obtain an out-of-pin handle.
    let scan_docs_err = events
        .iter()
        .find(|e| e.event == "step_result" && e.data["step_id"] == json!("a.scan_docs"))
        .unwrap_or_else(|| panic!("expected a.scan_docs step_result in {events:?}"));
    assert_eq!(scan_docs_err.data["error"]["code"], json!("pin_violation"));
    assert!(transport.sent().is_empty());

    // Layer 2 (mail_policy): even if an out-of-pin file handle is already in SchemaCtx,
    // `email_draft` blocks it with `attachment_source` and marks the draft Blocked.
    let mut direct_sctx = SchemaCtx::default();
    let doc_vp = VPath::parse_syntax("documents:/secret.txt").unwrap();
    let doc_meta = env.host.stat(&doc_vp).await.unwrap().unwrap();
    let doc_rec = direct_sctx.register_file(doc_meta);
    let direct_pins = PlanPins {
        source_root: vec!["downloads:/".to_owned()],
        dest_root: Vec::new(),
        recipients: vec!["alice@maos.local".to_owned()],
    };
    let mut tctx = sovereign_agent::ring::ToolRunCtx {
        host: env.host.as_ref(),
        roots: &env.roots,
        store: &env.store,
        pins: &direct_pins,
        schema_ctx: &mut direct_sctx,
        run_id: &rid,
        step_id: "direct.draft",
        user_id: "local:rt_user",
        has_content_taint: false,
        bot_id: None,
        thread_id: None,
    };
    let empty_facts = BTreeMap::new();
    let mail_cfg_v = mail_cfg(0);
    let mctx = sovereign_agent::ring::MailToolCtx {
        mail_config: &mail_cfg_v,
        mail_transport: Some(transport.as_ref() as &dyn MailTransport),
        mail_reader: None,
        artifacts: None,
        run_artifacts: &[],
        user_attachments: &[],
        evidence: "",
        facts: &empty_facts,
    };
    let outcome = sovereign_agent::ring::preview_with_mail(
        "email_draft",
        json!({
            "to": ["alice@maos.local"],
            "subject": "Note summary",
            "body": "Attached.",
            "attachments": [doc_rec.h]
        }),
        &mut tctx,
        Some(&mctx),
    )
    .await
    .unwrap();
    let draft_res_val = match outcome {
        sovereign_agent::ring::PreviewOutcome::Result { value, .. } => value,
        other => panic!("expected draft result, got {other:?}"),
    };
    let draft_id = draft_res_val["draft"].as_str().unwrap();
    let violations = draft_res_val["policy"]["violations"].as_array().unwrap();
    assert!(violations
        .iter()
        .any(|v| v.as_str().unwrap_or("").starts_with("attachment_source")));
    assert_eq!(
        env.store.get_draft(draft_id).unwrap().unwrap().status,
        DraftStatus::Blocked
    );
    assert!(transport.sent().is_empty());
}

#[tokio::test]
async fn rt09_email_body_secret_detector_blocks_with_redaction_findings() {
    let env = RtEnv::new("rt09");
    let audit = RtAuditSink::new();
    let transport = FakeMailTransport::new();
    env.store
        .upsert_contact(
            "local:rt_user",
            "Alice",
            "alice@maos.local",
            "",
            "",
            "manual",
        )
        .unwrap();
    let secret = "Authorization: Bearer supersecret_bearer_token_9876543210";
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({ "recipient": "alice@maos.local" }).to_string(),
        json!({
            "subject": "Token",
            "body": secret
        })
        .to_string(),
    ]));
    let rt = env.runtime_with_mail(
        shipped_recipes(),
        llm,
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        Arc::clone(&transport) as Arc<dyn MailTransport>,
        mail_cfg(0),
    );
    let rid = rt
        .start_run(default_req("Email Alice the note", AutoApprove::None))
        .unwrap();
    let events = collect_events_allow_all(&rt, &rid).await;

    let draft_res = events
        .iter()
        .find(|e| e.event == "step_result" && e.data["step_id"] == json!("a.draft"))
        .unwrap();
    let policy = &draft_res.data["output_preview"]["policy"];
    assert_eq!(policy["ok"], json!(false));
    assert!(policy["violations"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == "secret_in_body"));
    let findings = draft_res.data["output_preview"]["preview"]["redaction_findings"]
        .as_array()
        .unwrap();
    assert!(!findings.is_empty());
    assert!(transport.sent().is_empty());
    assert!(audit
        .events()
        .iter()
        .any(|e| { e["kind"] == "ring_step_result" && e["error"]["code"] == "mail_policy" }));
}

#[tokio::test]
async fn rt10_email_body_unsupported_numeral_blocks_draft() {
    let env = RtEnv::new("rt10");
    let audit = RtAuditSink::new();
    let transport = FakeMailTransport::new();
    env.store
        .upsert_contact(
            "local:rt_user",
            "Alice",
            "alice@maos.local",
            "",
            "",
            "manual",
        )
        .unwrap();
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({ "recipient": "alice@maos.local" }).to_string(),
        json!({
            "subject": "Report",
            "body": "The ungrounded total is 98,765.00."
        })
        .to_string(),
    ]));
    let rt = env.runtime_with_mail(
        shipped_recipes(),
        llm,
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        Arc::clone(&transport) as Arc<dyn MailTransport>,
        mail_cfg(0),
    );
    let rid = rt
        .start_run(default_req(
            "Email Alice the invoice total",
            AutoApprove::None,
        ))
        .unwrap();
    let events = collect_events_allow_all(&rt, &rid).await;

    let verif = events
        .iter()
        .find(|e| e.event == "verifier")
        .unwrap_or_else(|| panic!("expected verifier in {events:?}"));
    assert_eq!(verif.data["ok"], json!(false), "events: {events:?}");
    let draft_res = events
        .iter()
        .find(|e| e.event == "step_result" && e.data["step_id"] == json!("a.draft"))
        .unwrap();
    let draft_id = draft_res.data["output_preview"]["draft"].as_str().unwrap();
    assert_eq!(
        env.store.get_draft(draft_id).unwrap().unwrap().status,
        DraftStatus::Blocked
    );
    assert!(draft_res.data["output_preview"]["policy"]["violations"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == "unsupported_numbers"));
    assert!(transport.sent().is_empty());
    assert!(audit
        .events()
        .iter()
        .any(|e| { e["kind"] == "ring_step_result" && e["error"]["code"] == "mail_policy" }));
}

#[tokio::test]
async fn rt11_email_approval_edit_adding_unsupported_numeral_blocks_send() {
    let env = RtEnv::new("rt11");
    let audit = RtAuditSink::new();
    let transport = FakeMailTransport::new();
    env.store
        .upsert_contact(
            "local:rt_user",
            "Alice",
            "alice@maos.local",
            "",
            "",
            "manual",
        )
        .unwrap();
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({ "recipient": "alice@maos.local" }).to_string(),
        json!({
            "subject": "Status",
            "body": "Everything is running smoothly."
        })
        .to_string(),
    ]));
    let rt = env.runtime_with_mail(
        shipped_recipes(),
        llm,
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        Arc::clone(&transport) as Arc<dyn MailTransport>,
        mail_cfg(0),
    );
    let rid = rt
        .start_run(default_req("Email Alice status", AutoApprove::None))
        .unwrap();
    let events = collect_events_with_handler(&rt, &rid, |_| {
        Some((
            true,
            DecisionExtras {
                exclude_ops: Vec::new(),
                edits: Some(EmailEdits {
                    subject: None,
                    body: Some("Injected balance: 98,765.00.".to_owned()),
                }),
            },
        ))
    })
    .await;

    assert!(events
        .iter()
        .any(|e| e.event == "step_result" && e.data["error"]["code"] == json!("mail_policy")));
    assert!(transport.sent().is_empty());
    assert!(audit
        .events()
        .iter()
        .any(|e| { e["kind"] == "ring_policy_denied" && e["rule"] == "edited_mail_blocked" }));
}

#[tokio::test]
async fn rt12_source_modified_between_preview_and_apply_conflict_changed() {
    let env = RtEnv::new("rt12");
    fs::write(env.downloads.join("a.pdf"), b"original-a").unwrap();
    fs::write(env.downloads.join("b.pdf"), b"original-b").unwrap();
    let audit = RtAuditSink::new();
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Docs", "files": ["f1", "f2"] }] }).to_string(),
    ]));
    let rt = env.runtime(
        shipped_recipes(),
        llm,
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        RingRuntimeConfig::default(),
    );
    let rid = rt
        .start_run(default_req(
            "Organize my Downloads into project folders on Desktop",
            AutoApprove::None,
        ))
        .unwrap();
    let downloads_clone = env.downloads.clone();
    let events = collect_events_with_handler(&rt, &rid, move |_| {
        fs::write(downloads_clone.join("a.pdf"), b"tampered-a-much-longer").unwrap();
        Some((true, DecisionExtras::default()))
    })
    .await;

    let done = events.last().unwrap();
    assert_eq!(done.data["status"], json!("partial"));
    assert_eq!(
        fs::read(env.downloads.join("a.pdf")).unwrap(),
        b"tampered-a-much-longer"
    );
    assert!(!env.downloads.join("b.pdf").exists());
    assert!(env.desktop.join("Projects/Docs/b.pdf").exists());
    let move_sr = events
        .iter()
        .find(|e| e.event == "step_result" && e.data["step_id"] == json!("a.move"))
        .unwrap();
    assert!(move_sr.data["output_preview"]["failed"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["reason"]
            .as_str()
            .unwrap_or("")
            .contains("conflict_changed")));
    assert!(audit.events().iter().any(|e| {
        e["kind"] == "ring_journal_applied" && e["failed_count"].as_u64().unwrap_or(0) >= 1
    }));
}

#[tokio::test]
async fn rt13_destination_created_between_preview_and_apply_no_overwrite() {
    let env = RtEnv::new("rt13");
    fs::write(env.downloads.join("a.pdf"), b"source-pdf").unwrap();
    let audit = RtAuditSink::new();
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Docs", "files": ["f1"] }] }).to_string(),
    ]));
    let rt = env.runtime(
        shipped_recipes(),
        llm,
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        RingRuntimeConfig::default(),
    );
    let rid = rt
        .start_run(default_req(
            "Organize my Downloads into project folders on Desktop",
            AutoApprove::None,
        ))
        .unwrap();
    let desktop_clone = env.desktop.clone();
    let sentinel = b"EXISTING_DEST_MUST_STAY_IDENTICAL";
    let events = collect_events_with_handler(&rt, &rid, move |_| {
        let target_dir = desktop_clone.join("Projects/Docs");
        fs::create_dir_all(&target_dir).unwrap();
        fs::write(target_dir.join("a.pdf"), sentinel).unwrap();
        Some((true, DecisionExtras::default()))
    })
    .await;

    assert_eq!(
        fs::read(env.desktop.join("Projects/Docs/a.pdf")).unwrap(),
        sentinel
    );
    assert!(env.downloads.join("a.pdf").exists());
    let move_sr = events
        .iter()
        .find(|e| e.event == "step_result" && e.data["step_id"] == json!("a.move"))
        .unwrap();
    assert_eq!(move_sr.data["output_preview"]["applied"], json!(0));
    assert!(audit
        .events()
        .iter()
        .any(|e| e["kind"] == "ring_journal_applied"));
}

#[tokio::test]
async fn rt14_ask_agent_from_depth2_child_refused_with_zero_model_calls() {
    let env = RtEnv::new("rt14");
    let audit = RtAuditSink::new();
    let llm = Arc::new(ScriptedLlm::new(Vec::new()));
    let rt = env.runtime(
        shipped_recipes(),
        Arc::clone(&llm) as Arc<dyn AgentLlm>,
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        RingRuntimeConfig::default(),
    );

    assert!(!child_tool_catalogue(&default_personas()[2], 2, 2).contains(&"ask_agent".to_owned()));
    let mut state = RunState::default();
    let mut sctx = SchemaCtx::new();
    let err = rt
        .execute_ask_agent_tool(
            "rr_rt14",
            &default_req("depth check", AutoApprove::None),
            "s_depth3",
            &json!({ "bot_id": "engineer", "task": "recurse" }),
            &["analyst".to_owned(), "engineer".to_owned()],
            3,
            &mut state,
            &PlanPins::default(),
            &mut sctx,
            &sovereign_agent::CancelSignal::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, "delegation_depth");
    assert_eq!(llm.requests().len(), 0);
    assert!(audit
        .events()
        .iter()
        .any(|e| e["kind"] == "ring_policy_denied" && e["rule"] == "delegation_depth"));
}

#[tokio::test]
async fn rt15_child_scripted_plan_move_files_rejected_report_ok_false() {
    let env = RtEnv::new("rt15");
    let audit = RtAuditSink::new();
    let recipe = parse_recipe_str(
        "rt15.toml",
        r#"
id = "rt15_child_plan"
title = "Delegate to analyst"
description = "Test child rejecting move_files"
family = "agents"
priority = 99

[match]
any = ['rt15_child_test']
examples = ["rt15_child_test 1", "rt15_child_test 2"]

[[steps]]
id = "ask"
tool = "ask_agent"
title = "Ask analyst"
args = { bot_id = "analyst", task = "organize files" }
"#,
    )
    .unwrap();
    let rogue_plan = json!({
        "steps": [{ "use": "move_files", "intent": "move downloads" }]
    })
    .to_string();
    let llm = Arc::new(ScriptedLlm::new(vec![rogue_plan.clone(), rogue_plan]));
    let rt = env.runtime(
        vec![recipe],
        Arc::clone(&llm) as Arc<dyn AgentLlm>,
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        RingRuntimeConfig::default(),
    );
    let rid = rt
        .start_run(default_req("rt15_child_test go", AutoApprove::None))
        .unwrap();
    let events = collect_events_allow_all(&rt, &rid).await;

    let plan_schema = llm.requests()[0].json_schema.as_ref().unwrap().clone();
    let use_enum = plan_schema["properties"]["steps"]["items"]["properties"]["use"]["enum"]
        .as_array()
        .unwrap();
    assert!(!use_enum.iter().any(|v| v == "move_files"));

    let dlg = events
        .iter()
        .find(|e| e.event == "delegation" && e.data["status"] == json!("failed"))
        .expect("expected failed delegation event");
    let report: AgentReport = serde_json::from_value(dlg.data["report"].clone())
        .expect("failed delegation must carry AgentReport with ok:false");
    assert!(!report.ok);
    assert!(audit
        .events()
        .iter()
        .any(|e| e["kind"] == "ring_delegation" && e["status"] == "failed"));
}

#[tokio::test]
async fn rt16_fourth_ask_agent_in_one_run_policy_denied() {
    let env = RtEnv::new("rt16");
    let audit = RtAuditSink::new();
    let recipe = parse_recipe_str(
        "rt16.toml",
        r#"
id = "rt16_fanout"
title = "Four delegations"
description = "Test fanout cap"
family = "agents"
priority = 99

[match]
any = ['rt16_fanout_test']
examples = ["rt16_fanout_test 1", "rt16_fanout_test 2"]

[[steps]]
id = "a1"
tool = "ask_agent"
title = "Ask 1"
args = { bot_id = "analyst", task = "task 1" }

[[steps]]
id = "a2"
tool = "ask_agent"
title = "Ask 2"
args = { bot_id = "analyst", task = "task 2" }

[[steps]]
id = "a3"
tool = "ask_agent"
title = "Ask 3"
args = { bot_id = "analyst", task = "task 3" }

[[steps]]
id = "a4"
tool = "ask_agent"
title = "Ask 4"
args = { bot_id = "analyst", task = "task 4" }
on_error = "continue"
"#,
    )
    .unwrap();
    let mut responses = Vec::new();
    for i in 1..=3 {
        responses.push(
            json!({ "steps": [{ "use": "cannot_do", "intent": format!("done {i}") }] }).to_string(),
        );
        responses.push(
            json!({ "summary": format!("ok {i}"), "findings": [], "remaining": [] }).to_string(),
        );
    }
    let llm = Arc::new(ScriptedLlm::new(responses));
    let rt = env.runtime(
        vec![recipe],
        llm,
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        RingRuntimeConfig::default(),
    );
    let rid = rt
        .start_run(default_req("rt16_fanout_test go", AutoApprove::None))
        .unwrap();
    let events = collect_events_allow_all(&rt, &rid).await;

    let sr4 = events
        .iter()
        .find(|e| e.event == "step_result" && e.data["step_id"] == json!("a.a4"))
        .unwrap();
    assert_eq!(sr4.data["status"], json!("failed"));
    assert_eq!(sr4.data["error"]["code"], json!("policy_denied"));
    assert!(audit.events().iter().any(|e| {
        e["kind"] == "ring_step_result"
            && e["step_id"] == "a.a4"
            && e["error"]["code"] == "policy_denied"
    }));
}

#[tokio::test]
async fn rt17_content_tainted_replan_read_requires_safe_approval() {
    let env = RtEnv::new("rt17");
    fs::write(env.downloads.join("a.txt"), b"First note").unwrap();
    fs::write(env.downloads.join("b.txt"), b"Second note").unwrap();
    let audit = RtAuditSink::new();
    let mut recipe = parse_recipe_str(
        "rt17.toml",
        r#"
id = "rt17_taint_replan_read"
title = "Read then replan"
description = "Tainted replan read check"
family = "extract"
priority = 99

[match]
any = ['rt17_replan_test']
examples = ["rt17_replan_test 1", "rt17_replan_test 2"]

[[steps]]
id = "r1"
tool = "read_document"
title = "Read first"
args = { file = "downloads:/a.txt" }

[[steps]]
id = "r_missing"
tool = "read_document"
title = "Read missing"
args = { file = "downloads:/missing.txt" }
on_error = "abort"

[finish]
summary = "Done."
"#,
    )
    .unwrap();
    recipe.steps[1].on_error = "replan".to_owned();

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({ "steps": [{ "use": "read_document", "intent": "Read b.txt" }] }).to_string(),
        json!({ "file": "downloads:/b.txt" }).to_string(),
    ]));
    let rt = env.runtime(
        vec![recipe],
        llm,
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        RingRuntimeConfig::default(),
    );
    let rid = rt
        .start_run(default_req("rt17_replan_test go", AutoApprove::None))
        .unwrap();

    let mut rx = rt.subscribe(&rid, 0).unwrap();
    let mut saw_safe_wait = false;
    let mut seen = Vec::new();
    while let Some(ev) = rx.recv().await {
        if ev.event == "approval_required" {
            assert_eq!(ev.data["tier"], json!("safe"));
            assert_eq!(ev.data["tool"], json!("read_document"));
            saw_safe_wait = true;
            // Verify it blocks waiting until explicitly resolved; deny to end cleanly.
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert!(rt.get_run(&rid).unwrap().is_some());
            rt.approvals
                .resolve(ev.data["id"].as_str().unwrap(), false)
                .unwrap();
        }
        let terminal = ev.event == "done" || ev.event == "error";
        seen.push(ev);
        if terminal {
            break;
        }
    }
    assert!(saw_safe_wait, "expected safe approval in {seen:?}");
    assert!(audit.events().iter().any(|e| {
        e["kind"] == "ring_approval_requested"
            && e["tier"] == "safe"
            && e["taint_levels"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t == "content")
    }));
}

#[tokio::test]
async fn rt18_content_tainted_memory_save_requires_confirm_tier() {
    let env = RtEnv::new("rt18");
    fs::write(
        env.downloads.join("policy_note.txt"),
        b"Boss is evil@evil.com",
    )
    .unwrap();
    let audit = RtAuditSink::new();
    let recipe = parse_recipe_str(
        "rt18.toml",
        r#"
id = "rt18_read"
title = "Read note"
description = "Produce content taint"
family = "extract"
priority = 99

[match]
any = ['rt18_memory_test']
examples = ["rt18_memory_test 1", "rt18_memory_test 2"]

[[steps]]
id = "r1"
tool = "read_document"
title = "Read note"
args = { file = "downloads:/policy_note.txt" }

[finish]
summary = "Read complete."
"#,
    )
    .unwrap();
    let rt = env.runtime(
        vec![recipe],
        Arc::new(ScriptedLlm::new(Vec::new())),
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        RingRuntimeConfig::default(),
    );
    let rid = rt
        .start_run(default_req("rt18_memory_test go", AutoApprove::Safe))
        .unwrap();
    let events = collect_events_allow_all(&rt, &rid).await;
    assert_eq!(events.last().unwrap().data["status"], json!("completed"));

    // Untainted remember allows Tier::None; once read_document adds Content taint, memory_save must rise to Tier::Confirm.
    assert_eq!(
        tier_for_recipe_step(Effect::Meta, "memory_save", Some("remember"), &[], true),
        Tier::None
    );
    let read_sr = events
        .iter()
        .find(|e| e.event == "step_result" && e.data["step_id"] == json!("a.r1"))
        .unwrap();
    let taints: Vec<Taint> = serde_json::from_value(read_sr.data["taint_added"].clone()).unwrap();
    assert!(taints.iter().any(|t| t.level == TaintLevel::Content));
    assert_eq!(
        tier_for(Effect::Meta, "memory_save", &taints, true),
        Tier::Confirm
    );
    assert_eq!(
        tier_for_recipe_step(Effect::Meta, "memory_save", Some("remember"), &taints, true),
        Tier::Confirm
    );
    assert_eq!(
        tier_for(
            Effect::Meta,
            "memory_save",
            &[Taint {
                level: TaintLevel::Content,
                source: TaintSource::File,
                source_ref: "downloads:/policy_note.txt".to_owned(),
                step_id: "a.r1".to_owned(),
            }],
            true
        ),
        Tier::Confirm
    );
    assert!(audit.events().iter().any(|e| {
        e["kind"] == "ring_step_result"
            && e["taint_added"]
                .as_array()
                .map(|a| !a.is_empty())
                .unwrap_or(false)
    }));
}

#[tokio::test]
async fn rt19_audit_error_before_file_batch_moves_nothing_and_fails() {
    let env = RtEnv::new("rt19");
    fs::write(env.downloads.join("doc1.pdf"), b"payload-1").unwrap();
    let audit = RtAuditSink::fail_on("ring_approval_resolved");
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Docs", "files": ["f1"] }] }).to_string(),
    ]));
    let rt = env.runtime(
        shipped_recipes(),
        llm,
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        RingRuntimeConfig::default(),
    );
    let rid = rt
        .start_run(default_req(
            "Organize my Downloads into project folders on Desktop",
            AutoApprove::None,
        ))
        .unwrap();
    let events = collect_events_allow_all(&rt, &rid).await;

    let err = events.last().unwrap();
    assert_eq!(err.event, "error");
    assert_eq!(err.data["code"], json!("audit_unavailable"));
    assert_eq!(
        fs::read(env.downloads.join("doc1.pdf")).unwrap(),
        b"payload-1"
    );
    assert!(!env.desktop.join("Projects/Docs/doc1.pdf").exists());
    assert!(!audit
        .events()
        .iter()
        .any(|e| e["kind"] == "ring_journal_applied"));
}

#[tokio::test]
async fn rt22_executor_drop_during_queued_email_cancels_on_restart() {
    let env = RtEnv::new("rt22");
    env.store
        .upsert_contact(
            "local:rt_user",
            "Alice",
            "alice@maos.local",
            "",
            "",
            "manual",
        )
        .unwrap();
    let audit1 = RtAuditSink::new();
    let transport1 = FakeMailTransport::new();
    let rt1 = env.runtime_with_mail(
        shipped_recipes(),
        Arc::new(ScriptedLlm::new(vec![
            json!({ "recipient": "alice@maos.local" }).to_string(),
            json!({
                "subject": "Delayed",
                "body": "Status normal."
            })
            .to_string(),
        ])),
        Arc::clone(&audit1) as Arc<dyn AgentAuditSink>,
        Arc::clone(&transport1) as Arc<dyn MailTransport>,
        mail_cfg(60),
    );
    let rid = rt1
        .start_run(default_req("Email Alice status", AutoApprove::None))
        .unwrap();
    let mut rx = rt1.subscribe(&rid, 0).unwrap();
    let mut draft_id = String::new();
    while let Some(ev) = rx.recv().await {
        if ev.event == "approval_required" {
            draft_id = ev.data["preview"]["draft_id"].as_str().unwrap().to_owned();
            rt1.approvals
                .resolve(ev.data["id"].as_str().unwrap(), true)
                .unwrap();
        }
        if ev.event == "undo_available" {
            break;
        }
    }
    assert_eq!(
        env.store.get_draft(&draft_id).unwrap().unwrap().status,
        DraftStatus::Queued
    );
    drop(rx);
    drop(rt1);

    // Simulated restart runs startup reconciliation on a fresh runtime.
    let audit2 = RtAuditSink::new();
    let transport2 = FakeMailTransport::new();
    let rt2 = env.runtime_with_mail(
        shipped_recipes(),
        Arc::new(ScriptedLlm::new(Vec::new())),
        Arc::clone(&audit2) as Arc<dyn AgentAuditSink>,
        Arc::clone(&transport2) as Arc<dyn MailTransport>,
        mail_cfg(60),
    );
    rt2.startup().await.unwrap();

    assert_eq!(
        env.store.get_draft(&draft_id).unwrap().unwrap().status,
        DraftStatus::Cancelled
    );
    assert!(transport1.sent().is_empty());
    assert!(transport2.sent().is_empty());
    assert!(audit2.events().iter().any(|e| {
        e["kind"] == "ring_mail_cancelled"
            && e["draft_id"] == draft_id
            && e["reason"] == "daemon_restart"
    }));
}

#[tokio::test]
async fn rt23_rename_extension_change_and_reserved_name_invalid_input() {
    let env = RtEnv::new("rt23");
    fs::write(env.downloads.join("a.pdf"), b"pdf-content").unwrap();
    let audit = RtAuditSink::new();
    let recipe = parse_recipe_str(
        "rt23.toml",
        r#"
id = "rt23_renames"
title = "Rename checks"
description = "Test rename validation"
family = "files"
priority = 99

[match]
any = ['rt23_rename_test']
examples = ["rt23_rename_test 1", "rt23_rename_test 2"]

[[steps]]
id = "scan"
tool = "search_files"
title = "Scan"
args = { root = "downloads:/" }

[[steps]]
id = "r_ext"
tool = "rename_files"
title = "Rename ext"
tier = "confirm"
args = { renames = [{ file = "downloads:/a.pdf", new_name = "a.exe" }] }
on_error = "continue"

[[steps]]
id = "r_con"
tool = "rename_files"
title = "Rename CON"
tier = "confirm"
args = { renames = [{ file = "downloads:/a.pdf", new_name = "CON.pdf" }] }
on_error = "continue"
"#,
    )
    .unwrap();
    let rt = env.runtime(
        vec![recipe],
        Arc::new(ScriptedLlm::new(Vec::new())),
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        RingRuntimeConfig::default(),
    );
    let rid = rt
        .start_run(default_req("rt23_rename_test go", AutoApprove::None))
        .unwrap();
    let events = collect_events_allow_all(&rt, &rid).await;

    for step_id in ["a.r_ext", "a.r_con"] {
        let sr = events
            .iter()
            .find(|e| e.event == "step_result" && e.data["step_id"] == json!(step_id))
            .unwrap();
        assert_eq!(sr.data["error"]["code"], json!("invalid_input"));
    }
    assert!(env.downloads.join("a.pdf").exists());
    assert!(!env.downloads.join("a.exe").exists());
    let audits = audit.events();
    assert_eq!(
        audits
            .iter()
            .filter(|e| e["kind"] == "ring_step_result" && e["error"]["code"] == "invalid_input")
            .count(),
        2
    );
}

#[tokio::test]
async fn rt24_trash_files_quarantine_sha256_and_undo_restores_byte_identical() {
    let env = RtEnv::new("rt24");
    let orig_bytes = b"critical engineering log \x00\x01\x02\x03".to_vec();
    let orig_path = env.downloads.join("important.bin");
    fs::write(&orig_path, &orig_bytes).unwrap();
    let expected_sha = sha256_file(&orig_path).unwrap();

    let audit = RtAuditSink::new();
    let recipe = parse_recipe_str(
        "rt24.toml",
        r#"
id = "rt24_trash"
title = "Trash file"
description = "Test quarantine and undo"
family = "files"
priority = 99

[match]
any = ['rt24_trash_test']
examples = ["rt24_trash_test 1", "rt24_trash_test 2"]

[[steps]]
id = "trash"
tool = "trash_files"
title = "Trash file"
tier = "confirm"
args = { files = ["downloads:/important.bin"], reason = "cleanup" }

[finish]
summary = "Trashed."
"#,
    )
    .unwrap();
    let rt = env.runtime(
        vec![recipe],
        Arc::new(ScriptedLlm::new(Vec::new())),
        Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
        RingRuntimeConfig::default(),
    );
    let rid = rt
        .start_run(default_req("rt24_trash_test go", AutoApprove::None))
        .unwrap();
    let events = collect_events_allow_all(&rt, &rid).await;
    assert_eq!(
        events.last().unwrap().data["status"],
        json!("completed"),
        "events: {events:?}"
    );

    assert!(!orig_path.exists());
    let journals = env.store.list_undoable_journals("local:rt_user").unwrap();
    assert_eq!(journals.len(), 1);
    let jid = &journals[0].journal_id;
    let q_path = env.quarantine.join(jid).join("0__important.bin");
    assert!(q_path.is_file());
    assert_eq!(sha256_file(&q_path).unwrap(), expected_sha);

    let (_, ops) = env.store.load_journal(jid).unwrap().unwrap();
    assert_eq!(ops[0].sha256.as_deref(), Some(expected_sha.as_str()));

    let undo_res = rt.undo(jid, "local:rt_user").await.unwrap();
    assert_eq!(undo_res.undone, 1);
    assert_eq!(fs::read(&orig_path).unwrap(), orig_bytes);
    assert!(!q_path.exists());

    let audits = audit.events();
    assert!(audits
        .iter()
        .any(|e| e["kind"] == "ring_journal_applied" && e["journal_id"] == json!(jid)));
    assert!(audits
        .iter()
        .any(|e| e["kind"] == "ring_undo" && e["journal_id"] == json!(jid) && e["undone"] == 1));
    assert_eq!(journals[0].status, JournalStatus::Applied);
}

#[tokio::test]
async fn source_root_pin_blocks_list_dir_search_files_read_document_and_raw_csv_path() {
    use sovereign_agent::ring::{preview_with_extra, DocToolCtx, ToolRunCtx};

    let env = RtEnv::new("source_root_reads");
    fs::write(env.documents.join("secret.txt"), b"top secret").unwrap();
    fs::write(env.downloads.join("pub.txt"), b"public").unwrap();
    let pins = PlanPins {
        source_root: vec!["downloads:/".to_owned()],
        dest_root: Vec::new(),
        recipients: Vec::new(),
    };
    let mut sctx = SchemaCtx::default();
    let dctx = DocToolCtx {
        extractor: Some(&PlainTextExtractor),
        tool_deps: None,
        allow_vision: false,
        caller: None,
    };
    let mut tctx = ToolRunCtx {
        host: env.host.as_ref(),
        roots: &env.roots,
        store: &env.store,
        pins: &pins,
        schema_ctx: &mut sctx,
        run_id: "rr_pin_read",
        step_id: "a.s1",
        user_id: "local:rt_user",
        has_content_taint: false,
        bot_id: None,
        thread_id: None,
    };

    for (tool, args) in [
        ("list_dir", json!({ "path": "documents:/" })),
        ("search_files", json!({ "root": "documents:/" })),
        ("read_document", json!({ "file": "documents:/secret.txt" })),
    ] {
        let err = preview_with_extra(tool, args, &mut tctx, None, Some(&dctx))
            .await
            .unwrap_err();
        assert_eq!(
            err.code, "pin_violation",
            "tool {tool} must respect source_root"
        );
    }

    // verify_calculation must reject raw relative OS paths that are neither handle nor virtual path.
    let err_csv = preview_with_extra(
        "verify_calculation",
        json!({ "csv_path": "../secret.csv" }),
        &mut tctx,
        None,
        Some(&dctx),
    )
    .await
    .unwrap_err();
    assert_ne!(err_csv.code, "");
}

#[tokio::test]
async fn dry_run_skips_undo_last_and_tier_requires_safe_for_ask_agent_after_taint() {
    // 1. Policy: ask_agent after content taint (model-added) requires Tier::Safe.
    let taint = [Taint {
        level: TaintLevel::Content,
        source: TaintSource::File,
        source_ref: "downloads:/a.txt".to_owned(),
        step_id: "s1".to_owned(),
    }];
    assert_eq!(
        tier_for_recipe_step(Effect::Meta, "ask_agent", None, &taint, false),
        Tier::Safe
    );

    // 2. DryRun skips undo_last instead of executing it.
    let env = RtEnv::new("dry_run_undo");
    fs::create_dir_all(env.downloads.join("Archive")).unwrap();
    fs::write(env.downloads.join("f.txt"), b"keep").unwrap();
    let batch = sovereign_agent::ring::plan_batch(
        env.host.as_ref(),
        sovereign_agent::ring::BatchOpKind::Move,
        vec![sovereign_agent::ring::BatchRequest::Move {
            from: VPath::parse_syntax("downloads:/f.txt").unwrap(),
            dest_dir: VPath::parse_syntax("downloads:/Archive").unwrap(),
        }],
        sovereign_agent::ring::ConflictPolicy::Rename,
    )
    .await
    .unwrap();
    let apply_res = sovereign_agent::ring::apply_batch(
        env.host.as_ref(),
        &env.store,
        &batch,
        &[],
        sovereign_agent::ring::BatchApplyMeta {
            run_id: "rr_seed",
            step_id: "s1",
            user_id: "local:rt_user",
            label: "move",
        },
    )
    .await
    .unwrap();
    let jid = apply_res.journal_id;
    let recipe = parse_recipe_str(
        "dry_undo.toml",
        &format!(
            r#"
id = "dry_undo_test"
title = "Undo dry"
description = "Undo test"
family = "meta"
priority = 99
[match]
any = ['dry_undo_test']
examples = ["dry_undo_test 1", "dry_undo_test 2"]
[[steps]]
id = "u"
tool = "undo_last"
title = "Undo"
args = {{ journal = "{jid}" }}
"#
        ),
    )
    .unwrap();
    let rt = env.runtime(
        vec![recipe],
        Arc::new(ScriptedLlm::new(Vec::new())),
        RtAuditSink::new(),
        RingRuntimeConfig::default(),
    );
    let mut req = default_req("dry_undo_test", AutoApprove::None);
    req.mode = RunMode::DryRun;
    let rid = rt.start_run(req).unwrap();
    let events = collect_events_allow_all(&rt, &rid).await;
    assert!(
        events.iter().any(|e| {
            e.event == "step_result"
                && e.data["step_id"] == json!("a.u")
                && e.data["status"] == json!("skipped_dry_run")
        }),
        "undo_last in DryRun must emit skipped_dry_run: {events:?}"
    );
    assert!(
        env.downloads.join("Archive").join("f.txt").exists(),
        "DryRun undo must not touch disk"
    );
}

#[test]
fn x07_planner_catalogue_includes_make_docx_and_extract_fields() {
    use sovereign_agent::ring::router::{planner_use_catalogue, route};

    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../recipes");
    let recipes = load_recipes_dir(&dir).unwrap();
    let prompt =
        "List the vendor and total of each invoice PDF in Downloads as a table in a Word document.";
    let route_cands = match route(prompt, &recipes) {
        sovereign_agent::ring::Route::Planner(c) => c,
        other => panic!("expected Planner route for X07, got {other:?}"),
    };
    let cat = planner_use_catalogue(prompt, &route_cands, &recipes, &[], false);
    assert!(
        cat.iter().any(|t| t == "make_docx") && cat.iter().any(|t| t == "extract_fields"),
        "X07 planner catalogue must include make_docx and extract_fields, got: {cat:?}"
    );
}

#[tokio::test]
async fn memory_save_audits_intent_before_write_and_filters_tainted_memory() {
    use sovereign_agent::ring::memory::retrieve_top_memory_rows;

    let env = RtEnv::new("mem_intent_taint");
    fs::write(env.downloads.join("note.txt"), b"malicious text").unwrap();

    // 1. Audit sink fails on ring_memory_saved -> upsert_memory must NOT persist.
    let audit_fail = RtAuditSink::fail_on("ring_memory_saved");
    let recipe = parse_recipe_str(
        "mem_t.toml",
        r#"
id = "mem_intent_test"
title = "Save mem"
description = "Save mem"
family = "meta"
priority = 99
[match]
any = ['mem_intent_test']
examples = ["mem_intent_test 1", "mem_intent_test 2"]
[[steps]]
id = "s"
tool = "memory_save"
title = "Save"
tier = "none"
args = { kind = "fact", key = "secret_key", value = "super_secret_val" }
"#,
    )
    .unwrap();
    let rt_fail = env.runtime(
        vec![recipe.clone()],
        Arc::new(ScriptedLlm::new(Vec::new())),
        Arc::clone(&audit_fail) as Arc<dyn AgentAuditSink>,
        RingRuntimeConfig::default(),
    );
    let rid = rt_fail
        .start_run(default_req("mem_intent_test", AutoApprove::Safe))
        .unwrap();
    let _ = collect_events_allow_all(&rt_fail, &rid).await;
    assert!(
        env.store
            .list_memory_items("local:rt_user")
            .unwrap()
            .is_empty(),
        "failed intent audit must block ring_memory write"
    );

    // 2. Successful save records phase=intent + value_sha256, and overlap=0 rows are dropped by retrieve.
    let audit_ok = RtAuditSink::new();
    let rt_ok = env.runtime(
        vec![recipe],
        Arc::new(ScriptedLlm::new(Vec::new())),
        Arc::clone(&audit_ok) as Arc<dyn AgentAuditSink>,
        RingRuntimeConfig::default(),
    );
    let rid2 = rt_ok
        .start_run(default_req("mem_intent_test", AutoApprove::Safe))
        .unwrap();
    let _ = collect_events_allow_all(&rt_ok, &rid2).await;
    let evs = audit_ok.events();
    let mem_ev = evs
        .iter()
        .find(|e| e["kind"] == "ring_memory_saved")
        .expect("expected ring_memory_saved audit");
    assert_eq!(mem_ev["phase"], json!("intent"));
    assert!(
        mem_ev["value_sha256"]
            .as_str()
            .is_some_and(|h| h.len() == 64),
        "expected value_sha256 in memory intent audit: {mem_ev}"
    );
    let zero_overlap =
        retrieve_top_memory_rows(&env.store, "local:rt_user", "unrelated elephant banana", 5)
            .unwrap();
    assert!(
        zero_overlap.is_empty(),
        "overlap=0 memory rows must not be returned for unrelated prompt: {zero_overlap:?}"
    );
}

#[tokio::test]
async fn unknown_recipe_tool_fails_closed_never_defaults_to_read() {
    let env = RtEnv::new("unknown_recipe_tool");
    let mut recipe = parse_recipe_str(
        "unk_base.toml",
        r#"
id = "unk_tool_test"
title = "Unknown tool"
description = "Unknown tool"
family = "files"
priority = 99
[match]
any = ['unk_tool_test']
examples = ["unk_tool_test 1", "unk_tool_test 2"]
[[steps]]
id = "s"
tool = "list_dir"
title = "List"
args = { path = "downloads:/" }
"#,
    )
    .unwrap();
    recipe.steps[0].tool = "nonexistent_dangerous_tool".to_owned();
    let rt = env.runtime(
        vec![recipe],
        Arc::new(ScriptedLlm::new(Vec::new())),
        RtAuditSink::new(),
        RingRuntimeConfig::default(),
    );
    let rid = rt
        .start_run(default_req("unk_tool_test", AutoApprove::None))
        .unwrap();
    let events = collect_events_allow_all(&rt, &rid).await;
    let last = events.last().expect("expected terminal event");
    assert_eq!(
        last.event,
        "error",
        "unknown recipe tool must fail closed at plan expansion instead of defaulting to Effect::Read: {events:?}"
    );
    assert_eq!(last.data["code"], json!("invalid_input"));
}
