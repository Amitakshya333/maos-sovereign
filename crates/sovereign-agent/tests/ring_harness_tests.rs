#[path = "common/scripted_llm.rs"]
mod scripted_llm;

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Local, NaiveDate, Utc};
use scripted_llm::ScriptedLlm;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sovereign_agent::ring::{
    has_external_destination, load_recipes_dir, merge_vpath_slot_pin, parse_recipe_str,
    pin_explicit_slot_values, render_args_map, render_string, resolve_contact_words, route,
    sha256_file, AppliedOp, AutoApprove, ContactResolution, FileHost, FileMeta, FileOp,
    JournalStatus, LocalFileHost, OpOutcome, Recipe, RingEvent, RingResult, RingRoots, RingRuntime,
    RingRuntimeConfig, RingStore, RootInfo, Route, RunMode, RunStatus, SearchOutcome, SearchQuery,
    SlotDef, StartRun, TemplateCtx, VPath,
};
use sovereign_agent::{AgentAuditSink, AgentLlm, ApprovalHub};
use sovereign_llm::{CompletionOptions, CompletionResponse};
use sovereign_types::{ChatMessage, ModelRole, Result as SovResult, SovereignError};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use tokio::sync::{mpsc, Notify};
use uuid::Uuid;

struct HarnessEnv {
    root: PathBuf,
    desktop: PathBuf,
    downloads: PathBuf,
    documents: PathBuf,
    workspace: PathBuf,
    data_dir: PathBuf,
    quarantine: PathBuf,
}

impl HarnessEnv {
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("maos_ring_harness_{}", Uuid::new_v4().simple()));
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

impl Drop for HarnessEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[derive(Default)]
struct MemAuditSink {
    events: Mutex<Vec<Value>>,
    fail_on_kind: Mutex<Option<String>>,
}

impl MemAuditSink {
    fn new() -> Self {
        Self::default()
    }

    fn fail_on(kind: &str) -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            fail_on_kind: Mutex::new(Some(kind.to_owned())),
        }
    }

    fn events(&self) -> Vec<Value> {
        self.events.lock().unwrap().clone()
    }
}

impl AgentAuditSink for MemAuditSink {
    fn record_event(&self, payload: Value) -> SovResult<u64> {
        if let Some(target) = self.fail_on_kind.lock().unwrap().as_deref() {
            if payload.get("kind").and_then(|v| v.as_str()) == Some(target) {
                return Err(SovereignError::Io("simulated audit disk failure".into()));
            }
        }
        let mut g = self.events.lock().unwrap();
        g.push(payload);
        Ok(g.len() as u64)
    }
}

fn shipped_recipes_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("recipes")
}

fn load_shipped_recipes() -> Vec<Recipe> {
    load_recipes_dir(&shipped_recipes_dir()).unwrap()
}

fn tree_hash(root: &Path) -> String {
    fn collect(base: &Path, cur: &Path, items: &mut Vec<(String, Option<String>)>) {
        let mut entries: Vec<_> = fs::read_dir(cur).unwrap().filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let p = entry.path();
            let rel = p
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let meta = fs::symlink_metadata(&p).unwrap();
            if meta.is_dir() {
                items.push((format!("D:{rel}"), None));
                collect(base, &p, items);
            } else {
                items.push((format!("F:{rel}"), Some(sha256_file(&p).unwrap())));
            }
        }
    }

    let mut items = Vec::new();
    collect(root, root, &mut items);
    let mut hasher = Sha256::new();
    for (k, h) in items {
        hasher.update(k.as_bytes());
        hasher.update(b"|");
        if let Some(h) = h {
            hasher.update(h.as_bytes());
        }
        hasher.update(b"\n");
    }
    hex::encode(hasher.finalize())
}

fn make_runtime(
    env: &HarnessEnv,
    recipes: Vec<Recipe>,
    llm: Arc<dyn AgentLlm>,
    audit: Arc<dyn AgentAuditSink>,
    timeout_secs: u64,
) -> Arc<RingRuntime> {
    Arc::new(RingRuntime::new(
        env.store(),
        env.host(),
        Arc::new(env.roots()),
        env.quarantine.clone(),
        recipes,
        llm,
        Arc::new(ApprovalHub::new()),
        audit,
        RingRuntimeConfig {
            approval_timeout_secs: timeout_secs,
            ..RingRuntimeConfig::default()
        },
    ))
}

async fn collect_events_auto_approve(
    rt: &Arc<RingRuntime>,
    run_id: &str,
    allow_decision: Option<bool>,
) -> Vec<RingEvent> {
    let mut rx = rt.subscribe(run_id, 0).unwrap();
    let mut out = Vec::new();
    while let Some(ev) = rx.recv().await {
        if ev.event == "approval_required" {
            if let Some(allow) = allow_decision {
                let aid = ev.data["id"].as_str().unwrap();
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

fn default_start_run(prompt: &str) -> StartRun {
    StartRun {
        prompt: prompt.to_owned(),
        attachments: Vec::new(),
        mode: RunMode::Run,
        auto_approve: AutoApprove::None,
        user_id: "local:test".to_owned(),
        client: "cli".to_owned(),
        thread_id: None,
        ..StartRun::default()
    }
}

#[test]
fn all_shipped_recipes_load_and_validate() {
    let recipes = load_shipped_recipes();
    assert_eq!(recipes.len(), 24);
    for r in &recipes {
        assert!(r.valid, "recipe '{}' should be valid", r.id);
    }
}

#[test]
fn recipe_loader_rejects_unknown_tool_and_bad_template_ref() {
    let bad_tool = r#"
id = "bad_tool_recipe"
title = "Bad tool"
description = "Uses bogus tool"
family = "files"
priority = 10

[match]
any = ['\bbogus\b']
examples = ["run bogus one", "run bogus two"]

[[steps]]
id = "s1"
tool = "bogus_nonexistent_tool"
title = "Bogus"
args = {}
"#;
    let err1 = parse_recipe_str("bad_tool.toml", bad_tool).unwrap_err();
    assert!(
        err1.message.contains("steps[0].tool"),
        "expected field name in error: {err1}"
    );

    let bad_tpl = r#"
id = "bad_tpl_recipe"
title = "Bad template"
description = "References unknown slot"
family = "files"
priority = 10

[match]
any = ['\bbadtpl\b']
examples = ["run badtpl one", "run badtpl two"]

[[steps]]
id = "s1"
tool = "search_files"
title = "Find"
args = { root = "{{slots.nonexistent}}" }
"#;
    let err2 = parse_recipe_str("bad_tpl.toml", bad_tpl).unwrap_err();
    assert!(
        err2.message.contains("steps[0].args.root"),
        "expected field name in error: {err2}"
    );
}

#[test]
fn router_one_match_is_recipe_two_matches_or_conjunction_is_planner_none_is_chat() {
    let recipes = load_shipped_recipes();

    assert_eq!(
        route(
            "Organize my Downloads into project folders on the Desktop",
            &recipes
        ),
        Route::Recipe("file_organize".into())
    );

    // Two recipes match ("find" + "trash") -> Planner
    match route("Find invoices and delete old files in Downloads", &recipes) {
        Route::Planner(cands) => assert!(cands.len() >= 2),
        other => panic!("expected Planner, got {other:?}"),
    }

    // One recipe match + conjunction + verb within 6 words -> Planner
    match route("Organize my Downloads, and then rename the files", &recipes) {
        Route::Planner(cands) => assert!(!cands.is_empty()),
        other => panic!("expected Planner for conjunction, got {other:?}"),
    }

    // Zero hits -> Chat
    assert_eq!(
        route("What is the safe bearing temperature threshold?", &recipes),
        Route::Chat
    );
}

#[test]
fn row1_router_routes_new_and_existing_prompt_shapes() {
    let recipes = load_shipped_recipes();
    let single = |prompt: &str| match route(prompt, &recipes) {
        Route::Recipe(id) => id,
        other => panic!("expected single recipe for {prompt:?}, got {other:?}"),
    };
    assert_eq!(
        single("Put the Gamma checklist CSV from Downloads into a spreadsheet."),
        "table_to_sheet"
    );
    assert_eq!(
        single("Make a spreadsheet from the P-12 readings CSV in Documents/logs and tell me how many readings there are."),
        "table_to_sheet"
    );
    assert_eq!(
        single("Extract the quote number and the amount from the Beta vendor quote in Downloads."),
        "doc_extract_answer"
    );
    assert_eq!(
        single("How many invoices are in Downloads, and what is their combined total?"),
        "doc_extract_answer"
    );
    // Spreadsheet questions read the table (facts carry code-computed sums).
    assert_eq!(
        single("What is the total cost in the Alpha budget spreadsheet in Downloads?"),
        "sheet_answer"
    );
    assert_eq!(
        single("How many readings are in the P-12 CSV in Documents/logs?"),
        "sheet_answer"
    );
    assert_eq!(
        single("Create folders named Inbox, Archive and Review on my Desktop."),
        "make_dirs"
    );
    assert_eq!(
        single("Tell me the three most recently changed files in Documents."),
        "what_changed"
    );
    // Unchanged singles: spreadsheet outputs stay extract, delegation stays agents.
    assert_eq!(
        single("Extract the report date from each weekly status file in Documents/Weekly into a spreadsheet."),
        "extract_to_xlsx"
    );
    assert_eq!(
        single("Extract the totals from the invoice PDFs in Downloads into a spreadsheet and save it to my Desktop."),
        "extract_to_xlsx"
    );
    assert_eq!(
        single("Extract the invoice number and total from invoice_INV-1041.pdf in Downloads into a spreadsheet."),
        "extract_to_xlsx"
    );
    // A01 routes extract; the executor diverts explicit delegation to delegate_direct.
    assert_eq!(
        single("Ask the analyst to extract the totals from the three invoice PDFs in Downloads and tell me the sum."),
        "extract_to_xlsx"
    );
    assert_eq!(
        single("Archive the monthly reports in Documents/Reports into a zip file."),
        "file_archive"
    );
    assert_eq!(
        single("What changed in my Downloads and Documents since last week?"),
        "what_changed"
    );
    // External destinations always plan so local steps run plus a fixed cannot_do.
    match route(
        "Convert the Gamma safety audit PDF in Downloads to a presentation and upload it to SharePoint.",
        &recipes,
    ) {
        Route::Planner(_) => {}
        other => panic!("expected Planner for external target, got {other:?}"),
    }
    match route(
        "Organize the files in Downloads into project folders on my Desktop, extract the totals from all five invoices into a spreadsheet, and email the summary to my supervisor.",
        &recipes,
    ) {
        Route::Recipe(id) => {
            // Flagship 3-part shape runs the deterministic composite (R1.11).
            assert_eq!(id, "demo_organize_extract_email");
        }
        other => panic!("expected composite recipe for R01, got {other:?}"),
    }
    // S02 shape stays Planner with a lean candidate list: the composite adds
    // no verbs, so it never crowds the planner catalogue.
    match route(
        "Summarize the emails I received this week and email the summary to my supervisor.",
        &recipes,
    ) {
        Route::Planner(cands) => {
            assert!(!cands.iter().any(|c| c == "demo_organize_extract_email"));
        }
        other => panic!("expected Planner for S02 shape, got {other:?}"),
    }
    // F06 shape runs the deterministic recipe despite trash/find verb hits.
    match route(
        "Find duplicate files in Downloads and move the extra copies to trash.",
        &recipes,
    ) {
        Route::Recipe(id) => assert_eq!(id, "file_dedupe"),
        other => panic!("expected file_dedupe recipe for F06, got {other:?}"),
    }
    // Dedupe + email combinations still plan.
    match route(
        "Find duplicate files in Downloads and email me the list.",
        &recipes,
    ) {
        Route::Planner(_) => {}
        other => panic!("expected Planner for dedupe+email, got {other:?}"),
    }
    // R04 shape runs weekly_report despite file_find/email_compose verb hits.
    match route(
        "Draft a weekly report from this week's Documents and email it as a docx to my supervisor.",
        &recipes,
    ) {
        Route::Recipe(id) => assert_eq!(id, "weekly_report"),
        other => panic!("expected weekly_report recipe for R04, got {other:?}"),
    }
    // Weekly + any other recipe co-match still plans.
    match route(
        "Draft the weekly report from Documents and tell me what changed since last week.",
        &recipes,
    ) {
        Route::Planner(_) => {}
        other => panic!("expected Planner for weekly+what_changed, got {other:?}"),
    }
}

#[test]
fn row1_merge_vpath_slot_pin_prefers_prompt_root_keeps_model_rel() {
    // Prompt root wins over a wrong model root; prompt rel wins outright.
    assert_eq!(
        merge_vpath_slot_pin(&json!("documents:/Reports"), Some(&json!("downloads:/"))),
        json!("documents:/Reports")
    );
    // Bare prompt pin keeps a specific model rel on the same root.
    assert_eq!(
        merge_vpath_slot_pin(&json!("downloads:/"), Some(&json!("downloads:/Invoices"))),
        json!("downloads:/Invoices")
    );
    // Model rel from a different root is discarded.
    assert_eq!(
        merge_vpath_slot_pin(&json!("downloads:/"), Some(&json!("desktop:/Projects"))),
        json!("downloads:/")
    );
    // Missing model value keeps the pin as-is.
    assert_eq!(
        merge_vpath_slot_pin(&json!("desktop:/Projects"), None),
        json!("desktop:/Projects")
    );
}

#[test]
fn row1_pin_explicit_slot_values() {
    let recipes = load_shipped_recipes();
    let roots = vec![
        "downloads".to_owned(),
        "documents".to_owned(),
        "desktop".to_owned(),
    ];
    let pins_for = |id: &str, prompt: &str| {
        let rec = recipes.iter().find(|r| r.id == id).unwrap();
        pin_explicit_slot_values(prompt, rec, &roots)
    };
    let pins = pins_for(
        "file_archive",
        "Archive the monthly reports in Documents/Reports into a zip file.",
    );
    assert_eq!(pins["source"], json!("documents:/Reports"));
    assert!(!pins.contains_key("archive"));
    let pins = pins_for(
        "file_organize",
        "Organize the files in Downloads into project folders on my Desktop.",
    );
    assert_eq!(pins["source"], json!("downloads:/"));
    assert_eq!(pins["dest"], json!("desktop:/Projects"));
    let pins = pins_for(
        "file_organize",
        "Move the files in the \"From Manager\" folder in Downloads to Desktop/Projects, one folder per project.",
    );
    assert_eq!(pins["dest"], json!("desktop:/Projects"));
    let pins = pins_for(
        "file_rename",
        "Rename the invoice PDFs in Downloads so each name starts with 2026-11_.",
    );
    assert_eq!(pins["prefix"], json!("2026-11_"));
    assert_eq!(pins["name_filter"], json!("invoice"));
    let pins = pins_for(
        "what_changed",
        "Tell me the three most recently changed files in Documents.",
    );
    assert_eq!(pins["limit"], json!(3));
    assert_eq!(pins["roots"], json!("documents"));
    let pins = pins_for(
        "what_changed",
        "What changed in my Downloads and Documents since last week?",
    );
    assert_eq!(pins["roots"], json!("downloads,documents"));
    assert!(!pins.contains_key("limit"));
    let pins = pins_for(
        "email_summarize",
        "Summarize the emails I received this week and email the summary to my supervisor.",
    );
    assert_eq!(pins["query"], json!(""));
    let expected_since = (Utc::now() - ChronoDuration::days(7))
        .format("%Y-%m-%d")
        .to_string();
    assert_eq!(pins["since"], json!(expected_since));
    let pins = pins_for(
        "email_summarize",
        "Summarize the email thread about the Q3 budget review.",
    );
    assert!(!pins.contains_key("query"));
    assert!(!pins.contains_key("since"));
    let pins = pins_for(
        "extract_to_xlsx",
        "Extract the totals from the invoice PDFs in Downloads into a spreadsheet and save it to my Desktop.",
    );
    assert_eq!(pins["save_to"], json!("desktop:/"));
    let pins = pins_for(
        "extract_to_xlsx",
        "Extract the invoice number, vendor, date and total from the invoice PDFs in Downloads into a spreadsheet.",
    );
    assert!(!pins.contains_key("save_to"));
    let pins = pins_for(
        "doc_extract_answer",
        "What is the total cost in the Alpha budget spreadsheet in Downloads?",
    );
    assert_eq!(pins["name_filter"], json!("budget"));
    let pins = pins_for(
        "doc_extract_answer",
        "How many invoices are in Downloads, and what is their combined total?",
    );
    assert_eq!(pins["name_filter"], json!("inv"));
    let pins = pins_for(
        "demo_organize_extract_email",
        "Organize the files in Downloads into project folders on my Desktop, extract the totals from all five invoices into a spreadsheet, and email the summary to my supervisor.",
    );
    assert_eq!(pins["source"], json!("downloads:/"));
    assert_eq!(pins["dest"], json!("desktop:/Projects"));
    assert_eq!(pins["recipient"], json!("supervisor"));
    assert!(
        has_external_destination("Convert the Gamma safety audit PDF in Downloads to a presentation and upload it to SharePoint.")
    );
    assert!(!has_external_destination(
        "Email my supervisor that the P-12 bearing replacement is finished."
    ));
}

#[test]
fn row1_render_string_resolves_dotted_fact_keys() {
    let slots: BTreeMap<String, Value> = BTreeMap::new();
    let slot_defs: BTreeMap<String, SlotDef> = BTreeMap::new();
    let step_outputs: BTreeMap<String, Value> = BTreeMap::new();
    let facts: BTreeMap<String, String> = BTreeMap::from([
        ("t1.sum.total".to_owned(), "57744.75".to_owned()),
        ("plain".to_owned(), "x".to_owned()),
    ]);
    let ctx = TemplateCtx {
        slots: &slots,
        slot_defs: &slot_defs,
        step_outputs: &step_outputs,
        facts: &facts,
        run_user: "local:test",
        run_date: "2026-12-04",
    };
    assert_eq!(
        render_string("Combined total: {{facts.t1.sum.total}}", &ctx).unwrap(),
        "Combined total: 57744.75"
    );
    assert_eq!(render_string("v={{facts.plain}}", &ctx).unwrap(), "v=x");
}

#[test]
fn row1_weekly_report_draft_renders_without_model_fill() {
    // R04 flaked when the model invented dates in the cover-email subject; the
    // draft step must resolve fully from slots plus the doc artifact (no fill).
    let recipes = load_shipped_recipes();
    let weekly = recipes.iter().find(|r| r.id == "weekly_report").unwrap();
    let draft = weekly.steps.iter().find(|s| s.id == "draft").unwrap();
    assert!(draft.fill.is_empty(), "draft must not need model fill");
    let slots: BTreeMap<String, Value> =
        BTreeMap::from([("recipient".to_owned(), json!("priya.nair@plant.local"))]);
    let slot_defs: BTreeMap<String, SlotDef> = BTreeMap::new();
    let step_outputs: BTreeMap<String, Value> = BTreeMap::from([(
        "doc".to_owned(),
        json!({ "artifact": { "id": "art_docx_test123" } }),
    )]);
    let facts: BTreeMap<String, String> = BTreeMap::new();
    let ctx = TemplateCtx {
        slots: &slots,
        slot_defs: &slot_defs,
        step_outputs: &step_outputs,
        facts: &facts,
        run_user: "local:test",
        run_date: "2026-12-04",
    };
    let rendered = render_args_map(&draft.args, &ctx).unwrap();
    assert_eq!(rendered["subject"], json!("Weekly report"));
    assert_eq!(
        rendered["body"],
        json!("Please find the weekly report attached.")
    );
    assert_eq!(
        rendered["attachments"],
        json!(["artifact:/art_docx_test123"])
    );
    assert_eq!(rendered["to"], json!(["priya.nair@plant.local"]));
}

#[test]
fn row1_supervisor_role_resolves_to_seeded_contact() {
    let dir = std::env::temp_dir().join(format!(
        "maos_ring_contact_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    let store = RingStore::open(dir.join("ring.sqlite")).unwrap();
    for (name, email, role) in [
        ("Priya Nair", "priya.nair@plant.local", "supervisor"),
        ("R. Mehta", "r.mehta@plant.local", "manager"),
        ("Accounts Team", "accounts@plant.local", "accounts"),
    ] {
        store
            .upsert_contact("local:test", name, email, role, "", "manual")
            .unwrap();
    }
    match resolve_contact_words(&store, "local:test", "supervisor").unwrap() {
        ContactResolution::One(c) => assert_eq!(c.email, "priya.nair@plant.local"),
        other => panic!("expected One(priya), got {other:?}"),
    }
    match resolve_contact_words(&store, "local:test", "my supervisor").unwrap() {
        ContactResolution::One(c) => assert_eq!(c.email, "priya.nair@plant.local"),
        other => panic!("expected One(priya), got {other:?}"),
    }
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn row1_only_when_slot_records_done_without_acting() {
    let env = HarnessEnv::new();
    fs::write(env.downloads.join("a.txt"), b"a").unwrap();
    let recipe = parse_recipe_str(
        "cond.toml",
        r#"
id = "cond_skip_test"
title = "Conditional skip"
description = "One normal step plus one conditional step"
family = "files"
priority = 50

[match]
any = ['condskiptest']
examples = ["condskiptest one", "condskiptest two"]

[slots.opt]
type = "string"
required = false
description = "Unset means skip the maybe step"

[[steps]]
id = "scan"
tool = "search_files"
title = "Scan downloads"
args = { root = "downloads:/", recursive = false, limit = 10 }

[[steps]]
id = "maybe"
tool = "list_dir"
title = "Maybe list"
args = { path = "downloads:/", depth = 1 }
only_when_slot = "opt"
"#,
    )
    .unwrap();
    let audit = Arc::new(MemAuditSink::new());
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({ "opt": null }).to_string(),
        "Done.".to_owned(),
    ]));
    let rt = make_runtime(&env, vec![recipe], llm, audit.clone(), 30);
    let run_id = rt.start_run(default_start_run("condskiptest one")).unwrap();
    let events = collect_events_auto_approve(&rt, &run_id, Some(true)).await;
    let done = events.iter().find(|e| e.event == "done").unwrap();
    assert_eq!(done.data["status"], "completed");
    assert!(events.iter().any(|e| e.event == "step_result"
        && e.data["step_id"] == "a.maybe"
        && e.data["status"] == "done"));
    assert!(audit
        .events()
        .iter()
        .any(|e| e["kind"] == "ring_step_result"
            && e["step_id"] == "a.maybe"
            && e["skipped_optional"] == true));
}

#[tokio::test]
async fn pinned_slots_are_filled_before_any_tool_runs() {
    let env = HarnessEnv::new();
    fs::write(env.downloads.join("secret_fixture_name_99.pdf"), b"pdf").unwrap();

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Alpha", "files": ["f1"] }] }).to_string(),
    ]));

    let rt = make_runtime(
        &env,
        load_shipped_recipes(),
        llm.clone(),
        Arc::new(MemAuditSink::new()),
        30,
    );
    let run_id = rt
        .start_run(default_start_run(
            "Organize my Downloads into project folders on the Desktop",
        ))
        .unwrap();
    let _events = collect_events_auto_approve(&rt, &run_id, Some(true)).await;

    let reqs = llm.requests();
    assert!(!reqs.is_empty());
    let first_prompt_text: String = reqs[0]
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(first_prompt_text.contains("Organize my Downloads"));
    assert!(!first_prompt_text.contains("secret_fixture_name_99.pdf"));
}

#[tokio::test]
async fn args_schema_enum_lists_only_handles_of_this_run() {
    let env = HarnessEnv::new();
    fs::write(env.downloads.join("alpha.pdf"), b"a").unwrap();
    fs::write(env.downloads.join("beta.pdf"), b"b").unwrap();

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Alpha", "files": ["f1", "f2"] }] }).to_string(),
    ]));

    let rt = make_runtime(
        &env,
        load_shipped_recipes(),
        llm.clone(),
        Arc::new(MemAuditSink::new()),
        30,
    );
    let run_id = rt
        .start_run(default_start_run(
            "Organize my Downloads into project folders on the Desktop",
        ))
        .unwrap();
    let _events = collect_events_auto_approve(&rt, &run_id, Some(true)).await;

    let reqs = llm.requests();
    assert_eq!(reqs.len(), 3);
    let move_schema = reqs[2].json_schema.as_ref().unwrap();
    assert_eq!(
        move_schema["properties"]["groups"]["items"]["properties"]["files"]["items"]["enum"],
        json!(["f1", "f2"])
    );
}

#[tokio::test]
async fn file_organize_emits_events_in_contract_order() {
    let env = HarnessEnv::new();
    fs::write(env.downloads.join("inv.pdf"), b"pdf").unwrap();

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Invoices", "files": ["f1"] }] }).to_string(),
    ]));

    let rt = make_runtime(
        &env,
        load_shipped_recipes(),
        llm,
        Arc::new(MemAuditSink::new()),
        30,
    );
    let run_id = rt
        .start_run(default_start_run(
            "Organize my Downloads into project folders on the Desktop",
        ))
        .unwrap();
    let all_events = collect_events_auto_approve(&rt, &run_id, Some(true)).await;
    assert!(all_events.iter().any(|e| e.event == "thinking"));
    let events: Vec<_> = all_events.into_iter().filter(|e| e.seq > 0).collect();

    // Preserve exact C4 sequence invariant while allowing additive Coworker P3.2 events.
    let c4_names: Vec<&str> = events
        .iter()
        .map(|e| e.event.as_str())
        .filter(|n| {
            !matches!(
                *n,
                "card"
                    | "inbox_item"
                    | "reply"
                    | "activity_summary"
                    | "thread_files"
                    | "memory_changed"
            )
        })
        .collect();
    assert_eq!(
        c4_names,
        vec![
            "run_started",
            "route",
            "plan",
            "checkpoint",
            "step_started",
            "tool_call",
            "step_result",
            "checkpoint",
            "step_started",
            "tool_call",
            "step_result",
            "checkpoint",
            "step_started",
            "tool_call",
            "approval_required",
            "approval_resolved",
            "step_result",
            "undo_available",
            "checkpoint",
            "done",
        ]
    );
    assert!(events
        .iter()
        .any(|e| e.event == "card" && e.data["status"] == json!("pending")));
    assert!(events
        .iter()
        .any(|e| e.event == "card" && e.data["status"] == json!("resolved")));
    assert!(events.iter().any(|e| e.event == "inbox_item"));
    assert!(events.iter().any(|e| e.event == "reply"));
    assert!(events.iter().any(|e| e.event == "activity_summary"));

    for (i, ev) in events.iter().enumerate() {
        assert_eq!(ev.seq, (i + 1) as i64);
    }
}

#[tokio::test]
async fn allow_applies_batch_and_done_is_completed() {
    let env = HarnessEnv::new();
    fs::write(env.downloads.join("doc1.pdf"), b"payload-1").unwrap();

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Docs", "files": ["f1"] }] }).to_string(),
    ]));

    let rt = make_runtime(
        &env,
        load_shipped_recipes(),
        llm,
        Arc::new(MemAuditSink::new()),
        30,
    );
    let run_id = rt
        .start_run(default_start_run(
            "Organize my Downloads into project folders on the Desktop",
        ))
        .unwrap();
    let events = collect_events_auto_approve(&rt, &run_id, Some(true)).await;

    assert!(env.desktop.join("Projects/Docs/doc1.pdf").exists());
    assert!(!env.downloads.join("doc1.pdf").exists());
    let done = events.last().unwrap();
    assert_eq!(done.event, "done");
    assert_eq!(done.data["status"], json!("completed"));

    let journals = rt.list_undo("local:test").unwrap();
    assert_eq!(journals.len(), 1);
    assert_eq!(journals[0].status, JournalStatus::Applied);
}

#[tokio::test]
async fn dry_run_skips_local_write_and_changes_nothing() {
    let env = HarnessEnv::new();
    fs::write(env.downloads.join("doc1.pdf"), b"payload-1").unwrap();
    let before_dl = tree_hash(&env.downloads);
    let before_dt = tree_hash(&env.desktop);

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Docs", "files": ["f1"] }] }).to_string(),
    ]));

    let rt = make_runtime(
        &env,
        load_shipped_recipes(),
        llm,
        Arc::new(MemAuditSink::new()),
        30,
    );
    let mut req = default_start_run("Organize my Downloads into project folders on the Desktop");
    req.mode = RunMode::DryRun;
    let run_id = rt.start_run(req).unwrap();
    let events = collect_events_auto_approve(&rt, &run_id, None).await;

    assert_eq!(tree_hash(&env.downloads), before_dl);
    assert_eq!(tree_hash(&env.desktop), before_dt);
    assert!(!events.iter().any(|e| e.event == "approval_required"));
    let dry_step = events
        .iter()
        .find(|e| e.event == "step_result" && e.data["status"] == json!("skipped_dry_run"))
        .expect("expected skipped_dry_run step_result");
    assert_eq!(dry_step.data["output_preview"]["kind"], json!("file_ops"));
    assert_eq!(events.last().unwrap().data["status"], json!("partial"));
}

#[tokio::test]
async fn deny_gives_partial_with_remaining_and_no_change() {
    let env = HarnessEnv::new();
    fs::write(env.downloads.join("doc1.pdf"), b"payload-1").unwrap();
    let before_dl = tree_hash(&env.downloads);
    let before_dt = tree_hash(&env.desktop);

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Docs", "files": ["f1"] }] }).to_string(),
    ]));

    let rt = make_runtime(
        &env,
        load_shipped_recipes(),
        llm,
        Arc::new(MemAuditSink::new()),
        30,
    );
    let run_id = rt
        .start_run(default_start_run(
            "Organize my Downloads into project folders on the Desktop",
        ))
        .unwrap();
    let events = collect_events_auto_approve(&rt, &run_id, Some(false)).await;

    assert_eq!(tree_hash(&env.downloads), before_dl);
    assert_eq!(tree_hash(&env.desktop), before_dt);
    let done = events.last().unwrap();
    assert_eq!(done.data["status"], json!("partial"));
    assert!(!done.data["remaining"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn approval_timeout_is_a_denial() {
    let env = HarnessEnv::new();
    fs::write(env.downloads.join("doc1.pdf"), b"payload-1").unwrap();

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Docs", "files": ["f1"] }] }).to_string(),
    ]));

    let rt = make_runtime(
        &env,
        load_shipped_recipes(),
        llm,
        Arc::new(MemAuditSink::new()),
        1,
    );
    let run_id = rt
        .start_run(default_start_run(
            "Organize my Downloads into project folders on the Desktop",
        ))
        .unwrap();
    let events = collect_events_auto_approve(&rt, &run_id, None).await;

    let denied_step = events
        .iter()
        .find(|e| e.event == "step_result" && e.data["status"] == json!("denied"))
        .expect("expected denied step_result");
    assert_eq!(denied_step.data["error"]["code"], json!("approval_timeout"));
}

#[tokio::test]
async fn auto_approve_safe_never_covers_confirm_tier() {
    let env = HarnessEnv::new();
    fs::write(env.downloads.join("doc1.pdf"), b"payload-1").unwrap();

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Docs", "files": ["f1"] }] }).to_string(),
    ]));

    let rt = make_runtime(
        &env,
        load_shipped_recipes(),
        llm,
        Arc::new(MemAuditSink::new()),
        30,
    );
    let mut req = default_start_run("Organize my Downloads into project folders on the Desktop");
    req.auto_approve = AutoApprove::Safe;
    let run_id = rt.start_run(req).unwrap();
    let events = collect_events_auto_approve(&rt, &run_id, Some(true)).await;

    assert!(events.iter().any(|e| e.event == "approval_required"));
    assert_eq!(events.last().unwrap().data["status"], json!("completed"));
}

#[tokio::test]
async fn pin_violation_is_denied_without_asking() {
    let env = HarnessEnv::new();
    fs::write(env.downloads.join("a.pdf"), b"a").unwrap();

    // Test recipe where `dest` is in `fill` (so scripted args can try to escape the pinned dest_root).
    let recipe_toml = r#"
id = "pin_test_move"
title = "Pin test move"
description = "Move files into pinned destination"
family = "files"
priority = 90

[match]
any = ['\bpin\s+test\b']
examples = ["pin test one", "pin test two"]

[slots.source]
type = "vpath_dir"
required = true
default = "downloads:/"
description = "Source"
pin = "source_root"

[slots.dest]
type = "vpath_dir"
required = true
default = "desktop:/Projects"
description = "Dest"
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
args = {}
fill = ["dest", "groups"]
context = ["scan.files"]
"#;
    let recipe = parse_recipe_str("pin_test_move.toml", recipe_toml).unwrap();
    let audit = Arc::new(MemAuditSink::new());

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({
            "dest": "documents:/Escaped",
            "groups": [{ "folder": "Bad", "files": ["f1"] }]
        })
        .to_string(),
    ]));

    let rt = make_runtime(&env, vec![recipe], llm, audit.clone(), 30);
    let run_id = rt.start_run(default_start_run("pin test")).unwrap();
    let events = collect_events_auto_approve(&rt, &run_id, Some(true)).await;

    assert!(!events.iter().any(|e| e.event == "approval_required"));
    let denied = events
        .iter()
        .find(|e| e.event == "step_result" && e.data["status"] == json!("denied"))
        .expect("expected denied step");
    assert_eq!(denied.data["error"]["code"], json!("pin_violation"));
    assert!(audit
        .events()
        .iter()
        .any(|a| a["kind"] == json!("ring_policy_denied") && a["rule"] == json!("pin_violation")));
}

#[tokio::test]
async fn missing_required_slot_gives_need_to_know_line() {
    let env = HarnessEnv::new();
    let recipe_toml = r#"
id = "need_slot_test"
title = "Need slot test"
description = "Requires a slot with no default"
family = "files"
priority = 90

[match]
any = ['\bneed\s+slot\b']
examples = ["need slot one", "need slot two"]

[slots.target_dir]
type = "vpath_dir"
required = true
description = "Target folder to search"
pin = "source_root"

[[steps]]
id = "scan"
tool = "search_files"
title = "Scan {{slots.target_dir}}"
args = { root = "{{slots.target_dir}}" }
"#;
    let recipe = parse_recipe_str("need_slot_test.toml", recipe_toml).unwrap();
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({ "target_dir": null }).to_string()
    ]));
    let rt = make_runtime(&env, vec![recipe], llm, Arc::new(MemAuditSink::new()), 30);
    let run_id = rt.start_run(default_start_run("need slot")).unwrap();
    let events = collect_events_auto_approve(&rt, &run_id, None).await;

    let done = events.last().unwrap();
    assert_eq!(done.data["status"], json!("partial"));
    let first_rem = done.data["remaining"][0].as_str().unwrap();
    assert!(
        first_rem.starts_with("I need to know:"),
        "unexpected remaining[0]: {first_rem}"
    );
}

#[tokio::test]
async fn invalid_model_output_retries_once_then_fails_step() {
    let env = HarnessEnv::new();
    fs::write(env.downloads.join("doc1.pdf"), b"payload-1").unwrap();

    // Slots ok, then two invalid move_files args outputs (bad handle f999 -> fails validation twice).
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Docs", "files": ["f999"] }] }).to_string(),
        json!({ "groups": [{ "folder": "Docs", "files": ["f999"] }] }).to_string(),
    ]));

    let rt = make_runtime(
        &env,
        load_shipped_recipes(),
        llm.clone(),
        Arc::new(MemAuditSink::new()),
        30,
    );
    let run_id = rt
        .start_run(default_start_run(
            "Organize my Downloads into project folders on the Desktop",
        ))
        .unwrap();
    let events = collect_events_auto_approve(&rt, &run_id, None).await;

    // 1 pinned slot + 1 other slot + 2 args attempts = 4 total requests (2 for the move step)
    assert_eq!(llm.requests().len(), 4);
    let failed = events
        .iter()
        .find(|e| {
            e.event == "step_result"
                && e.data["step_id"] == json!("a.move")
                && e.data["status"] == json!("failed")
        })
        .expect("expected failed step_result for a.move");
    assert_eq!(failed.data["error"]["code"], json!("model_output_invalid"));
}

#[tokio::test]
async fn cancel_stops_before_the_next_step() {
    let env = HarnessEnv::new();
    fs::write(env.downloads.join("doc1.pdf"), b"payload-1").unwrap();

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Docs", "files": ["f1"] }] }).to_string(),
    ]));

    let rt = make_runtime(
        &env,
        load_shipped_recipes(),
        llm,
        Arc::new(MemAuditSink::new()),
        30,
    );
    let run_id = rt
        .start_run(default_start_run(
            "Organize my Downloads into project folders on the Desktop",
        ))
        .unwrap();

    let mut rx = rt.subscribe(&run_id, 0).unwrap();
    let mut events = Vec::new();
    while let Some(ev) = rx.recv().await {
        if ev.event == "approval_required" {
            rt.cancel(&run_id, "local:test").unwrap();
        }
        let terminal = ev.event == "done" || ev.event == "error";
        events.push(ev);
        if terminal {
            break;
        }
    }

    assert_eq!(events.last().unwrap().data["status"], json!("cancelled"));
    let run_row = rt.get_run(&run_id).unwrap().unwrap();
    assert_eq!(run_row.status, RunStatus::Cancelled);
    let plan: sovereign_agent::ring::Plan =
        serde_json::from_str(run_row.plan_json.as_deref().unwrap()).unwrap();
    assert_eq!(
        plan.steps[2].status,
        sovereign_agent::ring::StepStatus::Pending
    );
    assert!(!env.desktop.join("Projects/Docs/doc1.pdf").exists());
}

#[tokio::test]
async fn event_log_replays_from_seq() {
    let env = HarnessEnv::new();
    fs::write(env.downloads.join("doc1.pdf"), b"payload-1").unwrap();

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Docs", "files": ["f1"] }] }).to_string(),
    ]));

    let rt = make_runtime(
        &env,
        load_shipped_recipes(),
        llm,
        Arc::new(MemAuditSink::new()),
        30,
    );
    let run_id = rt
        .start_run(default_start_run(
            "Organize my Downloads into project folders on the Desktop",
        ))
        .unwrap();
    let live: Vec<_> = collect_events_auto_approve(&rt, &run_id, Some(true))
        .await
        .into_iter()
        .filter(|e| e.seq > 0)
        .collect();
    assert!(live.len() > 6);

    let mut replay_rx = rt.subscribe(&run_id, 5).unwrap();
    let mut replayed = Vec::new();
    while let Some(ev) = replay_rx.recv().await {
        replayed.push(ev);
    }

    assert_eq!(replayed, live[5..].to_vec());
}

struct BlockingAfterTwoLlm {
    outputs: Mutex<Vec<String>>,
    call_idx: AtomicUsize,
    entered_third: Arc<Notify>,
    release_third: Arc<Notify>,
}

#[async_trait]
impl AgentLlm for BlockingAfterTwoLlm {
    async fn stream_completion(
        &self,
        _role: ModelRole,
        _messages: Vec<ChatMessage>,
        _opts: CompletionOptions,
        delta_tx: mpsc::UnboundedSender<String>,
    ) -> SovResult<CompletionResponse> {
        let idx = self.call_idx.fetch_add(1, Ordering::SeqCst);
        if idx == 2 {
            self.entered_third.notify_one();
            self.release_third.notified().await;
        }
        let s = self.outputs.lock().unwrap().remove(0);
        let _ = delta_tx.send(s.clone());
        Ok(CompletionResponse {
            content: s,
            tool_calls: Vec::new(),
            model: "scripted-7b".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        })
    }
}

struct CountingHost {
    inner: LocalFileHost,
    search_calls: AtomicUsize,
    list_calls: AtomicUsize,
}

#[async_trait]
impl FileHost for CountingHost {
    async fn roots(&self) -> RingResult<Vec<RootInfo>> {
        self.inner.roots().await
    }
    async fn list(&self, dir: &VPath, depth: u8, limit: usize) -> RingResult<Vec<FileMeta>> {
        self.list_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.list(dir, depth, limit).await
    }
    async fn search(&self, q: &SearchQuery) -> RingResult<SearchOutcome> {
        self.search_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.search(q).await
    }
    async fn stat(&self, path: &VPath) -> RingResult<Option<FileMeta>> {
        self.inner.stat(path).await
    }
    async fn hash(&self, path: &VPath) -> RingResult<String> {
        self.inner.hash(path).await
    }
    async fn read(&self, path: &VPath, max_bytes: u64) -> RingResult<Vec<u8>> {
        self.inner.read(path, max_bytes).await
    }
    async fn apply(&self, op: &FileOp) -> RingResult<OpOutcome> {
        self.inner.apply(op).await
    }
    async fn undo(&self, op: &AppliedOp) -> RingResult<OpOutcome> {
        self.inner.undo(op).await
    }
}

#[test]
fn interrupted_run_resumes_at_first_unfinished_step() {
    let env = HarnessEnv::new();
    fs::write(env.downloads.join("doc1.pdf"), b"payload-1").unwrap();
    let recipes = load_shipped_recipes();

    let entered_third = Arc::new(Notify::new());
    let release_third = Arc::new(Notify::new());
    let phase1_llm = Arc::new(BlockingAfterTwoLlm {
        outputs: Mutex::new(vec![
            json!({
                "source": { "root": "downloads", "rel": "" },
                "dest": { "root": "desktop", "rel": "Projects" }
            })
            .to_string(),
            json!({ "name_filter": null }).to_string(),
            json!({ "groups": [{ "folder": "Docs", "files": ["f1"] }] }).to_string(),
        ]),
        call_idx: AtomicUsize::new(0),
        entered_third: entered_third.clone(),
        release_third: release_third.clone(),
    });

    let rt_tokio_1 = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    let run_id = rt_tokio_1.block_on(async {
        let rt1 = make_runtime(
            &env,
            recipes.clone(),
            phase1_llm,
            Arc::new(MemAuditSink::new()),
            30,
        );
        let run_id = rt1
            .start_run(default_start_run(
                "Organize my Downloads into project folders on the Desktop",
            ))
            .unwrap();
        let mut rx = rt1.subscribe(&run_id, 0).unwrap();
        let mut checkpoints = 0usize;
        while let Some(ev) = rx.recv().await {
            if ev.event == "checkpoint" {
                checkpoints += 1;
                if checkpoints == 3 {
                    // plan + step 1 (scan) + step 2 (existing) checkpoints are committed.
                    break;
                }
            }
        }
        entered_third.notified().await;
        run_id
    });
    // Simulate process crash before step 3 runs by dropping runtime 1.
    drop(rt_tokio_1);

    let rt_tokio_2 = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt_tokio_2.block_on(async {
        let counting_host = Arc::new(CountingHost {
            inner: LocalFileHost::new(env.roots(), env.quarantine.clone()),
            search_calls: AtomicUsize::new(0),
            list_calls: AtomicUsize::new(0),
        });
        let phase2_llm = Arc::new(ScriptedLlm::new(vec![
            json!({ "groups": [{ "folder": "Docs", "files": ["f1"] }] }).to_string(),
        ]));
        let rt2 = Arc::new(RingRuntime::new(
            env.store(),
            counting_host.clone(),
            Arc::new(env.roots()),
            env.quarantine.clone(),
            recipes,
            phase2_llm,
            Arc::new(ApprovalHub::new()),
            Arc::new(MemAuditSink::new()),
            RingRuntimeConfig::default(),
        ));

        rt2.startup().await.unwrap();
        assert_eq!(
            rt2.get_run(&run_id).unwrap().unwrap().status,
            RunStatus::Interrupted
        );

        rt2.resume(&run_id, "local:test").unwrap();
        let events = collect_events_auto_approve(&rt2, &run_id, Some(true)).await;

        assert_eq!(events.last().unwrap().data["status"], json!("completed"));
        assert_eq!(counting_host.search_calls.load(Ordering::SeqCst), 0);
        assert_eq!(counting_host.list_calls.load(Ordering::SeqCst), 0);
        assert!(env.desktop.join("Projects/Docs/doc1.pdf").exists());
    });
}

#[tokio::test]
async fn audit_error_before_batch_moves_nothing() {
    let env = HarnessEnv::new();
    fs::write(env.downloads.join("doc1.pdf"), b"payload-1").unwrap();
    let before_dl = tree_hash(&env.downloads);
    let before_dt = tree_hash(&env.desktop);

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Docs", "files": ["f1"] }] }).to_string(),
    ]));

    let audit = Arc::new(MemAuditSink::fail_on("ring_journal_applied"));
    let rt = make_runtime(&env, load_shipped_recipes(), llm, audit, 30);
    let run_id = rt
        .start_run(default_start_run(
            "Organize my Downloads into project folders on the Desktop",
        ))
        .unwrap();
    let events = collect_events_auto_approve(&rt, &run_id, Some(true)).await;

    assert_eq!(tree_hash(&env.downloads), before_dl);
    assert_eq!(tree_hash(&env.desktop), before_dt);
    let err = events.last().unwrap();
    assert_eq!(err.event, "error");
    assert_eq!(err.data["code"], json!("audit_unavailable"));
}

#[tokio::test]
async fn file_sort_uses_fixed_folder_names() {
    let env = HarnessEnv::new();
    fs::write(env.downloads.join("x.pdf"), b"pdf").unwrap();
    fs::write(env.downloads.join("y.csv"), b"csv").unwrap();
    fs::write(env.downloads.join("z.bin"), b"bin").unwrap();

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Sorted" }
        })
        .to_string(),
        json!({ "by": "type" }).to_string(),
    ]));

    let rt = make_runtime(
        &env,
        load_shipped_recipes(),
        llm,
        Arc::new(MemAuditSink::new()),
        30,
    );
    let run_id = rt
        .start_run(default_start_run("Sort my Downloads by type into Desktop"))
        .unwrap();
    let events = collect_events_auto_approve(&rt, &run_id, Some(true)).await;

    assert_eq!(events.last().unwrap().data["status"], json!("completed"));
    assert!(env.desktop.join("Sorted/PDF/x.pdf").exists());
    assert!(env.desktop.join("Sorted/Spreadsheets/y.csv").exists());
    assert!(env.desktop.join("Sorted/Other/z.bin").exists());
}

#[tokio::test]
async fn undo_recipe_reverses_newest_journal() {
    let env = HarnessEnv::new();
    fs::write(env.downloads.join("doc1.pdf"), b"payload-1").unwrap();
    let orig_dl = tree_hash(&env.downloads);
    let orig_dt = tree_hash(&env.desktop);

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Docs", "files": ["f1"] }] }).to_string(),
    ]));

    let rt = make_runtime(
        &env,
        load_shipped_recipes(),
        llm,
        Arc::new(MemAuditSink::new()),
        30,
    );
    let run1 = rt
        .start_run(default_start_run(
            "Organize my Downloads into project folders on the Desktop",
        ))
        .unwrap();
    let ev1 = collect_events_auto_approve(&rt, &run1, Some(true)).await;
    assert_eq!(ev1.last().unwrap().data["status"], json!("completed"));
    assert!(env.desktop.join("Projects/Docs/doc1.pdf").exists());

    let run2 = rt.start_run(default_start_run("undo that")).unwrap();
    let ev2 = collect_events_auto_approve(&rt, &run2, None).await;
    assert_eq!(ev2.last().unwrap().data["status"], json!("completed"));
    assert_eq!(tree_hash(&env.downloads), orig_dl);
    assert_eq!(tree_hash(&env.desktop), orig_dt);
}

#[tokio::test]
async fn what_changed_lists_only_files_modified_inside_the_window() {
    let env = HarnessEnv::new();
    let recent_file = env.downloads.join("recent.txt");
    let old_file = env.downloads.join("ancient.txt");
    fs::write(&recent_file, b"new").unwrap();
    fs::write(&old_file, b"old").unwrap();

    let old_time = SystemTime::now() - Duration::from_secs(60 * 60 * 24 * 30);
    fs::File::options()
        .write(true)
        .open(&old_file)
        .unwrap()
        .set_modified(old_time)
        .unwrap();

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({ "since": "last_week" }).to_string(),
        "PROSE_FALLBACK_MARKER".to_owned(),
    ]));

    let rt = make_runtime(
        &env,
        load_shipped_recipes(),
        llm,
        Arc::new(MemAuditSink::new()),
        30,
    );
    let run_id = rt
        .start_run(default_start_run("What changed since last week?"))
        .unwrap();
    let events = collect_events_auto_approve(&rt, &run_id, None).await;

    assert_eq!(events.last().unwrap().data["status"], json!("completed"));

    let tc = events
        .iter()
        .find(|e| e.event == "tool_call" && e.data["name"] == json!("search_files"))
        .expect("expected search_files tool_call");
    let mod_after_str = tc.data["arguments"]["modified_after"].as_str().unwrap();
    let mod_date = NaiveDate::parse_from_str(mod_after_str, "%Y-%m-%d").unwrap();
    let expected_date = (Local::now() - ChronoDuration::days(7)).date_naive();
    let diff_days = (mod_date - expected_date).num_days().abs();
    assert!(
        diff_days <= 1,
        "modified_after={mod_after_str}, expected={expected_date}"
    );

    let step_res = events
        .iter()
        .find(|e| e.event == "step_result" && e.data["step_id"] == json!("a.scan"))
        .unwrap();
    let files = step_res.data["output_preview"]["files"].as_array().unwrap();
    let names: Vec<&str> = files.iter().map(|f| f["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["recent.txt"]);
    // Deterministic finish (no prose call): the summary lists the file.
    let done = events.iter().find(|e| e.event == "done").unwrap();
    let summary = done.data["summary"].as_str().unwrap();
    assert!(
        summary.contains("recent.txt") && !summary.contains("PROSE_FALLBACK_MARKER"),
        "finish summary should be deterministic: {summary}"
    );
}

#[tokio::test]
async fn fill_context_lists_20_files_one_per_line_without_1500_char_truncation() {
    let env = HarnessEnv::new();
    for i in 1..=20 {
        let name = if i == 7 {
            "Beta_vendor_quote.pdf".to_owned()
        } else {
            format!("document_archive_item_{i:02}_invoice_summary.pdf")
        };
        fs::write(env.downloads.join(name), b"payload").unwrap();
    }

    let handles: Vec<String> = (1..=20).map(|i| format!("f{i}")).collect();
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Beta", "files": handles }] }).to_string(),
    ]));

    let rt = make_runtime(
        &env,
        load_shipped_recipes(),
        llm.clone(),
        Arc::new(MemAuditSink::new()),
        30,
    );
    let run_id = rt
        .start_run(default_start_run(
            "Organize my Downloads into project folders on the Desktop",
        ))
        .unwrap();
    let events = collect_events_auto_approve(&rt, &run_id, Some(true)).await;
    assert_eq!(events.last().unwrap().data["status"], json!("completed"));

    let reqs = llm.requests();
    assert_eq!(reqs.len(), 3);
    let fill_user_msg = &reqs[2].messages[1].content;
    assert!(
        fill_user_msg.len() > 1500,
        "expected formatted 20-file context > 1500 chars, got {}",
        fill_user_msg.len()
    );
    for i in 1..=20 {
        assert!(
            fill_user_msg.contains(&format!("  f{i}: ")),
            "missing handle f{i} in fill context:\n{fill_user_msg}"
        );
    }
    assert!(
        fill_user_msg.contains("Beta_vendor_quote.pdf (downloads:/Beta_vendor_quote.pdf)"),
        "missing formatted Beta_vendor_quote.pdf line:\n{fill_user_msg}"
    );
    assert!(
        fill_user_msg.contains("document_archive_item_20_invoice_summary.pdf"),
        "missing 20th file in fill context:\n{fill_user_msg}"
    );
}

#[tokio::test]
async fn file_find_filters_by_file_type_and_summarizes_with_call_prose() {
    let env = HarnessEnv::new();
    fs::write(env.downloads.join("report.pdf"), b"pdf").unwrap();
    fs::write(env.downloads.join("notes.txt"), b"txt").unwrap();

    // Case 1: file_type = "pdf" -> search_files receives types=["pdf"] and call_prose runs.
    let llm_pdf = Arc::new(ScriptedLlm::new(vec![
        json!({ "root": { "root": "downloads", "rel": "" } }).to_string(),
        json!({ "name_contains": null, "file_type": "pdf" }).to_string(),
        "Found report.pdf in downloads:/.".to_owned(),
    ]));
    let rt1 = make_runtime(
        &env,
        load_shipped_recipes(),
        llm_pdf.clone(),
        Arc::new(MemAuditSink::new()),
        30,
    );
    let run1 = rt1
        .start_run(default_start_run("Find all PDF files in Downloads."))
        .unwrap();
    let ev1 = collect_events_auto_approve(&rt1, &run1, None).await;
    let done1 = ev1.last().unwrap();
    assert_eq!(done1.data["status"], json!("completed"));
    assert_eq!(
        done1.data["summary"],
        json!("Found report.pdf in downloads:/.")
    );
    assert!(ev1.iter().any(|e| e.event == "token"));
    let tc1 = ev1
        .iter()
        .find(|e| e.event == "tool_call" && e.data["name"] == json!("search_files"))
        .unwrap();
    assert_eq!(tc1.data["arguments"]["types"], json!(["pdf"]));
    let sr1 = ev1
        .iter()
        .find(|e| e.event == "step_result" && e.data["step_id"] == json!("a.scan"))
        .unwrap();
    assert_eq!(sr1.data["output_preview"]["count"], json!(1));
    assert_eq!(
        sr1.data["output_preview"]["files"][0]["name"],
        json!("report.pdf")
    );
    assert_eq!(llm_pdf.requests().len(), 3);

    // Case 2: file_type = null -> search_files receives types=[] and matches both files.
    let llm_all = Arc::new(ScriptedLlm::new(vec![
        json!({ "root": { "root": "downloads", "rel": "" } }).to_string(),
        json!({ "name_contains": null, "file_type": null }).to_string(),
        "Found notes.txt and report.pdf in downloads:/.".to_owned(),
    ]));
    let rt2 = make_runtime(
        &env,
        load_shipped_recipes(),
        llm_all.clone(),
        Arc::new(MemAuditSink::new()),
        30,
    );
    let run2 = rt2
        .start_run(default_start_run("Find all files in Downloads."))
        .unwrap();
    let ev2 = collect_events_auto_approve(&rt2, &run2, None).await;
    assert_eq!(ev2.last().unwrap().data["status"], json!("completed"));
    let tc2 = ev2
        .iter()
        .find(|e| e.event == "tool_call" && e.data["name"] == json!("search_files"))
        .unwrap();
    assert_eq!(tc2.data["arguments"]["types"], json!([]));
    let sr2 = ev2
        .iter()
        .find(|e| e.event == "step_result" && e.data["step_id"] == json!("a.scan"))
        .unwrap();
    assert_eq!(sr2.data["output_preview"]["count"], json!(2));
    assert_eq!(llm_all.requests().len(), 3);
}

#[tokio::test]
async fn f08_archive_defaults_inside_source_folder() {
    let env = HarnessEnv::new();
    let reports_dir = env.documents.join("Reports");
    fs::create_dir_all(&reports_dir).unwrap();
    fs::write(reports_dir.join("2026-09_monthly.docx"), b"sep").unwrap();
    fs::write(reports_dir.join("2026-10_monthly.docx"), b"oct").unwrap();

    let llm = Arc::new(ScriptedLlm::new(vec![
        // Phase-1 pinned slots: model leaves archive null -> code anchors it inside documents:/Reports.
        json!({ "source": { "root": "documents", "rel": "Reports" }, "archive": null }).to_string(),
        // Phase-2 other slots
        json!({ "name_filter": "monthly", "remove_originals": false }).to_string(),
        // Fill pack files
        json!({ "files": ["f1", "f2"] }).to_string(),
        // Finish prose isn't used since file_archive has [finish]; no 4th call expected.
    ]));
    let rt = make_runtime(
        &env,
        load_shipped_recipes(),
        llm,
        Arc::new(MemAuditSink::new()),
        30,
    );
    let run_id = rt
        .start_run(default_start_run(
            "Archive the monthly reports in Documents/Reports into a zip file.",
        ))
        .unwrap();
    let evs = collect_events_auto_approve(&rt, &run_id, Some(true)).await;
    let done = evs.last().unwrap();
    assert_eq!(done.data["status"], json!("completed"));
    assert!(reports_dir.join("archive.zip").is_file());
    assert!(reports_dir.join("2026-09_monthly.docx").is_file());
    assert!(!env.downloads.join("archive.zip").exists());
}

#[tokio::test]
async fn r05_doc_extract_answer_counts_and_sums_invoices() {
    use sovereign_agent::ring::extract::PlainTextExtractor;
    use sovereign_agent::ring::DocExtractor;

    let env = HarnessEnv::new();
    for (name, text) in [
        (
            "invoice_INV-1041.txt",
            "Invoice No: INV-1041 Total: 12,450.00",
        ),
        (
            "invoice_INV-1042.txt",
            "Invoice No: INV-1042 Total: 8,300.50",
        ),
        (
            "invoice_INV-1043.txt",
            "Invoice No: INV-1043 Total: 21,999.00",
        ),
        ("scan_INV-1044.txt", "Invoice No: INV-1044 Total: 5,120.00"),
        ("scan_INV-1045.txt", "Invoice No: INV-1045 Total: 9,875.25"),
        ("z_other_notes.txt", "Unrelated note"),
    ] {
        fs::write(env.downloads.join(name), text).unwrap();
    }

    let llm = Arc::new(ScriptedLlm::new(vec![
        // Phase-1 pinned slots (source)
        json!({ "source": { "root": "downloads", "rel": "" } }).to_string(),
        // Phase-2 other slots (name_filter ignored/overridden to "" by code pin)
        json!({ "name_filter": "invoice" }).to_string(),
        // Deliberately simulate partial selection (`f1..f3`) + spurious `invoice_count` field;
        // executor normalizes `files` to all 5 `inv` handles and drops `invoice_count`.
        json!({
            "files": ["f1", "f2", "f3"],
            "fields": [
                { "name": "invoice_count", "type": "number" },
                { "name": "total", "type": "money" }
            ]
        })
        .to_string(),
        // Per-file extractions
        json!({ "total": { "value": "12450.00", "quote": "Total: 12,450.00" } }).to_string(),
        json!({ "total": { "value": "8300.50", "quote": "Total: 8,300.50" } }).to_string(),
        json!({ "total": { "value": "21999.00", "quote": "Total: 21,999.00" } }).to_string(),
        json!({ "total": { "value": "5120.00", "quote": "Total: 5,120.00" } }).to_string(),
        json!({ "total": { "value": "9875.25", "quote": "Total: 9,875.25" } }).to_string(),
        // call_verified_prose citing code-computed table facts
        "There are {{t1.count}} invoices in Downloads with a combined total of {{t1.sum.total}}."
            .to_owned(),
    ]));
    let rt = Arc::new(
        RingRuntime::new(
            env.store(),
            env.host(),
            Arc::new(env.roots()),
            env.quarantine.clone(),
            load_shipped_recipes(),
            llm,
            Arc::new(ApprovalHub::new()),
            Arc::new(MemAuditSink::new()),
            RingRuntimeConfig {
                approval_timeout_secs: 30,
                ..RingRuntimeConfig::default()
            },
        )
        .with_extractor(Arc::new(PlainTextExtractor) as Arc<dyn DocExtractor>),
    );
    let run_id = rt
        .start_run(default_start_run(
            "How many invoices are in Downloads, and what is their combined total?",
        ))
        .unwrap();
    let evs = collect_events_auto_approve(&rt, &run_id, Some(true)).await;
    let done = evs.last().unwrap();
    assert_eq!(done.event, "done", "unexpected terminal event: {evs:?}");
    assert_eq!(done.data["status"], json!("completed"));
    let summary = done.data["summary"].as_str().unwrap();
    assert!(summary.contains("5"), "summary missing count 5: {summary}");
    assert!(
        summary.contains("57744.75"),
        "summary missing sum 57744.75: {summary}"
    );
}

#[tokio::test]
async fn plan_event_populates_recipe_slots_with_types_pins_and_values() {
    let env = HarnessEnv::new();
    fs::write(env.downloads.join("a.pdf"), b"pdf").unwrap();

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({ "root": { "root": "downloads", "rel": "" } }).to_string(),
        json!({ "name_contains": null, "file_type": "pdf" }).to_string(),
        "Found a.pdf.".to_owned(),
    ]));
    let rt = make_runtime(
        &env,
        load_shipped_recipes(),
        llm,
        Arc::new(MemAuditSink::new()),
        30,
    );
    let rid = rt
        .start_run(default_start_run("Find PDFs in Downloads"))
        .unwrap();
    let evs = collect_events_auto_approve(&rt, &rid, None).await;
    let plan_ev = evs.iter().find(|e| e.event == "plan").expect("plan event");
    let plan: sovereign_agent::ring::Plan =
        serde_json::from_value(plan_ev.data["plan"].clone()).expect("deserialize Plan");
    let a_slots = plan.slots.get("a").expect("plan.slots['a'] missing");
    let root_slot = a_slots
        .get("root")
        .expect("slot 'root' missing in file_find");
    assert_eq!(root_slot.slot_type, "vpath_dir");
    assert_eq!(root_slot.pin.as_deref(), Some("source_root"));
    assert!(root_slot.required);
    assert_eq!(root_slot.value, json!("downloads:/"));
}

#[test]
fn what_changed_with_summary_or_review_routes_to_planner() {
    let recipes = load_shipped_recipes();
    match route(
        "Review any recent files in Documents and give me a 3-bullet status summary",
        &recipes,
    ) {
        Route::Planner(cands) => {
            assert!(cands.iter().any(|c| c == "what_changed"));
        }
        other => panic!("expected Planner for recent files + summary, got {other:?}"),
    }
}

#[tokio::test]
async fn read_document_falls_back_to_company_vault_note() {
    use sovereign_agent::ring::extract::PlainTextExtractor;
    use sovereign_agent::ring::{
        preview_with_extra, DocToolCtx, PlanPins, PreviewOutcome, SchemaCtx, ToolRunCtx,
    };
    use sovereign_agent::tools::{AgentCaller, CompanyVaultBackend, ToolDependencies};
    use sovereign_types::{KbDocInput, KbStore, OfficeWriter, Sandbox, SandboxLimits, SandboxOutput};

    struct FakeNoteVault;
    impl CompanyVaultBackend for FakeNoteVault {
        fn kb_search_as(
            &self,
            _caller: &AgentCaller,
            _query: &str,
            _scope: Option<&str>,
            _since: Option<&str>,
            _limit: usize,
        ) -> sovereign_types::Result<Vec<sovereign_types::KbHit>> {
            Ok(Vec::new())
        }
        fn company_search(
            &self,
            _caller: &AgentCaller,
            _query: &str,
            _scope: Option<&str>,
            _limit: usize,
        ) -> sovereign_types::Result<Value> {
            Ok(json!({ "ok": true }))
        }
        fn series_query(
            &self,
            _caller: &AgentCaller,
            _args: &Value,
        ) -> sovereign_types::Result<Value> {
            Ok(json!({ "ok": true }))
        }
        fn facts_at(
            &self,
            _caller: &AgentCaller,
            _subject: &str,
            _date: Option<&str>,
            _predicate: Option<&str>,
            _scope: Option<&str>,
        ) -> sovereign_types::Result<Value> {
            Ok(json!({ "ok": true }))
        }
        fn entity_history(
            &self,
            _caller: &AgentCaller,
            _entity: &str,
            _scope: Option<&str>,
            _from_ts: Option<&str>,
            _to_ts: Option<&str>,
            _limit: usize,
        ) -> sovereign_types::Result<Value> {
            Ok(json!({ "ok": true }))
        }
        fn brief_ask(
            &self,
            _caller: &AgentCaller,
            _date: Option<&str>,
            _scope: Option<&str>,
        ) -> sovereign_types::Result<Value> {
            Ok(json!({ "ok": true }))
        }
        fn compare_periods(
            &self,
            _caller: &AgentCaller,
            _args: &Value,
        ) -> sovereign_types::Result<Value> {
            Ok(json!({ "ok": true }))
        }
        fn read_note(
            &self,
            _caller: &AgentCaller,
            path: &str,
        ) -> sovereign_types::Result<Option<String>> {
            if path == "operations/daily/2026-11-15.md" {
                Ok(Some("# Daily digest\n\n- Anomalies: 17".to_owned()))
            } else {
                Ok(None)
            }
        }
    }

    struct DummyKb;
    impl KbStore for DummyKb {
        fn ingest_text(&self, _doc: &KbDocInput) -> sovereign_types::Result<String> {
            Ok("doc_1".to_owned())
        }
        fn search(
            &self,
            _query: &str,
            _limit: usize,
        ) -> sovereign_types::Result<Vec<sovereign_types::KbHit>> {
            Ok(Vec::new())
        }
    }
    struct DummyOffice;
    impl OfficeWriter for DummyOffice {
        fn write_xlsx(
            &self,
            _spec: &sovereign_types::XlsxSpec,
            _out_path: &Path,
        ) -> sovereign_types::Result<sovereign_types::Artifact> {
            unreachable!()
        }
        fn write_docx(
            &self,
            _spec: &sovereign_types::DocxSpec,
            _out_path: &Path,
        ) -> sovereign_types::Result<sovereign_types::Artifact> {
            unreachable!()
        }
        fn write_pptx(
            &self,
            _spec: &sovereign_types::PptxSpec,
            _out_path: &Path,
        ) -> sovereign_types::Result<sovereign_types::Artifact> {
            unreachable!()
        }
    }
    struct DummySandbox;
    #[async_trait]
    impl Sandbox for DummySandbox {
        async fn run(
            &self,
            _cmd: &str,
            _args: &[String],
            _workdir: &Path,
            _limits: &SandboxLimits,
        ) -> sovereign_types::Result<SandboxOutput> {
            unreachable!()
        }
    }

    let env = HarnessEnv::new();
    let roots = env.roots();
    let host = env.host();
    let store = env.store();
    let tool_deps = ToolDependencies {
        workspace_root: env.workspace.clone(),
        sandbox_root: env.root.join("sb"),
        deny_roots: vec![env.data_dir.clone()],
        kb: Arc::new(DummyKb),
        office: Arc::new(DummyOffice),
        sandbox: Arc::new(DummySandbox),
        artifacts: Arc::new(sovereign_agent::artifacts::ArtifactRegistry::open(&env.data_dir).unwrap()),
        company_vault: Some(Arc::new(FakeNoteVault)),
    };
    let caller = AgentCaller::workstation_admin("u1");
    let doc_ctx = DocToolCtx {
        extractor: Some(&PlainTextExtractor),
        tool_deps: Some(&tool_deps),
        allow_vision: false,
        caller: Some(&caller),
    };
    let mut sctx = SchemaCtx::new();
    let mut ctx = ToolRunCtx {
        host: host.as_ref(),
        roots: &roots,
        store: &store,
        pins: &PlanPins::default(),
        schema_ctx: &mut sctx,
        run_id: "rr_vault_read",
        step_id: "s1",
        user_id: "u1",
        has_content_taint: false,
        bot_id: None,
        thread_id: None,
    };
    for candidate in [
        "operations/daily/2026-11-15.md",
        "documents:/operations/daily/2026-11-15.md",
        "vault:/operations/daily/2026-11-15.md",
    ] {
        let out = preview_with_extra(
            "read_document",
            json!({ "file": candidate }),
            &mut ctx,
            None,
            Some(&doc_ctx),
        )
        .await
        .unwrap();
        match out {
            PreviewOutcome::Result { value, taint_added } => {
                assert_eq!(value["ok"], json!(true));
                assert!(value["text"].as_str().unwrap().contains("Anomalies: 17"));
                assert_eq!(taint_added[0].source_ref, "vault:operations/daily/2026-11-15.md");
            }
            other => panic!("expected vault note result for {candidate}, got {other:?}"),
        }
    }
}
