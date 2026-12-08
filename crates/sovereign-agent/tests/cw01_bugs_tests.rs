use async_trait::async_trait;
use serde_json::{json, Value};
use sovereign_agent::ring::extract::{DocExtractor, ExtractFuture, ExtractedText};
use sovereign_agent::ring::router::{planner_use_catalogue, route, Route};
use sovereign_agent::ring::{
    load_recipes_dir, parse_recipe_str, AppliedOp, AutoApprove, DocTable, FileHost, FileMeta,
    FileOp, LocalFileHost, OpOutcome, Recipe, RingEvent, RingResult, RingRoots, RingRuntime,
    RingRuntimeConfig, RingStore, RootInfo, SearchOutcome, SearchQuery, StartRun, TableCellValue,
    VPath,
};
use sovereign_agent::{AgentAuditSink, AgentLlm, ApprovalHub};
use sovereign_llm::{CompletionOptions, CompletionResponse};
use sovereign_types::{ChatMessage, ChatRole, ModelRole, Result as SovResult, SovereignError};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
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
            std::env::temp_dir().join(format!("maos_cw01_{name}_{}", Uuid::new_v4().simple()));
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

    fn host(&self) -> LocalFileHost {
        LocalFileHost::new(self.roots(), self.quarantine.clone())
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

struct CountingHost {
    inner: LocalFileHost,
    search_calls: AtomicUsize,
    list_calls: AtomicUsize,
}

impl CountingHost {
    fn new(inner: LocalFileHost) -> Self {
        Self {
            inner,
            search_calls: AtomicUsize::new(0),
            list_calls: AtomicUsize::new(0),
        }
    }

    fn reset_counts(&self) {
        self.search_calls.store(0, Ordering::SeqCst);
        self.list_calls.store(0, Ordering::SeqCst);
    }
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

struct StubDocExtractor {
    files: Mutex<HashMapSpec>,
}

type HashMapSpec = BTreeMap<String, ExtractedText>;

impl StubDocExtractor {
    fn new(map: HashMapSpec) -> Self {
        Self {
            files: Mutex::new(map),
        }
    }
}

impl DocExtractor for StubDocExtractor {
    fn extract<'a>(&'a self, _bytes: Vec<u8>, name: &'a str) -> ExtractFuture<'a, ExtractedText> {
        let out = self.files.lock().unwrap().get(name).cloned();
        Box::pin(async move {
            out.ok_or_else(|| {
                sovereign_agent::ring::RingError::new(
                    "extract_unsupported",
                    format!("unexpected file '{name}'"),
                )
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

fn make_runtime(
    env: &TestEnv,
    host: Arc<dyn FileHost>,
    recipes: Vec<Recipe>,
    llm: Arc<dyn AgentLlm>,
    extractor: Arc<dyn DocExtractor>,
) -> Arc<RingRuntime> {
    Arc::new(
        RingRuntime::new(
            env.store(),
            host,
            Arc::new(env.roots()),
            env.quarantine.clone(),
            recipes,
            llm,
            Arc::new(ApprovalHub::new()),
            Arc::new(MemAuditSink::default()),
            RingRuntimeConfig::default(),
        )
        .with_extractor(extractor),
    )
}

fn req(prompt: &str, thread_id: Option<String>) -> StartRun {
    StartRun {
        prompt: prompt.to_owned(),
        mode: sovereign_agent::ring::RunMode::Run,
        auto_approve: AutoApprove::Safe,
        user_id: "local:test".to_owned(),
        client: "cli".to_owned(),
        thread_id,
        ..StartRun::default()
    }
}

async fn collect_events(rt: &Arc<RingRuntime>, run_id: &str) -> Vec<RingEvent> {
    let mut rx = rt.subscribe(run_id, 0).unwrap();
    let mut out = Vec::new();
    while let Some(ev) = rx.recv().await {
        let terminal = ev.event == "done" || ev.event == "error";
        out.push(ev);
        if terminal {
            break;
        }
    }
    out
}

#[tokio::test]
async fn bug1_xlsx_read_routes_and_lists_sheet_contents() {
    let recipes = load_shipped_recipes();
    let prompt =
        r"read the file and list what is written in C:\Users\demo\Downloads\invoice_totals.xlsx";

    // Router must route reading an .xlsx file to doc_summary (not Planner(vec![])).
    assert_eq!(
        route(prompt, &recipes),
        Route::Recipe("doc_summary".to_owned())
    );

    // Planner catalogue must also prioritize read_document / extract_table ahead of make_xlsx on read prompts.
    let cat = planner_use_catalogue(prompt, &[], &recipes, &["report", "files"], false);
    assert!(
        cat.contains(&"read_document".to_owned()) && cat.contains(&"extract_table".to_owned()),
        "expected read_document and extract_table in catalogue: {cat:?}"
    );

    let env = TestEnv::new("bug1");
    fs::write(env.downloads.join("invoice_totals.xlsx"), b"xlsx-bytes").unwrap();
    let mut docs = BTreeMap::new();
    docs.insert(
        "invoice_totals.xlsx".to_owned(),
        ExtractedText {
            pages: vec!["Sheet1\nVendor\tAmount\nVendor Alpha\t450.00".to_owned()],
            kind: "xlsx".to_owned(),
            truncated: false,
            requires_review: false,
            tables: vec![DocTable {
                name: "Sheet1".to_owned(),
                header: vec!["Vendor".to_owned(), "Amount".to_owned()],
                rows: vec![vec![
                    TableCellValue::Text("Vendor Alpha".to_owned()),
                    TableCellValue::Number(450.0),
                ]],
                page: Some(1),
            }],
        },
    );
    let llm = Arc::new(CapturingLlm::new(vec![
        json!({ "source": { "root": "downloads", "rel": "" } }).to_string(),
        json!({ "name_filter": "invoice_totals.xlsx" }).to_string(),
        json!({ "file": "f1" }).to_string(),
        "Sheet1 contains Vendor Alpha with amount 450.00.".to_owned(),
    ]));
    let rt = make_runtime(
        &env,
        Arc::new(env.host()),
        recipes,
        llm,
        Arc::new(StubDocExtractor::new(docs)),
    );
    let rid = rt.start_run(req(prompt, None)).unwrap();
    let events = collect_events(&rt, &rid).await;
    let done = events
        .iter()
        .find(|e| e.event == "done")
        .expect("done event");
    assert_eq!(done.data["status"], json!("completed"));
    let summary = done.data["summary"].as_str().unwrap();
    assert!(summary.contains("Vendor Alpha"), "summary={summary}");
    assert!(summary.contains("450"), "summary={summary}");
}

#[tokio::test]
async fn bug2_followup_pdf_turn_answers_from_thread_doc_without_searching_disk() {
    let env = TestEnv::new("bug2");
    fs::write(env.downloads.join("applicant_bio.pdf"), b"pdf-v1").unwrap();

    let mut docs = BTreeMap::new();
    docs.insert(
        "applicant_bio.pdf".to_owned(),
        ExtractedText {
            pages: vec![
                "Candidate: Asha Rao\nExperience: 4 years in operations.".to_owned(),
                "Education: Greenfield Technical Academy, B.S. Engineering 2021.".to_owned(),
            ],
            kind: "pdf".to_owned(),
            truncated: false,
            requires_review: false,
            tables: Vec::new(),
        },
    );
    let counting = Arc::new(CountingHost::new(env.host()));
    let llm = Arc::new(CapturingLlm::new(vec![
        json!({ "source": { "root": "downloads", "rel": "" } }).to_string(),
        json!({ "name_filter": "applicant_bio.pdf" }).to_string(),
        json!({ "file": "f1" }).to_string(),
        "Summary: Asha Rao has 4 years in operations.".to_owned(),
        "She attended Greenfield Technical Academy (2021).".to_owned(),
    ]));
    let rt = make_runtime(
        &env,
        counting.clone(),
        load_shipped_recipes(),
        llm.clone(),
        Arc::new(StubDocExtractor::new(docs)),
    );

    let r1 = rt
        .start_run(req("Summarize downloads:/applicant_bio.pdf", None))
        .unwrap();
    let ev1 = collect_events(&rt, &r1).await;
    let done1 = ev1.iter().find(|e| e.event == "done").unwrap();
    assert_eq!(done1.data["status"], json!("completed"));
    let tid = done1.data["thread_id"].as_str().unwrap().to_owned();

    // Reset disk search counters after turn 1 read the PDF.
    counting.reset_counts();

    let r2 = rt
        .start_run(req(
            "tell me more about the pdf, what school did she attend?",
            Some(tid),
        ))
        .unwrap();
    let ev2 = collect_events(&rt, &r2).await;
    let done2 = ev2.iter().find(|e| e.event == "done").unwrap();
    assert_eq!(done2.data["status"], json!("completed"));
    assert_eq!(
        counting.search_calls.load(Ordering::SeqCst),
        0,
        "follow-up turn must not re-search disk"
    );
    assert_eq!(
        counting.list_calls.load(Ordering::SeqCst),
        0,
        "follow-up turn must not list directories"
    );
    assert!(
        done2.data["summary"]
            .as_str()
            .unwrap()
            .contains("Greenfield Technical Academy"),
        "expected answer from thread document: {:?}",
        done2.data
    );

    // Verify system prompt byte identity between prose turns while thread doc sits in User message.
    let captured = llm.requests.lock().unwrap();
    let prose_msgs: Vec<&Vec<ChatMessage>> = captured
        .iter()
        .filter(|(is_prose, _)| *is_prose)
        .map(|(_, msgs)| msgs)
        .collect();
    assert!(prose_msgs.len() >= 2);
    assert_eq!(prose_msgs[0][0].role, ChatRole::System);
    assert_eq!(prose_msgs[1][0].role, ChatRole::System);
    assert_eq!(prose_msgs[0][0].content, prose_msgs[1][0].content);
    assert!(prose_msgs[1]
        .last()
        .unwrap()
        .content
        .contains("Greenfield Technical Academy"));
}

#[tokio::test]
async fn bug3_internal_requires_review_flag_never_leaks_into_prose_reply() {
    let env = TestEnv::new("bug3");
    fs::write(env.downloads.join("scanned_inv.txt"), b"inv").unwrap();
    let mut docs = BTreeMap::new();
    docs.insert(
        "scanned_inv.txt".to_owned(),
        ExtractedText {
            pages: vec!["Invoice #882 Total: 125.00".to_owned()],
            kind: "image".to_owned(),
            truncated: false,
            requires_review: true,
            tables: Vec::new(),
        },
    );
    let llm = Arc::new(CapturingLlm::new(vec![
        json!({ "source": { "root": "downloads", "rel": "" } }).to_string(),
        json!({ "name_filter": "scanned_inv.txt" }).to_string(),
        json!({ "file": "f1" }).to_string(),
        "Invoice #882 total is 125.00. It requires review.".to_owned(),
    ]));
    let rt = make_runtime(
        &env,
        Arc::new(env.host()),
        load_shipped_recipes(),
        llm.clone(),
        Arc::new(StubDocExtractor::new(docs)),
    );
    let rid = rt
        .start_run(req("Summarize scanned_inv.txt", None))
        .unwrap();
    let events = collect_events(&rt, &rid).await;
    let done = events.iter().find(|e| e.event == "done").unwrap();
    assert_eq!(done.data["status"], json!("completed"));
    let summary = done.data["summary"].as_str().unwrap().to_ascii_lowercase();
    assert!(summary.contains("125.00"));
    assert!(
        !summary.contains("requires review") && !summary.contains("requires_review"),
        "internal flag leaked into reply: {summary}"
    );

    let captured = llm.requests.lock().unwrap();
    let (_, prose_req) = captured.iter().find(|(is_prose, _)| *is_prose).unwrap();
    let prose_user = &prose_req.last().unwrap().content;
    assert!(
        !prose_user.contains("requires_review"),
        "prose prompt context leaked requires_review key: {prose_user}"
    );
}

#[tokio::test]
async fn bug4_delegation_never_left_open_or_failed_when_step_completes_or_skips() {
    let env = TestEnv::new("bug4");
    fs::write(env.downloads.join("check.txt"), b"ok 42").unwrap();
    let recipe = parse_recipe_str(
        "analyst_opt.toml",
        r#"
id = "analyst_opt"
title = "Optional analyst step"
description = "Test analyst delegation closing cleanly on conditional skip."
family = "files"
priority = 90

[match]
any = ['\banalyst_opt_trigger\b']
all = []
none = []
verbs = []
examples = ["analyst_opt_trigger a", "analyst_opt_trigger b"]

[slots.source]
type = "vpath_dir"
required = true
default = "downloads:/"
pin = "source_root"

[slots.note]
type = "string"
required = false
description = "Optional extra note"

[[steps]]
id = "scan"
tool = "search_files"
title = "Scan folder"
args = { root = "{{slots.source}}", recursive = false }

[[steps]]
id = "opt"
tool = "read_document"
title = "Analyst optional check"
agent = "analyst"
args = { file = "downloads:/check.txt" }
only_when_slot = "note"

[finish]
summary = "Checked {{slots.source}} cleanly."
"#,
    )
    .unwrap();

    let llm = Arc::new(CapturingLlm::new(vec![
        json!({ "source": { "root": "downloads", "rel": "" } }).to_string(),
        json!({ "note": null }).to_string(),
    ]));
    let rt = make_runtime(
        &env,
        Arc::new(env.host()),
        vec![recipe],
        llm,
        Arc::new(StubDocExtractor::new(BTreeMap::new())),
    );
    let rid = rt.start_run(req("analyst_opt_trigger run", None)).unwrap();
    let events = collect_events(&rt, &rid).await;
    let done = events.iter().find(|e| e.event == "done").unwrap();
    assert_eq!(done.data["status"], json!("completed"));

    let dlgs: Vec<&RingEvent> = events.iter().filter(|e| e.event == "delegation").collect();
    let started_ids: Vec<&str> = dlgs
        .iter()
        .filter(|e| e.data["status"] == json!("started"))
        .filter_map(|e| e.data["delegation_id"].as_str())
        .collect();
    for id in started_ids {
        let finished = dlgs.iter().find(|e| {
            e.data["delegation_id"] == json!(id) && e.data["status"] == json!("finished")
        });
        assert!(
            finished.is_some(),
            "delegation {id} remained unclosed or failed on completed run: {dlgs:?}"
        );
    }
    assert!(
        !dlgs.iter().any(|e| e.data["status"] == json!("failed")),
        "completed run must not leave failed analyst delegation: {dlgs:?}"
    );
}

struct BytesAwarePdfExtractor;

impl DocExtractor for BytesAwarePdfExtractor {
    fn extract<'a>(&'a self, bytes: Vec<u8>, _name: &'a str) -> ExtractFuture<'a, ExtractedText> {
        Box::pin(async move {
            let page2 = if bytes.as_slice() == b"pdf-v2" {
                "Education: Northbridge Institute, B.S. Engineering 2024."
            } else {
                "Education: Greenfield Technical Academy, B.S. Engineering 2021."
            };
            Ok(ExtractedText {
                pages: vec![
                    "Candidate: Asha Rao\nExperience: 4 years in operations.".to_owned(),
                    page2.to_owned(),
                ],
                kind: "pdf".to_owned(),
                truncated: false,
                requires_review: false,
                tables: Vec::new(),
            })
        })
    }
}

#[tokio::test]
async fn bug2_changed_hash_invalidates_cached_doc_and_researches() {
    let env = TestEnv::new("bug2_stale");
    fs::write(env.downloads.join("applicant_bio.pdf"), b"pdf-v1").unwrap();
    let counting = Arc::new(CountingHost::new(env.host()));
    let llm = Arc::new(CapturingLlm::new(vec![
        // Turn 1 (doc_summary): slots + read + prose
        json!({ "source": { "root": "downloads", "rel": "" } }).to_string(),
        json!({ "name_filter": "applicant_bio.pdf" }).to_string(),
        json!({ "file": "f1" }).to_string(),
        "Summary: Asha Rao has 4 years in operations.".to_owned(),
        // Turn 2 after hash change: stale cache drops -> routes to doc_summary -> re-searches disk -> reads v2
        json!({ "source": { "root": "downloads", "rel": "" } }).to_string(),
        json!({ "name_filter": "applicant_bio.pdf" }).to_string(),
        json!({ "file": "f1" }).to_string(),
        "Updated: She attended Northbridge Institute (2024).".to_owned(),
    ]));
    let rt = make_runtime(
        &env,
        counting.clone(),
        load_shipped_recipes(),
        llm,
        Arc::new(BytesAwarePdfExtractor),
    );

    let r1 = rt
        .start_run(req("Summarize downloads:/applicant_bio.pdf", None))
        .unwrap();
    let ev1 = collect_events(&rt, &r1).await;
    let done1 = ev1.iter().find(|e| e.event == "done").unwrap();
    assert_eq!(done1.data["status"], json!("completed"));
    let tid = done1.data["thread_id"].as_str().unwrap().to_owned();

    // Mutate file bytes on disk so sha256 changes; Turn 2 must NOT serve stale v1 cache.
    fs::write(env.downloads.join("applicant_bio.pdf"), b"pdf-v2").unwrap();
    counting.reset_counts();

    let r2 = rt
        .start_run(req(
            "Read downloads:/applicant_bio.pdf, what school did she attend?",
            Some(tid),
        ))
        .unwrap();
    let ev2 = collect_events(&rt, &r2).await;
    let done2 = ev2.iter().find(|e| e.event == "done").unwrap();
    assert_eq!(done2.data["status"], json!("completed"));
    assert!(
        counting.search_calls.load(Ordering::SeqCst) > 0,
        "stale hash must trigger fresh disk search"
    );
    let summary2 = done2.data["summary"].as_str().unwrap();
    assert!(
        summary2.contains("Northbridge Institute"),
        "summary2={summary2}"
    );
}
