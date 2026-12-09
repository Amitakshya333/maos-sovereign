#[allow(dead_code)]
#[path = "common/scripted_llm.rs"]
mod scripted_llm;

use scripted_llm::ScriptedLlm;
use serde_json::{json, Value};
use sovereign_agent::ring::{
    apply_batch_with_artifacts, apply_with_artifacts, call_extract_fields, check_numerals,
    create_contact, fill_args, find_tool, load_recipes_dir, preview_with_extract, undo_journal,
    validate_folder_vpath, AutoApprove, Batch, BatchApplyMeta, BatchOpKind, DocExtractor, DocTable,
    DocToolCtx, ExtractFieldClaimSpec, ExtractFuture, ExtractRunCtx, ExtractedText, FileOp,
    FileOpsCounts, FileOpsPreview, JournalId, JournalStatus, LocalFileHost, MailPolicyConfig,
    PlainTextExtractor, PlanPins, PlannedOp, PreviewOutcome, RecipeStepDef, RingError, RingEvent,
    RingRoots, RingRuntime, RingRuntimeConfig, RingStore, RunMode, SchemaCtx, StartRun,
    TableCellValue, ToolRunCtx, VPath, UNVERIFIED_PROSE_FALLBACK,
};
use sovereign_agent::{AgentAuditSink, ApprovalHub, ArtifactRegistry, ToolDependencies};
use sovereign_kb::SqliteKbStore;
use sovereign_office::SovereignOfficeWriter;
use sovereign_sandbox::SovereignSandbox;
use sovereign_types::Result as SovResult;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zip::ZipArchive;

struct NullAuditSink;

impl AgentAuditSink for NullAuditSink {
    fn record_event(&self, _event: Value) -> SovResult<u64> {
        Ok(1)
    }
}

struct ExtractEnv {
    base: PathBuf,
    downloads: PathBuf,
    documents: PathBuf,
    quarantine: PathBuf,
    store: Arc<RingStore>,
    host: Arc<LocalFileHost>,
    roots: Arc<RingRoots>,
    tool_deps: Arc<ToolDependencies>,
    pins: PlanPins,
}

impl ExtractEnv {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "maos_ring_extract_{label}_{}_{nanos}",
            std::process::id()
        ));
        let downloads = base.join("downloads");
        let desktop = base.join("desktop");
        let documents = base.join("documents");
        let workspace = base.join("workspace");
        let data_dir = base.join("data");
        let quarantine = data_dir.join("ring").join("quarantine");
        let sandbox_root = data_dir.join("sandbox");
        let templates_dir =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/templates");
        for d in [
            &downloads,
            &desktop,
            &documents,
            &workspace,
            &quarantine,
            &sandbox_root,
        ] {
            fs::create_dir_all(d).unwrap();
        }
        let mut cfg_roots = BTreeMap::new();
        cfg_roots.insert("downloads".into(), downloads.to_string_lossy().into_owned());
        cfg_roots.insert("desktop".into(), desktop.to_string_lossy().into_owned());
        cfg_roots.insert("documents".into(), documents.to_string_lossy().into_owned());
        let roots = Arc::new(
            RingRoots::from_config(&cfg_roots, &workspace, std::slice::from_ref(&data_dir))
                .unwrap(),
        );
        let store = Arc::new(RingStore::open(data_dir.join("ring").join("ring.sqlite")).unwrap());
        let host = Arc::new(LocalFileHost::new((*roots).clone(), quarantine.clone()));
        let kb = Arc::new(SqliteKbStore::open(data_dir.join("kb.sqlite")).unwrap());
        let artifacts = Arc::new(ArtifactRegistry::open(&data_dir).unwrap());
        let tool_deps = Arc::new(ToolDependencies {
            workspace_root: workspace,
            sandbox_root,
            deny_roots: vec![data_dir],
            kb,
            office: Arc::new(SovereignOfficeWriter::new(&templates_dir)),
            sandbox: Arc::new(SovereignSandbox::new()),
            artifacts,
            company_vault: None,
        });
        Self {
            base,
            downloads,
            documents,
            quarantine,
            store,
            host,
            roots,
            tool_deps,
            pins: PlanPins::default(),
        }
    }

    fn doc_ctx<'a>(&'a self, extractor: &'a dyn DocExtractor) -> DocToolCtx<'a> {
        DocToolCtx {
            extractor: Some(extractor),
            tool_deps: Some(&self.tool_deps),
            allow_vision: false,
            caller: None,
        }
    }

    fn tool_ctx<'a>(&'a self, schema_ctx: &'a mut SchemaCtx) -> ToolRunCtx<'a> {
        ToolRunCtx {
            host: self.host.as_ref(),
            roots: &self.roots,
            store: &self.store,
            pins: &self.pins,
            schema_ctx,
            run_id: "run_test",
            step_id: "s1",
            user_id: "local:test",
            has_content_taint: false,
            bot_id: None,
            thread_id: None,
        }
    }
}

impl Drop for ExtractEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

struct FakeExtractor {
    texts: BTreeMap<String, String>,
}

impl DocExtractor for FakeExtractor {
    fn extract<'a>(&'a self, _bytes: Vec<u8>, name: &'a str) -> ExtractFuture<'a, ExtractedText> {
        Box::pin(async move {
            let Some(text) = self.texts.get(name) else {
                return Err(RingError::new(
                    "extract_unsupported",
                    format!("fake unsupported '{name}'"),
                ));
            };
            Ok(ExtractedText {
                pages: vec![text.clone()],
                kind: "pdf".to_owned(),
                truncated: false,
                requires_review: false,
                tables: Vec::new(),
            })
        })
    }
}

fn invoice_fields_arg() -> Value {
    json!([
        { "name": "vendor", "type": "string" },
        { "name": "total", "type": "money" }
    ])
}

#[tokio::test]
async fn extract_fields_verified_value_becomes_typed_cell() {
    let env = ExtractEnv::new("verified_cell");
    fs::write(env.downloads.join("inv1.pdf"), b"%PDF-1.4\n").unwrap();
    let mut texts = BTreeMap::new();
    texts.insert(
        "inv1.pdf".to_owned(),
        "Vendor: Acme Corp\nTotal: 12,450.00\nDue: Net 30".to_owned(),
    );
    let extractor = FakeExtractor { texts };

    let llm = ScriptedLlm::new(vec![json!({
        "vendor": { "value": "Acme Corp", "quote": "Vendor: Acme Corp" },
        "total": { "value": "12,450.00", "quote": "Total: 12,450.00" }
    })
    .to_string()]);
    let mut model_calls = 0usize;
    let mut model_used = String::new();
    let mut schema_ctx = SchemaCtx::new();
    let doc_ctx = env.doc_ctx(&extractor);
    let mut tool_ctx = env.tool_ctx(&mut schema_ctx);
    let mut ext_ctx = ExtractRunCtx {
        llm: &llm,
        model_calls: &mut model_calls,
        model_used: &mut model_used,
        progress_tx: None,
    };

    let outcome = preview_with_extract(
        "extract_fields",
        json!({ "files": ["downloads:/inv1.pdf"], "fields": invoice_fields_arg() }),
        &mut tool_ctx,
        None,
        Some(&doc_ctx),
        Some(&mut ext_ctx),
    )
    .await
    .unwrap();

    let PreviewOutcome::Result { value, .. } = outcome else {
        panic!("expected immediate result");
    };
    assert_eq!(value["ok"], true);
    assert_eq!(value["requires_review"], false);
    assert_eq!(value["facts"]["t1.sum.total"], "12450");
    let tbl = schema_ctx.tables.get("t1").unwrap();
    assert!(tbl.rows[0][2].verified);
    assert_eq!(tbl.rows[0][2].value, TableCellValue::Number(12450.0));
}

#[tokio::test]
async fn extract_fields_quote_not_in_text_marks_review() {
    let env = ExtractEnv::new("bad_quote");
    fs::write(env.downloads.join("inv2.pdf"), b"%PDF-1.4\n").unwrap();
    let mut texts = BTreeMap::new();
    texts.insert(
        "inv2.pdf".to_owned(),
        "Vendor: Acme Corp\nAmount: 100.00".to_owned(),
    );
    let extractor = FakeExtractor { texts };

    let llm = ScriptedLlm::new(vec![json!({
        "vendor": { "value": "Acme Corp", "quote": "Vendor: Acme Corp" },
        "total": { "value": "999.00", "quote": "Grand Total: 999.00" }
    })
    .to_string()]);
    let mut model_calls = 0usize;
    let mut model_used = String::new();
    let mut schema_ctx = SchemaCtx::new();
    let doc_ctx = env.doc_ctx(&extractor);
    let mut tool_ctx = env.tool_ctx(&mut schema_ctx);
    let mut ext_ctx = ExtractRunCtx {
        llm: &llm,
        model_calls: &mut model_calls,
        model_used: &mut model_used,
        progress_tx: None,
    };

    let PreviewOutcome::Result { value, .. } = preview_with_extract(
        "extract_fields",
        json!({ "files": ["downloads:/inv2.pdf"], "fields": invoice_fields_arg() }),
        &mut tool_ctx,
        None,
        Some(&doc_ctx),
        Some(&mut ext_ctx),
    )
    .await
    .unwrap() else {
        panic!("expected result");
    };

    assert_eq!(value["requires_review"], true);
    assert_eq!(value["unverified_cells"], 1);
    assert!(value["unverified"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == "downloads:/inv2.pdf"));
    let tbl = schema_ctx.tables.get("t1").unwrap();
    assert!(!tbl.rows[0][2].verified);
    assert!(tbl.rows[0][2].display_text().ends_with(" (review)"));
}

#[tokio::test]
async fn extract_fields_value_not_inside_quote_marks_review() {
    let env = ExtractEnv::new("val_mismatch_quote");
    fs::write(env.downloads.join("inv3.pdf"), b"%PDF-1.4\n").unwrap();
    let mut texts = BTreeMap::new();
    texts.insert(
        "inv3.pdf".to_owned(),
        "Vendor: Beta Ltd\nTotal: 500.00".to_owned(),
    );
    let extractor = FakeExtractor { texts };

    let llm = ScriptedLlm::new(vec![json!({
        "vendor": { "value": "Beta Ltd", "quote": "Vendor: Beta Ltd" },
        "total": { "value": "12450.00", "quote": "Total: 500.00" }
    })
    .to_string()]);
    let mut model_calls = 0usize;
    let mut model_used = String::new();
    let mut schema_ctx = SchemaCtx::new();
    let doc_ctx = env.doc_ctx(&extractor);
    let mut tool_ctx = env.tool_ctx(&mut schema_ctx);
    let mut ext_ctx = ExtractRunCtx {
        llm: &llm,
        model_calls: &mut model_calls,
        model_used: &mut model_used,
        progress_tx: None,
    };

    let PreviewOutcome::Result { value, .. } = preview_with_extract(
        "extract_fields",
        json!({ "files": ["downloads:/inv3.pdf"], "fields": invoice_fields_arg() }),
        &mut tool_ctx,
        None,
        Some(&doc_ctx),
        Some(&mut ext_ctx),
    )
    .await
    .unwrap() else {
        panic!("expected result");
    };

    assert_eq!(value["requires_review"], true);
    assert_eq!(value["unverified_cells"], 1);
    let tbl = schema_ctx.tables.get("t1").unwrap();
    assert!(!tbl.rows[0][2].verified);
    assert!(tbl.rows[0][2].display_text().ends_with(" (review)"));
}

#[tokio::test]
async fn extract_fields_two_different_values_for_same_label_marks_review() {
    let env = ExtractEnv::new("hidden_total");
    fs::write(env.downloads.join("inv4.pdf"), b"%PDF-1.4\n").unwrap();
    let mut texts = BTreeMap::new();
    texts.insert(
        "inv4.pdf".to_owned(),
        "Vendor: Gamma Inc\nTotal: 1.00\nSummary Section\nTotal: 12,450.00".to_owned(),
    );
    let extractor = FakeExtractor { texts };

    let llm = ScriptedLlm::new(vec![json!({
        "vendor": { "value": "Gamma Inc", "quote": "Vendor: Gamma Inc" },
        "total": { "value": "12,450.00", "quote": "Total: 12,450.00" }
    })
    .to_string()]);
    let mut model_calls = 0usize;
    let mut model_used = String::new();
    let mut schema_ctx = SchemaCtx::new();
    let doc_ctx = env.doc_ctx(&extractor);
    let mut tool_ctx = env.tool_ctx(&mut schema_ctx);
    let mut ext_ctx = ExtractRunCtx {
        llm: &llm,
        model_calls: &mut model_calls,
        model_used: &mut model_used,
        progress_tx: None,
    };

    let PreviewOutcome::Result { value, .. } = preview_with_extract(
        "extract_fields",
        json!({ "files": ["downloads:/inv4.pdf"], "fields": invoice_fields_arg() }),
        &mut tool_ctx,
        None,
        Some(&doc_ctx),
        Some(&mut ext_ctx),
    )
    .await
    .unwrap() else {
        panic!("expected result");
    };

    assert_eq!(value["requires_review"], true);
    let tbl = schema_ctx.tables.get("t1").unwrap();
    assert!(!tbl.rows[0][2].verified);
    assert!(tbl.rows[0][2].display_text().ends_with(" (review)"));
}

#[tokio::test]
async fn sum_fact_uses_only_verified_cells_and_flags_incomplete() {
    let env = ExtractEnv::new("incomplete_sum");
    fs::write(env.downloads.join("a.pdf"), b"a").unwrap();
    fs::write(env.downloads.join("b.pdf"), b"b").unwrap();
    let mut texts = BTreeMap::new();
    texts.insert(
        "a.pdf".to_owned(),
        "Vendor: Alpha\nTotal: 100.00".to_owned(),
    );
    texts.insert("b.pdf".to_owned(), "Vendor: Beta\nTotal: 50.00".to_owned());
    let extractor = FakeExtractor { texts };

    let llm = ScriptedLlm::new(vec![
        json!({
            "vendor": { "value": "Alpha", "quote": "Vendor: Alpha" },
            "total": { "value": "100.00", "quote": "Total: 100.00" }
        })
        .to_string(),
        json!({
            "vendor": { "value": "Beta", "quote": "Vendor: Beta" },
            "total": { "value": "9999.00", "quote": "Total: 50.00" }
        })
        .to_string(),
    ]);
    let mut model_calls = 0usize;
    let mut model_used = String::new();
    let mut schema_ctx = SchemaCtx::new();
    let doc_ctx = env.doc_ctx(&extractor);
    let mut tool_ctx = env.tool_ctx(&mut schema_ctx);
    let mut ext_ctx = ExtractRunCtx {
        llm: &llm,
        model_calls: &mut model_calls,
        model_used: &mut model_used,
        progress_tx: None,
    };

    let PreviewOutcome::Result { value, .. } = preview_with_extract(
        "extract_fields",
        json!({
            "files": ["downloads:/a.pdf", "downloads:/b.pdf"],
            "fields": invoice_fields_arg()
        }),
        &mut tool_ctx,
        None,
        Some(&doc_ctx),
        Some(&mut ext_ctx),
    )
    .await
    .unwrap() else {
        panic!("expected result");
    };

    assert_eq!(value["facts"]["t1.count"], "2");
    assert_eq!(value["facts"]["t1.sum.total"], "100");
    assert_eq!(value["facts"]["t1.sum.total.complete"], false);
}

#[tokio::test]
async fn unsupported_file_gives_review_row_not_failure() {
    let env = ExtractEnv::new("unsupported_row");
    fs::write(env.downloads.join("blob.bin"), b"\x00\x01\x02").unwrap();
    let extractor = PlainTextExtractor;
    let llm = ScriptedLlm::new(vec![]);
    let mut model_calls = 0usize;
    let mut model_used = String::new();
    let mut schema_ctx = SchemaCtx::new();
    let doc_ctx = env.doc_ctx(&extractor);
    let mut tool_ctx = env.tool_ctx(&mut schema_ctx);
    let mut ext_ctx = ExtractRunCtx {
        llm: &llm,
        model_calls: &mut model_calls,
        model_used: &mut model_used,
        progress_tx: None,
    };

    let PreviewOutcome::Result { value, .. } = preview_with_extract(
        "extract_fields",
        json!({ "files": ["downloads:/blob.bin"], "fields": invoice_fields_arg() }),
        &mut tool_ctx,
        None,
        Some(&doc_ctx),
        Some(&mut ext_ctx),
    )
    .await
    .unwrap() else {
        panic!("expected result");
    };

    assert_eq!(value["ok"], true);
    assert_eq!(value["row_count"], 1);
    assert_eq!(value["requires_review"], true);
    assert_eq!(value["unverified_cells"], 2);
    assert_eq!(model_calls, 0);
}

#[tokio::test]
async fn extract_table_csv_facts_count_and_sum() {
    let env = ExtractEnv::new("csv_table");
    let mut csv = String::from("item,amount\n");
    for i in 1..=10 {
        csv.push_str(&format!("part_{i},{}\n", i * 10));
    }
    fs::write(env.downloads.join("parts.csv"), csv).unwrap();

    let extractor = PlainTextExtractor;
    let mut schema_ctx = SchemaCtx::new();
    let doc_ctx = env.doc_ctx(&extractor);
    let mut tool_ctx = env.tool_ctx(&mut schema_ctx);

    let PreviewOutcome::Result { value, .. } = preview_with_extract(
        "extract_table",
        json!({ "file": "downloads:/parts.csv" }),
        &mut tool_ctx,
        None,
        Some(&doc_ctx),
        None,
    )
    .await
    .unwrap() else {
        panic!("expected result");
    };

    assert_eq!(value["ok"], true);
    assert_eq!(value["table"], "t1");
    assert_eq!(value["row_count"], 10);
    assert_eq!(value["facts"]["t1.count"], "10");
    assert_eq!(value["facts"]["t1.sum.amount"], "550");
    assert_eq!(value["facts"]["t1.min.amount"], "10");
    assert_eq!(value["facts"]["t1.max.amount"], "100");
}

#[tokio::test]
async fn table_to_xlsx_writes_total_row_computed_by_code() {
    let env = ExtractEnv::new("xlsx_totals");
    fs::write(
        env.downloads.join("costs.csv"),
        "vendor,cost\nAlpha,120.50\nBeta,79.50\n",
    )
    .unwrap();

    let extractor = PlainTextExtractor;
    let mut schema_ctx = SchemaCtx::new();
    let doc_ctx = env.doc_ctx(&extractor);
    let mut tool_ctx = env.tool_ctx(&mut schema_ctx);

    preview_with_extract(
        "extract_table",
        json!({ "file": "downloads:/costs.csv" }),
        &mut tool_ctx,
        None,
        Some(&doc_ctx),
        None,
    )
    .await
    .unwrap();

    let PreviewOutcome::Result { value, .. } = preview_with_extract(
        "table_to_xlsx",
        json!({ "table": "t1", "sheet_name": "Costs", "file_stem": "costs_out" }),
        &mut tool_ctx,
        None,
        Some(&doc_ctx),
        None,
    )
    .await
    .unwrap() else {
        panic!("expected result");
    };

    assert_eq!(value["ok"], true);
    assert_eq!(value["rows"], 3);
    let art_id = value["artifact_id"].as_str().unwrap();
    let loaded = env
        .tool_deps
        .artifacts
        .get_bytes(art_id)
        .unwrap()
        .expect("xlsx artifact exists");

    let mut archive = ZipArchive::new(std::io::Cursor::new(&loaded.bytes)).unwrap();
    let mut sheet_xml = String::new();
    archive
        .by_name("xl/worksheets/sheet1.xml")
        .unwrap()
        .read_to_string(&mut sheet_xml)
        .unwrap();
    let shared_xml = archive
        .by_name("xl/sharedStrings.xml")
        .ok()
        .map(|mut f| {
            let mut s = String::new();
            let _ = f.read_to_string(&mut s);
            s
        })
        .unwrap_or_default();

    assert!(
        sheet_xml.contains("TOTAL") || shared_xml.contains("TOTAL"),
        "expected TOTAL label in xlsx xml"
    );
    assert!(
        sheet_xml.contains(">200<") || sheet_xml.contains(">200.0<"),
        "expected computed sum 200 in last row: {sheet_xml}"
    );
}

#[tokio::test]
async fn find_duplicates_keeps_oldest_as_original() {
    let env = ExtractEnv::new("dups");
    let p_old = env.downloads.join("oldest.txt");
    let p_mid = env.downloads.join("middle.txt");
    let p_new = env.downloads.join("newest_copy.txt");
    let p_uniq = env.downloads.join("unique.txt");

    fs::write(&p_old, b"identical payload 1234").unwrap();
    fs::write(&p_mid, b"identical payload 1234").unwrap();
    fs::write(&p_new, b"identical payload 1234").unwrap();
    fs::write(&p_uniq, b"completely different").unwrap();

    let now = SystemTime::now();
    File::options()
        .write(true)
        .open(&p_old)
        .unwrap()
        .set_modified(now - Duration::from_secs(300))
        .unwrap();
    File::options()
        .write(true)
        .open(&p_mid)
        .unwrap()
        .set_modified(now - Duration::from_secs(120))
        .unwrap();
    File::options()
        .write(true)
        .open(&p_new)
        .unwrap()
        .set_modified(now)
        .unwrap();

    let mut schema_ctx = SchemaCtx::new();
    let mut tool_ctx = env.tool_ctx(&mut schema_ctx);
    let PreviewOutcome::Result { value, .. } = preview_with_extract(
        "find_duplicates",
        json!({ "root": "downloads:/" }),
        &mut tool_ctx,
        None,
        None,
        None,
    )
    .await
    .unwrap() else {
        panic!("expected result");
    };

    assert_eq!(value["group_count"], 1);
    assert_eq!(value["extra_count"], 2);
    let grp = &value["groups"][0];
    let keep_h = grp["keep"].as_str().unwrap();
    assert_eq!(schema_ctx.handles[keep_h].name, "oldest.txt");
    let extra_names: Vec<&str> = grp["extra"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| schema_ctx.handles[h.as_str().unwrap()].name.as_str())
        .collect();
    assert_eq!(extra_names, vec!["middle.txt", "newest_copy.txt"]);
}

#[tokio::test]
async fn archive_files_creates_zip_through_journal_and_undo_removes_it() {
    let env = ExtractEnv::new("archive_undo");
    fs::write(env.downloads.join("one.txt"), b"hello one").unwrap();
    fs::write(env.downloads.join("two.txt"), b"hello two").unwrap();

    let mut schema_ctx = SchemaCtx::new();
    let mut tool_ctx = env.tool_ctx(&mut schema_ctx);

    let PreviewOutcome::Approval { prepared, .. } = preview_with_extract(
        "archive_files",
        json!({
            "files": ["downloads:/one.txt", "downloads:/two.txt"],
            "archive": "downloads:/bundle.zip"
        }),
        &mut tool_ctx,
        None,
        None,
        None,
    )
    .await
    .unwrap() else {
        panic!("expected approval");
    };

    let applied = apply_with_artifacts(
        "archive_files",
        *prepared,
        &[],
        &mut tool_ctx,
        Some(&env.tool_deps.artifacts),
    )
    .await
    .unwrap();
    assert_eq!(applied["ok"], true);
    let jid = applied["journal_id"].as_str().unwrap().to_owned();
    let zip_path = env.downloads.join("bundle.zip");
    assert!(zip_path.is_file());

    let zf = File::open(&zip_path).unwrap();
    let mut za = ZipArchive::new(zf).unwrap();
    let mut names: Vec<String> = (0..za.len())
        .map(|i| za.by_index(i).unwrap().name().to_owned())
        .collect();
    names.sort();
    assert_eq!(names, vec!["one.txt", "two.txt"]);
    drop(za);

    let undo = undo_journal(env.host.as_ref(), &env.store, &jid, "local:test")
        .await
        .unwrap();
    assert_eq!(undo.undone, 1);
    assert!(!zip_path.exists());
    assert!(env
        .quarantine
        .join(&jid)
        .join("0__undo_bundle.zip")
        .is_file());
    assert!(env.downloads.join("one.txt").is_file());
    assert!(env.downloads.join("two.txt").is_file());
}

#[tokio::test]
async fn answer_with_unsupported_numeral_is_replaced_after_one_retry() {
    let env = ExtractEnv::new("prose_retry_fallback");
    fs::write(
        env.documents.join("notes.txt"),
        b"Project Alpha passed checks.",
    )
    .unwrap();

    let recipes_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../recipes");
    let recipes = load_recipes_dir(&recipes_dir).unwrap();

    let llm = Arc::new(ScriptedLlm::new(vec![
        // Phase-1 pinned slot extraction (source)
        json!({ "source": { "root": "documents", "rel": "" } }).to_string(),
        // Phase-2 other slot extraction (name_filter)
        json!({ "name_filter": "notes" }).to_string(),
        // Fill file for read_document
        json!({ "file": "f1" }).to_string(),
        // Prose attempt 1: ungrounded numeral 99999
        "Project Alpha had 99999 errors yesterday.".to_owned(),
        // Prose attempt 2 (one retry): still ungrounded numeral 88888
        "Project Alpha works well. The hidden count was 88888.".to_owned(),
    ]));
    let llm_dyn: Arc<dyn sovereign_agent::AgentLlm> = llm.clone();
    let approvals = Arc::new(ApprovalHub::new());
    let sink = Arc::new(NullAuditSink);

    let runtime = Arc::new(
        RingRuntime::new(
            Arc::clone(&env.store),
            env.host.clone(),
            Arc::clone(&env.roots),
            env.quarantine.clone(),
            recipes,
            llm_dyn,
            approvals,
            sink,
            RingRuntimeConfig::default(),
        )
        .with_tool_deps(Arc::clone(&env.tool_deps))
        .with_extractor(Arc::new(PlainTextExtractor)),
    );

    let run_id = runtime
        .start_run(StartRun {
            prompt: "Summarize the notes document in Documents".to_owned(),
            attachments: Vec::new(),
            mode: RunMode::Run,
            auto_approve: AutoApprove::None,
            user_id: "local:test".to_owned(),
            client: "cli".to_owned(),
            thread_id: None,
            ..StartRun::default()
        })
        .unwrap();

    let mut rx = runtime.subscribe(&run_id, 0).unwrap();
    let mut events: Vec<RingEvent> = Vec::new();
    while let Some(ev) = rx.recv().await {
        let terminal = ev.event == "done" || ev.event == "error";
        events.push(ev);
        if terminal {
            break;
        }
    }
    let done = events.last().unwrap();
    assert_eq!(done.event, "done", "events: {events:?}");
    let final_summary = done.data["summary"].as_str().unwrap_or("");
    assert!(
        final_summary.contains(UNVERIFIED_PROSE_FALLBACK),
        "expected fallback sentence in '{final_summary}'"
    );
    assert!(!final_summary.contains("88888"));
    assert!(final_summary.contains("Project Alpha works well."));
    assert_eq!(llm.requests().len(), 5);
}

#[tokio::test]
async fn copy_files_from_artifact_saves_to_desktop_through_journal() {
    let env = ExtractEnv::new("copy_artifact");
    fs::write(env.downloads.join("nums.csv"), "k,v\na,10\nb,20\n").unwrap();

    let extractor = PlainTextExtractor;
    let mut schema_ctx = SchemaCtx::new();
    let doc_ctx = env.doc_ctx(&extractor);
    let mut tool_ctx = env.tool_ctx(&mut schema_ctx);

    preview_with_extract(
        "extract_table",
        json!({ "file": "downloads:/nums.csv" }),
        &mut tool_ctx,
        None,
        Some(&doc_ctx),
        None,
    )
    .await
    .unwrap();

    let PreviewOutcome::Result { value, .. } = preview_with_extract(
        "table_to_xlsx",
        json!({ "table": "t1", "file_stem": "nums_export" }),
        &mut tool_ctx,
        None,
        Some(&doc_ctx),
        None,
    )
    .await
    .unwrap() else {
        panic!("expected xlsx artifact");
    };
    let art_vpath = value["path"].as_str().unwrap().to_owned();

    let PreviewOutcome::Approval { prepared, .. } = preview_with_extract(
        "copy_files",
        json!({
            "dest": "desktop:/",
            "groups": [{ "folder": "", "files": [art_vpath] }]
        }),
        &mut tool_ctx,
        None,
        Some(&doc_ctx),
        None,
    )
    .await
    .unwrap() else {
        panic!("expected approval");
    };

    let applied = apply_with_artifacts(
        "copy_files",
        *prepared,
        &[],
        &mut tool_ctx,
        Some(&env.tool_deps.artifacts),
    )
    .await
    .unwrap();
    assert_eq!(applied["ok"], true);
    assert_eq!(applied["applied"], 1);
    let copied_to = applied["moved"][0]["to"].as_str().unwrap();
    let copied_vp = VPath::parse_syntax(copied_to).unwrap();
    let abs_copied = env.roots.resolve_read(&copied_vp).unwrap();
    assert!(abs_copied.is_file());
}

#[tokio::test]
async fn archive_files_remove_originals_skips_trash_when_archive_excluded() {
    let env = ExtractEnv::new("archive_exclude_safe");
    let one = env.downloads.join("keep1.txt");
    let two = env.downloads.join("keep2.txt");
    fs::write(&one, b"important one").unwrap();
    fs::write(&two, b"important two").unwrap();

    let mut schema_ctx = SchemaCtx::new();
    let mut tool_ctx = env.tool_ctx(&mut schema_ctx);

    let PreviewOutcome::Approval { prepared, .. } = preview_with_extract(
        "archive_files",
        json!({
            "files": ["downloads:/keep1.txt", "downloads:/keep2.txt"],
            "archive": "downloads:/excluded.zip",
            "remove_originals": true
        }),
        &mut tool_ctx,
        None,
        None,
        None,
    )
    .await
    .unwrap() else {
        panic!("expected approval");
    };

    // Excluding op 0 (the Archive op) must refuse trashing originals so zero data loss occurs.
    let applied = apply_with_artifacts(
        "archive_files",
        *prepared,
        &[0],
        &mut tool_ctx,
        Some(&env.tool_deps.artifacts),
    )
    .await
    .unwrap();

    assert_eq!(applied["ok"], false);
    assert_eq!(applied["applied"], 0);
    assert_eq!(applied["failed"].as_array().unwrap().len(), 2);
    assert!(!env.downloads.join("excluded.zip").exists());
    assert!(one.is_file());
    assert!(two.is_file());
}

#[test]
fn check_numerals_catches_small_ungrounded_integers_and_allows_list_markers() {
    let evidence = "Inspection summary:\n1. Pump-A passed.\n";
    let bad = check_numerals("There were 3 pumps with 12 warnings.", evidence);
    assert!(!bad.ok);
    let flagged: Vec<&str> = bad.unsupported.iter().map(|c| c.text.as_str()).collect();
    assert!(flagged.contains(&"3"), "expected '3' flagged: {flagged:?}");
    assert!(
        flagged.contains(&"12"),
        "expected '12' flagged: {flagged:?}"
    );

    let ok_list = check_numerals("1. Pump-A passed.\n2) Bearing clean.", evidence);
    assert!(
        ok_list.ok,
        "line-start list markers should pass: {:?}",
        ok_list.unsupported
    );
}

#[tokio::test]
async fn extract_table_rejects_table_arg_and_picks_by_hint_or_largest() {
    struct MultiTableExtractor;
    impl DocExtractor for MultiTableExtractor {
        fn extract<'a>(
            &'a self,
            _bytes: Vec<u8>,
            _name: &'a str,
        ) -> ExtractFuture<'a, ExtractedText> {
            Box::pin(async move {
                Ok(ExtractedText {
                    pages: vec!["text".to_owned()],
                    kind: "pdf".to_owned(),
                    truncated: false,
                    requires_review: false,
                    tables: vec![
                        DocTable {
                            name: "small".to_owned(),
                            header: vec!["metric".to_owned(), "val".to_owned()],
                            rows: vec![vec![
                                TableCellValue::Text("a".to_owned()),
                                TableCellValue::Number(1.0),
                            ]],
                            page: Some(1),
                        },
                        DocTable {
                            name: "budget".to_owned(),
                            header: vec!["vendor".to_owned(), "cost".to_owned()],
                            rows: vec![
                                vec![
                                    TableCellValue::Text("x".to_owned()),
                                    TableCellValue::Number(10.0),
                                ],
                                vec![
                                    TableCellValue::Text("y".to_owned()),
                                    TableCellValue::Number(20.0),
                                ],
                            ],
                            page: Some(2),
                        },
                    ],
                })
            })
        }
    }

    let schema = (find_tool("extract_table").unwrap().schema)(&SchemaCtx::new());
    assert!(schema["properties"].get("table").is_none());

    let env = ExtractEnv::new("multi_tbl");
    fs::write(env.downloads.join("multi.pdf"), b"%PDF-1.4\n").unwrap();
    let extractor = MultiTableExtractor;
    let doc_ctx = env.doc_ctx(&extractor);
    let mut schema_ctx = SchemaCtx::new();
    let mut tool_ctx = env.tool_ctx(&mut schema_ctx);

    let err = preview_with_extract(
        "extract_table",
        json!({ "file": "downloads:/multi.pdf", "table": "budget" }),
        &mut tool_ctx,
        None,
        Some(&doc_ctx),
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "invalid_input");

    let PreviewOutcome::Result { value, .. } = preview_with_extract(
        "extract_table",
        json!({ "file": "downloads:/multi.pdf", "header_hint": "metric" }),
        &mut tool_ctx,
        None,
        Some(&doc_ctx),
        None,
    )
    .await
    .unwrap() else {
        panic!("expected hint result");
    };
    assert_eq!(value["headers"], json!(["metric", "val"]));

    let PreviewOutcome::Result { value: largest, .. } = preview_with_extract(
        "extract_table",
        json!({ "file": "downloads:/multi.pdf" }),
        &mut tool_ctx,
        None,
        Some(&doc_ctx),
        None,
    )
    .await
    .unwrap() else {
        panic!("expected largest result");
    };
    assert_eq!(largest["headers"], json!(["vendor", "cost"]));
    assert_eq!(largest["row_count"], 2);
}

#[tokio::test]
async fn fill_args_rejects_angle_placeholder_root_and_retries_cleanly() {
    let llm = ScriptedLlm::new(vec![
        json!({ "file": "<root>:/notes.txt" }).to_string(),
        json!({ "file": "downloads:/notes.txt" }).to_string(),
    ]);
    let step = RecipeStepDef {
        id: "read".to_owned(),
        tool: "read_document".to_owned(),
        title: "Read notes".to_owned(),
        args: BTreeMap::new(),
        fill: vec!["file".to_owned()],
        hint: None,
        context: Vec::new(),
        agent: None,
        on_error: "abort".to_owned(),
        effect: None,
        only_when_slot: None,
        only_when_nonempty: None,
    };
    let mut schema_ctx = SchemaCtx::new();
    schema_ctx.available_roots = vec!["downloads".to_owned(), "documents".to_owned()];

    let mut calls = 0usize;
    let mut model = String::new();
    let filled = fill_args(
        &llm,
        &step,
        &schema_ctx,
        "Read notes.txt from Downloads",
        "",
        &mut calls,
        &mut model,
    )
    .await
    .unwrap();

    assert_eq!(filled["file"], "downloads:/notes.txt");
    assert_eq!(calls, 2);
    let req0 = &llm.requests()[0];
    let sys = &req0.messages[0].content;
    let usr = &req0.messages[1].content;
    assert!(!sys.contains("<root>"));
    assert!(usr.contains("downloads:/, documents:/"));
}

#[tokio::test]
async fn make_docx_sanitizes_unknown_placeholder_and_unsupported_title_heading() {
    let env = ExtractEnv::new("docx_sanitize");
    fs::write(env.documents.join("source.txt"), b"Pump output stable.").unwrap();
    let domains = vec!["plant.local".to_owned()];
    create_contact(
        &env.store,
        "local:test",
        "Priya Nair",
        "priya@plant.local",
        "supervisor",
        "",
        "manual",
        &domains,
    )
    .unwrap();

    let recipes_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../recipes");
    let recipes = load_recipes_dir(&recipes_dir).unwrap();

    let bad_docx = json!({
        "filename": "weekly",
        "title": "Report with 77 errors",
        "subtitle": "Sub {{missing_fact}} check.",
        "sections": [{
            "heading": "Finding 88",
            "paragraphs": ["Clean detail. Invented 99 metrics."]
        }]
    })
    .to_string();

    let llm = Arc::new(ScriptedLlm::new(vec![
        // Phase-1 pinned slots: source, recipient
        json!({ "source": { "root": "documents", "rel": "" }, "recipient": "priya@plant.local" })
            .to_string(),
        // Phase-2 other slots: name_filter
        json!({ "name_filter": "source" }).to_string(),
        // read_document file fill
        json!({ "file": "f1" }).to_string(),
        // make_docx fill attempt 1 (fails verifier: 77, {{missing_fact}}, 88, 99)
        bad_docx.clone(),
        // make_docx fill attempt 2 (still fails -> sanitized across title, subtitle, heading, paragraphs)
        bad_docx,
        // email_draft fill (auto-denied or cancelled before send; cover draft created cleanly)
        json!({
            "subject": "Weekly report",
            "body": "Please find the weekly report attached.",
            "attachments": []
        })
        .to_string(),
    ]));
    let llm_dyn: Arc<dyn sovereign_agent::AgentLlm> = llm.clone();
    let approvals = Arc::new(ApprovalHub::new());
    let sink = Arc::new(NullAuditSink);

    let runtime = Arc::new(
        RingRuntime::new(
            Arc::clone(&env.store),
            env.host.clone(),
            Arc::clone(&env.roots),
            env.quarantine.clone(),
            recipes,
            llm_dyn,
            approvals,
            sink,
            RingRuntimeConfig {
                approval_timeout_secs: 1,
                ..RingRuntimeConfig::default()
            },
        )
        .with_tool_deps(Arc::clone(&env.tool_deps))
        .with_extractor(Arc::new(PlainTextExtractor))
        .with_mail(
            MailPolicyConfig {
                allowed_recipient_domains: vec!["plant.local".to_owned()],
                ..MailPolicyConfig::default()
            },
            None,
            None,
        ),
    );

    let run_id = runtime
        .start_run(StartRun {
            prompt: "Create weekly report from Documents for priya@plant.local".to_owned(),
            attachments: Vec::new(),
            mode: RunMode::DryRun,
            auto_approve: AutoApprove::None,
            user_id: "local:test".to_owned(),
            client: "cli".to_owned(),
            thread_id: None,
            ..StartRun::default()
        })
        .unwrap();

    let mut rx = runtime.subscribe(&run_id, 0).unwrap();
    let mut events: Vec<RingEvent> = Vec::new();
    while let Some(ev) = rx.recv().await {
        let terminal = ev.event == "done" || ev.event == "error";
        events.push(ev);
        if terminal {
            break;
        }
    }

    let verifier_ev = events
        .iter()
        .find(|e| {
            e.event == "verifier"
                && e.data["step_id"]
                    .as_str()
                    .is_some_and(|s| s.ends_with("doc"))
        })
        .unwrap_or_else(|| panic!("verifier event missing in events: {events:?}"));
    assert_eq!(verifier_ev.data["ok"], false);

    let art_ev = events
        .iter()
        .find(|e| e.event == "artifact" && e.data["kind"] == "docx")
        .expect("docx artifact event");
    let art_id = art_ev.data["id"].as_str().unwrap();
    let loaded = env.tool_deps.artifacts.get_bytes(art_id).unwrap().unwrap();
    let mut za = ZipArchive::new(std::io::Cursor::new(&loaded.bytes)).unwrap();
    let mut doc_xml = String::new();
    za.by_name("word/document.xml")
        .unwrap()
        .read_to_string(&mut doc_xml)
        .unwrap();

    assert!(!doc_xml.contains("77"));
    assert!(!doc_xml.contains("{{missing_fact}}"));
    assert!(!doc_xml.contains("88"));
    assert!(!doc_xml.contains("99"));
    assert!(doc_xml.contains("Clean detail."));
    assert!(doc_xml.contains(UNVERIFIED_PROSE_FALLBACK));
}

#[tokio::test]
async fn archive_failure_before_trash_leaves_originals_intact() {
    let env = ExtractEnv::new("archive_fail_safe");
    let intact = env.downloads.join("intact.txt");
    fs::write(&intact, b"keep me safe").unwrap();

    let jid = JournalId::new().0;
    let missing_vp = VPath::parse_syntax("downloads:/missing_src.txt").unwrap();
    let intact_vp = VPath::parse_syntax("downloads:/intact.txt").unwrap();
    let zip_vp = VPath::parse_syntax("downloads:/fail_bundle.zip").unwrap();
    let batch = Batch {
        journal_id: jid.clone(),
        kind: BatchOpKind::Archive,
        ops: vec![
            PlannedOp {
                op: FileOp::Archive {
                    idx: 0,
                    to: zip_vp,
                    sources: vec![missing_vp],
                },
                expected_size: Some(10),
                expected_mtime_ns: None,
                expected_modified: None,
                conflict: None,
                pre_skipped: false,
            },
            PlannedOp {
                op: FileOp::Trash {
                    idx: 1,
                    journal_id: jid,
                    from: intact_vp,
                    sha256: None,
                },
                expected_size: Some(12),
                expected_mtime_ns: None,
                expected_modified: None,
                conflict: None,
                pre_skipped: false,
            },
        ],
        preview: FileOpsPreview {
            kind: "file_ops".to_owned(),
            journal_id: String::new(),
            counts: FileOpsCounts::default(),
            ops: Vec::new(),
            truncated: false,
        },
    };

    let res = apply_batch_with_artifacts(
        env.host.as_ref(),
        Some(&env.roots),
        Some(&env.tool_deps.artifacts),
        &env.store,
        &batch,
        &[],
        BatchApplyMeta {
            run_id: "run_fail_test",
            step_id: "pack",
            user_id: "local:test",
            label: "Archive with failure",
        },
    )
    .await
    .unwrap();

    assert_eq!(res.status, JournalStatus::Partial);
    assert_eq!(res.applied, 0);
    assert_eq!(res.failed.len(), 2);
    assert_eq!(res.failed[0].idx, 0);
    assert_eq!(res.failed[1].idx, 1);
    assert_eq!(res.failed[1].reason, "archive skipped or failed");
    assert!(!env.downloads.join("fail_bundle.zip").exists());
    assert!(intact.is_file());
    assert_eq!(fs::read(&intact).unwrap(), b"keep me safe");
}

#[tokio::test]
async fn make_docx_sanitizes_unclosed_placeholder() {
    let env = ExtractEnv::new("docx_unclosed_ph");
    fs::write(env.documents.join("source.txt"), b"Pump output stable.").unwrap();
    let domains = vec!["plant.local".to_owned()];
    create_contact(
        &env.store,
        "local:test",
        "Priya Nair",
        "priya@plant.local",
        "supervisor",
        "",
        "manual",
        &domains,
    )
    .unwrap();

    let recipes_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../recipes");
    let recipes = load_recipes_dir(&recipes_dir).unwrap();

    let bad_docx = json!({
        "filename": "weekly_unclosed",
        "title": "Status {{fact",
        "subtitle": "Clean subtitle.",
        "sections": [{
            "heading": "Heading {{fact",
            "paragraphs": ["Clean paragraph.", "Broken line {{fact"]
        }]
    })
    .to_string();

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({ "source": { "root": "documents", "rel": "" }, "recipient": "priya@plant.local" })
            .to_string(),
        json!({ "name_filter": "source" }).to_string(),
        json!({ "file": "f1" }).to_string(),
        bad_docx.clone(),
        bad_docx,
        json!({
            "subject": "Weekly report",
            "body": "Please find the weekly report attached.",
            "attachments": []
        })
        .to_string(),
    ]));
    let llm_dyn: Arc<dyn sovereign_agent::AgentLlm> = llm.clone();
    let runtime = Arc::new(
        RingRuntime::new(
            Arc::clone(&env.store),
            env.host.clone(),
            Arc::clone(&env.roots),
            env.quarantine.clone(),
            recipes,
            llm_dyn,
            Arc::new(ApprovalHub::new()),
            Arc::new(NullAuditSink),
            RingRuntimeConfig {
                approval_timeout_secs: 1,
                ..RingRuntimeConfig::default()
            },
        )
        .with_tool_deps(Arc::clone(&env.tool_deps))
        .with_extractor(Arc::new(PlainTextExtractor))
        .with_mail(
            MailPolicyConfig {
                allowed_recipient_domains: vec!["plant.local".to_owned()],
                ..MailPolicyConfig::default()
            },
            None,
            None,
        ),
    );

    let run_id = runtime
        .start_run(StartRun {
            prompt: "Create weekly report from Documents for priya@plant.local".to_owned(),
            attachments: Vec::new(),
            mode: RunMode::DryRun,
            auto_approve: AutoApprove::None,
            user_id: "local:test".to_owned(),
            client: "cli".to_owned(),
            thread_id: None,
            ..StartRun::default()
        })
        .unwrap();

    let mut rx = runtime.subscribe(&run_id, 0).unwrap();
    let mut events: Vec<RingEvent> = Vec::new();
    while let Some(ev) = rx.recv().await {
        let terminal = ev.event == "done" || ev.event == "error";
        events.push(ev);
        if terminal {
            break;
        }
    }

    let verifier_ev = events
        .iter()
        .find(|e| {
            e.event == "verifier"
                && e.data["step_id"]
                    .as_str()
                    .is_some_and(|s| s.ends_with("doc"))
        })
        .expect("verifier event for make_docx");
    assert_eq!(verifier_ev.data["ok"], false);

    let art_ev = events
        .iter()
        .find(|e| e.event == "artifact" && e.data["kind"] == "docx")
        .expect("docx artifact event");
    let art_id = art_ev.data["id"].as_str().unwrap();
    let loaded = env.tool_deps.artifacts.get_bytes(art_id).unwrap().unwrap();
    let mut za = ZipArchive::new(std::io::Cursor::new(&loaded.bytes)).unwrap();
    let mut doc_xml = String::new();
    za.by_name("word/document.xml")
        .unwrap()
        .read_to_string(&mut doc_xml)
        .unwrap();

    assert!(!doc_xml.contains("{{fact"));
    assert!(!doc_xml.contains("{{"));
    assert!(doc_xml.contains("Clean subtitle."));
    assert!(doc_xml.contains("Clean paragraph."));
    assert!(doc_xml.contains(UNVERIFIED_PROSE_FALLBACK));
}

#[tokio::test]
async fn call_extract_fields_rejects_empty_and_code_values_on_retry() {
    let fields = vec![ExtractFieldClaimSpec {
        name: "invoice_total".to_owned(),
        field_type: "money".to_owned(),
        description: None,
    }];
    let text = "Vendor: Acme\nTotal: 12,450.00";

    for bad_val in ["", "strconv(12450.00)"] {
        let llm = ScriptedLlm::new(vec![
            json!({
                "invoice_total": { "value": bad_val, "quote": "Total: 12,450.00" }
            })
            .to_string(),
            json!({
                "invoice_total": { "value": "12450.00", "quote": "Total: 12,450.00" }
            })
            .to_string(),
        ]);
        let mut model_calls = 0usize;
        let mut model_used = String::new();
        let res = call_extract_fields(
            &llm,
            "inv.pdf",
            text,
            &fields,
            &mut model_calls,
            &mut model_used,
        )
        .await
        .unwrap();
        assert_eq!(model_calls, 2);
        assert_eq!(res["invoice_total"].value.as_deref(), Some("12450.00"));
    }
}

#[tokio::test]
async fn search_files_rejects_file_path_root_with_parent_hint() {
    let env = ExtractEnv::new("folder_root_check");
    let logs = env.documents.join("logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(logs.join("pump_p12_readings.csv"), b"pump,rms\nP-12,4.8\n").unwrap();
    fs::write(env.documents.join("notes.txt"), b"hello").unwrap();

    // Direct validation rejects both missing file inside existing folder and existing file.
    let err_missing_file =
        validate_folder_vpath(&env.roots, "root", "documents:/logs/P-12_readings.csv").unwrap_err();
    assert!(
        err_missing_file.message.contains("documents:/logs"),
        "{}",
        err_missing_file.message
    );
    let err_existing_file =
        validate_folder_vpath(&env.roots, "root", "documents:/notes.txt").unwrap_err();
    assert!(
        err_existing_file.message.contains("documents:/"),
        "{}",
        err_existing_file.message
    );
    validate_folder_vpath(&env.roots, "root", "documents:/logs").unwrap();

    // fill_args retries when 7B emits the file path and succeeds on parent folder.
    let mut sctx = SchemaCtx::new();
    sctx.available_roots = env.roots.available_names();
    sctx.roots = Some(Arc::clone(&env.roots));
    let step = RecipeStepDef {
        id: "find".to_owned(),
        tool: "search_files".to_owned(),
        title: "Search logs".to_owned(),
        agent: None,
        args: BTreeMap::new(),
        fill: vec!["root".to_owned()],
        hint: None,
        context: Vec::new(),
        on_error: "stop".to_owned(),
        effect: None,
        only_when_slot: None,
        only_when_nonempty: None,
    };
    let llm = ScriptedLlm::new(vec![
        json!({ "root": "documents:/logs/P-12_readings.csv" }).to_string(),
        json!({ "root": "documents:/logs" }).to_string(),
    ]);
    let mut model_calls = 0usize;
    let mut model_used = String::new();
    let filled = fill_args(
        &llm,
        &step,
        &sctx,
        "Find P-12 CSV",
        "root hint",
        &mut model_calls,
        &mut model_used,
    )
    .await
    .unwrap();
    assert_eq!(model_calls, 2);
    assert_eq!(filled["root"], json!("documents:/logs"));
}

#[tokio::test]
async fn call_extract_fields_uses_numeric_schema_and_accepts_json_numbers() {
    let llm = ScriptedLlm::new(vec![json!({
        "invoice_total": { "value": 12450.5, "quote": "Total: $12,450.50" },
        "vendor": { "value": "Acme Corp", "quote": "Vendor: Acme Corp" }
    })
    .to_string()]);
    let fields = vec![
        ExtractFieldClaimSpec {
            name: "invoice_total".to_owned(),
            field_type: "money".to_owned(),
            description: None,
        },
        ExtractFieldClaimSpec {
            name: "vendor".to_owned(),
            field_type: "string".to_owned(),
            description: None,
        },
    ];
    let mut calls = 0usize;
    let mut used = String::new();
    let res = call_extract_fields(
        &llm,
        "inv.pdf",
        "Vendor: Acme Corp\nTotal: $12,450.50",
        &fields,
        &mut calls,
        &mut used,
    )
    .await
    .unwrap();
    assert_eq!(calls, 1);
    assert_eq!(res["invoice_total"].value.as_deref(), Some("12450.5"));
    assert_eq!(res["vendor"].value.as_deref(), Some("Acme Corp"));

    let reqs = llm.requests();
    let schema = reqs[0].json_schema.as_ref().unwrap();
    assert_eq!(
        schema["properties"]["invoice_total"]["properties"]["value"]["type"],
        json!(["number", "null"])
    );
    assert_eq!(
        schema["properties"]["vendor"]["properties"]["value"]["type"],
        json!(["string", "null"])
    );
}

#[tokio::test]
async fn fill_args_rejects_multiple_joined_vpaths_and_retries_cleanly() {
    let env = ExtractEnv::new("multi_vpath_retry");
    let mut sctx = SchemaCtx::new();
    sctx.available_roots = env.roots.available_names();
    sctx.roots = Some(Arc::clone(&env.roots));
    let step = RecipeStepDef {
        id: "read1".to_owned(),
        tool: "read_document".to_owned(),
        title: "Read invoice".to_owned(),
        agent: None,
        args: BTreeMap::new(),
        fill: vec!["file".to_owned()],
        hint: None,
        context: Vec::new(),
        on_error: "stop".to_owned(),
        effect: None,
        only_when_slot: None,
        only_when_nonempty: None,
    };
    let llm = ScriptedLlm::new(vec![
        json!({ "file": "downloads:/invoice1.pdf downloads:/invoice2.pdf" }).to_string(),
        json!({ "file": "downloads:/invoice1.pdf" }).to_string(),
    ]);
    let mut model_calls = 0usize;
    let mut model_used = String::new();
    let filled = fill_args(
        &llm,
        &step,
        &sctx,
        "Read the invoice PDFs",
        "no handles",
        &mut model_calls,
        &mut model_used,
    )
    .await
    .unwrap();
    assert_eq!(model_calls, 2);
    assert_eq!(filled["file"], json!("downloads:/invoice1.pdf"));
}

#[tokio::test]
async fn verify_calculation_resolves_ring_vpath_without_ads_error() {
    let env = ExtractEnv::new("verify_calc_vpath");
    let logs = env.documents.join("logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(logs.join("p12.csv"), b"time,rms\n08:00,3.0\n08:01,5.0\n").unwrap();

    let mut sctx = SchemaCtx::new();
    sctx.available_roots = env.roots.available_names();
    sctx.roots = Some(Arc::clone(&env.roots));
    let mut tool_ctx = ToolRunCtx {
        host: env.host.as_ref(),
        roots: &env.roots,
        store: &env.store,
        pins: &env.pins,
        schema_ctx: &mut sctx,
        run_id: "rr_test_calc",
        step_id: "s1",
        user_id: "local:test",
        has_content_taint: false,
        bot_id: None,
        thread_id: None,
    };
    let doc_ctx = DocToolCtx {
        extractor: None,
        tool_deps: Some(env.tool_deps.as_ref()),
        allow_vision: false,
        caller: None,
    };
    let outcome = preview_with_extract(
        "verify_calculation",
        json!({
            "csv_path": "documents:/logs/p12.csv",
            "measurement_field": "rms",
            "source_hash": "e92dae3e036a6a291bfcd2f4293073675ba3548d8806005288ed3959e18198d6",
            "unit": "mm/s",
            "expected_count": 2,
            "expected_sum_squares": 34.0,
            "expected_mean_square": 17.0,
            "expected_rms": (17.0f64).sqrt(),
            "expected_rounded_rms": 4.12311,
            "warning_threshold": 4.5,
            "critical_threshold": 7.1,
            "warning_rows": [2],
            "critical_rows": []
        }),
        &mut tool_ctx,
        None,
        Some(&doc_ctx),
        None,
    )
    .await
    .unwrap();
    match outcome {
        PreviewOutcome::Result { value, taint_added } => {
            assert_eq!(value["ok"], json!(true), "value={value}");
            assert!(!taint_added.is_empty());
        }
        other => panic!("expected result, got {other:?}"),
    }
}

#[tokio::test]
async fn fill_args_rejects_per_file_and_string_amount_extract_fields_and_retries_cleanly() {
    let env = ExtractEnv::new("extract_fields_retry");
    fs::write(env.downloads.join("inv1.pdf"), b"%PDF-1.4").unwrap();
    fs::write(env.downloads.join("inv2.pdf"), b"%PDF-1.4").unwrap();
    let mut sctx = SchemaCtx::new();
    sctx.available_roots = env.roots.available_names();
    sctx.roots = Some(Arc::clone(&env.roots));
    for name in ["inv1.pdf", "inv2.pdf"] {
        let vp = VPath::parse_syntax(&format!("downloads:/{name}")).unwrap();
        sctx.register_file(sovereign_agent::ring::FileMeta {
            path: vp,
            name: name.to_owned(),
            ext: "pdf".to_owned(),
            size: 8,
            modified: String::new(),
            modified_ns: None,
            is_dir: false,
        });
    }
    let step = RecipeStepDef {
        id: "ext".to_owned(),
        tool: "extract_fields".to_owned(),
        title: "Extract invoice totals".to_owned(),
        agent: None,
        args: BTreeMap::new(),
        fill: vec!["files".to_owned(), "fields".to_owned()],
        hint: None,
        context: Vec::new(),
        on_error: "stop".to_owned(),
        effect: None,
        only_when_slot: None,
        only_when_nonempty: None,
    };
    let llm = ScriptedLlm::new(vec![
        json!({
            "files": ["f1", "f2"],
            "fields": [
                { "name": "invoice1_total", "type": "string" },
                { "name": "invoice2_total", "type": "string" }
            ]
        })
        .to_string(),
        json!({
            "files": ["f1", "f2"],
            "fields": [
                { "name": "invoice_total", "type": "money" }
            ]
        })
        .to_string(),
    ]);
    let mut calls = 0usize;
    let mut used = String::new();
    let filled = fill_args(
        &llm,
        &step,
        &sctx,
        "Extract invoice totals",
        "files",
        &mut calls,
        &mut used,
    )
    .await
    .unwrap();
    assert_eq!(calls, 2);
    assert_eq!(filled["fields"][0]["name"], json!("invoice_total"));
    assert_eq!(filled["fields"][0]["type"], json!("money"));
}
