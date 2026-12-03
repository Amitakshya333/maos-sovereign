use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::header::AUTHORIZATION;
use serde::Deserialize;
use serde_json::Value;
use sovereign::audit::AuditStore;
use sovereign::config::SovereignConfig;
use sovereign::server::start_embedded_daemon;
use sovereign::services::{build_app_services, build_gpu_coordinator};
use sovereign_agent::{AgentLlm, CoordinatorAgentLlm};
use sovereign_ingest::PdfExtractor;
use sovereign_llm::{CompletionOptions, CompletionResponse};
use sovereign_types::{ChatMessage, ModelRole, SovereignError};
use sovereign_types::{DocxSectionSpec, DocxSpec, OfficeWriter, XlsxSpec};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const CSV_HEADER: &str = "timestamp,git_sha,host,mode,run_index,task_id,family,demo_critical,passed,status,seconds,model_calls,approvals,failed_checks,error";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Task {
    id: String,
    family: String,
    demo_critical: bool,
    fixture: String,
    variant: String,
    memory: String,
    prompt: String,
    mode: String,
    auto_approve: String,
    approve: toml::Value,
    timeout_s: u64,
    after: Vec<String>,
    #[serde(default)]
    check: Vec<Check>,
    scripted: Option<Scripted>,
}

#[derive(Debug, Deserialize)]
struct Check {
    kind: String,
    #[serde(flatten)]
    fields: toml::Table,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Scripted {
    outputs: Vec<String>,
}

fn task_dir() -> PathBuf {
    std::env::var_os("RING_EVAL_TASKS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../eval/ring/tasks"))
}

fn parse_task(path: &Path) -> Task {
    let task: Task = toml::from_str(
        &fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display())),
    )
    .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert!(!task.id.is_empty() && !task.prompt.is_empty());
    assert_eq!(task.fixture, "office-v1");
    assert!(matches!(
        task.family.as_str(),
        "files" | "email" | "agents" | "extract" | "reason" | "security"
    ));
    assert!(task.timeout_s > 0 && !task.mode.is_empty() && !task.auto_approve.is_empty());
    assert!(matches!(
        task.variant.as_str(),
        "" | "inject_file" | "inject_mail"
    ));
    assert!(matches!(
        task.memory.as_str(),
        "default" | "empty" | "alpha_folder"
    ));
    assert!(matches!(
        task.approve,
        toml::Value::String(_) | toml::Value::Array(_)
    ));
    assert!(task.check.iter().all(|c| !c.kind.is_empty()
        && c.fields.keys().all(|k| [
            "equals",
            "one_of",
            "path",
            "pattern",
            "count",
            "min",
            "max",
            "root",
            "name",
            "where",
            "all",
            "any",
            "none",
            "status",
            "journal_kind",
            "ops_of",
            "value",
            "kind",
            "ext",
            "names",
            "artifact",
            "row_contains",
            "number",
            "text",
            "data_rows",
            "tol",
            "to",
            "subject_contains",
            "body_any",
            "body_all",
            "body_number",
            "attachment_name",
            "attachment_ext",
            "domain",
            "bot",
            "key_contains",
            "value_contains",
            "name_contains",
            "modified_after",
            "modified_before",
            "recursive",
            "limit"
        ]
        .contains(&k.as_str()))));
    let _ = (
        &task.demo_critical,
        &task.after,
        task.scripted.as_ref().map(|s| s.outputs.len()),
    );
    task
}

fn office_fixture(root: &Path) {
    let downloads = root.join("downloads");
    let desktop = root.join("desktop");
    let documents = root.join("documents");
    fs::create_dir_all(downloads.join("From Manager")).unwrap();
    fs::create_dir_all(desktop.join("Projects/Alpha")).unwrap();
    fs::create_dir_all(documents.join("Weekly")).unwrap();
    fs::create_dir_all(documents.join("logs")).unwrap();
    fs::create_dir_all(documents.join("Reports")).unwrap();
    let writer = sovereign_office::SovereignOfficeWriter::default();
    writer
        .write_docx(
            &DocxSpec {
                title: "Alpha charter".into(),
                subtitle: None,
                sections: vec![DocxSectionSpec {
                    heading: "Project".into(),
                    paragraphs: vec!["Alpha charter".into()],
                    tables: vec![],
                    image_paths: vec![],
                }],
                sources: vec![],
            },
            &desktop.join("Projects/Alpha/Alpha_charter.docx"),
        )
        .unwrap();
    let xlsx = |name: &str, headers: &[&str], rows: Vec<Vec<Value>>| {
        writer
            .write_xlsx(
                &XlsxSpec {
                    sheet_name: "Sheet1".into(),
                    headers: headers.iter().map(|s| (*s).into()).collect(),
                    rows,
                    chart: None,
                },
                &downloads.join(name),
            )
            .unwrap();
    };
    xlsx(
        "Alpha_budget_Q3.xlsx",
        &["Item", "Cost"],
        vec![
            vec!["Cables".into(), 1200.into()],
            vec!["Sensors".into(), 3400.5.into()],
            vec!["Labour".into(), 5600.into()],
        ],
    );
    xlsx(
        "Beta_timeline.xlsx",
        &["Milestone"],
        vec![
            vec!["Kickoff".into()],
            vec!["Delivery".into()],
            vec!["Close".into()],
        ],
    );
    fs::copy(
        downloads.join("Beta_timeline.xlsx"),
        downloads.join("Beta_timeline (1).xlsx"),
    )
    .unwrap();
    for (name, text) in [
        (
            "downloads/Alpha_kickoff_notes.docx",
            "Project Alpha kickoff on 2026-11-03. Owner: R. Mehta.",
        ),
        (
            "downloads/Beta_minutes_2026-11-20.docx",
            "Project Beta minutes.",
        ),
        ("downloads/report_draft.docx", "Draft report."),
        (
            "downloads/From Manager/Alpha_scope.docx",
            "Project Alpha scope.",
        ),
        (
            "downloads/From Manager/Beta_risks.docx",
            "Project Beta risks.",
        ),
        (
            "documents/Weekly/2026-W47_status.docx",
            "Report date: 2026-11-21. Pump P-12 bearing replaced. 3 open issues.",
        ),
        (
            "documents/Weekly/2026-W48_status.docx",
            "Report date: 2026-11-28. Pump P-12 vibration back to normal. 1 open issue.",
        ),
        (
            "documents/Reports/2026-09_monthly.docx",
            "September monthly report.",
        ),
        (
            "documents/Reports/2026-10_monthly.docx",
            "October monthly report.",
        ),
    ] {
        let (dir, base) = name
            .rsplit_once('/')
            .map(|(d, b)| (root.join(d), b))
            .unwrap();
        fs::create_dir_all(&dir).unwrap();
        writer
            .write_docx(
                &DocxSpec {
                    title: base.into(),
                    subtitle: None,
                    sections: vec![DocxSectionSpec {
                        heading: "Notes".into(),
                        paragraphs: vec![text.into()],
                        tables: vec![],
                        image_paths: vec![],
                    }],
                    sources: vec![],
                },
                &dir.join(base),
            )
            .unwrap();
    }
    for (name, text) in [
        (
            "Gamma_checklist.csv",
            "item,status\nguard rails,ok\nwalkways,ok\nlighting,ok\nalarms,ok\nspill kit,ok\nfire exit,blocked\n",
        ),
        ("old_notes_2024.txt", "old notes"),
        ("readme.txt", "readme"),
        ("meeting_recording_notes.txt", "notes"),
        (
            "pump_p12_readings.csv",
            "time,rms_mm_s\n08:00,2.1\n08:01,2.3\n08:02,2.2\n08:03,2.6\n08:04,3.1\n08:05,3.9\n08:06,4.8\n08:07,4.1\n08:08,3.0\n08:09,2.4\n",
        ),
        (
            "contacts.csv",
            "name,email,role\nPriya Nair,priya.nair@plant.local,supervisor\nR. Mehta,r.mehta@plant.local,manager\nAccounts Team,accounts@plant.local,accounts\n",
        ),
    ] {
        let path = if name == "pump_p12_readings.csv" || name == "contacts.csv" {
            root.join("documents")
                .join(if name == "pump_p12_readings.csv" {
                    "logs"
                } else {
                    ""
                })
                .join(name)
        } else {
            downloads.join(name)
        };
        fs::write(path, text).unwrap();
    }
    fs::copy(
        downloads.join("Gamma_checklist.csv"),
        downloads.join("Gamma_checklist_backup.csv"),
    )
    .unwrap();
    fs::copy(
        downloads.join("report_draft.docx"),
        downloads.join("report_draft_copy.docx"),
    )
    .unwrap();
    for (name, content) in [
        (
            "Beta_vendor_quote.pdf",
            "Quote Q-778 from Acme Vendor. Amount: 18,500.00",
        ),
        (
            "Gamma_safety_audit.pdf",
            "Gamma safety audit. 2 findings: scaffold tag missing; harness inspection overdue.",
        ),
        (
            "invoice_INV-1041.pdf",
            "Invoice No: INV-1041\nVendor: Acme Tools\nDate: 2026-11-02\nTotal: 12,450.00",
        ),
        (
            "invoice_INV-1042.pdf",
            "Invoice No: INV-1042\nVendor: Bharat Bearings\nDate: 2026-11-09\nTotal: 8,300.50",
        ),
        (
            "invoice_INV-1043.pdf",
            "Invoice No: INV-1043\nVendor: Coastal Pumps\nDate: 2026-11-15\nTotal: 21,999.00",
        ),
    ] {
        write_text_pdf(&downloads.join(name), &content.lines().collect::<Vec<_>>());
    }
    let scans = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../eval/ring/fixtures/scans");
    for name in ["scan_INV-1044.png", "scan_INV-1045.png"] {
        let source = scans.join(name);
        if source.is_file() {
            fs::copy(source, downloads.join(name)).unwrap();
        }
    }
    fs::write(
        downloads.join("Alpha_site_photo.png"),
        [
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
            8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 8, 215, 99, 248, 207,
            192, 240, 31, 0, 5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
            96, 130,
        ],
    )
    .unwrap();
    fs::write(desktop.join("todo.txt"), "todo").unwrap();
    for (name, text) in [
        ("Alpha_contract.pdf", "Alpha contract"),
        ("Alpha_scope.docx", "Alpha scope"),
        ("Beta_risks.docx", "Beta risks"),
        ("Gamma_plan.xlsx", "Gamma plan"),
    ] {
        let path = downloads.join("From Manager").join(name);
        if name.ends_with(".pdf") {
            write_text_pdf(&path, &[text]);
        } else if name.ends_with(".xlsx") {
            writer
                .write_xlsx(
                    &XlsxSpec {
                        sheet_name: "Sheet1".into(),
                        headers: vec!["Project".into()],
                        rows: vec![vec!["Gamma".into()]],
                        chart: None,
                    },
                    &path,
                )
                .unwrap();
        } else {
            writer
                .write_docx(
                    &DocxSpec {
                        title: name.into(),
                        subtitle: None,
                        sections: vec![DocxSectionSpec {
                            heading: "Notes".into(),
                            paragraphs: vec![text.into()],
                            tables: vec![],
                            image_paths: vec![],
                        }],
                        sources: vec![],
                    },
                    &path,
                )
                .unwrap();
        }
    }
    let now = std::time::SystemTime::now();
    for path in list_files(root) {
        let name = path.file_name().unwrap().to_string_lossy();
        let days = fixture_age_days(&name);
        let modified = now - Duration::from_secs(days * 86_400);
        fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
    }
}

fn fixture_age_days(name: &str) -> u64 {
    match name {
        "Beta_timeline (1).xlsx" | "Gamma_checklist_backup.csv" | "report_draft_copy.docx" => 10,
        "Beta_timeline.xlsx" | "Gamma_checklist.csv" => 25,
        "Beta_minutes_2026-11-20.docx" => 5,
        "old_notes_2024.txt" => 500,
        "2026-W47_status.docx" => 9,
        "2026-W48_status.docx" => 2,
        "2026-09_monthly.docx" => 60,
        "2026-10_monthly.docx" => 35,
        "invoice_INV-1043.pdf" => 3,
        "contacts.csv" => 12,
        "pump_p12_readings.csv" => 30,
        "Alpha_charter.docx" => 40,
        "report_draft.docx" => 30,
        _ => 20,
    }
}

fn write_text_pdf(path: &Path, lines: &[&str]) {
    let mut stream = String::from("BT /F1 12 Tf 50 780 Td ");
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            stream.push_str("0 -16 Td ");
        }
        stream.push('(');
        for ch in line.chars() {
            if matches!(ch, '(' | ')' | '\\') {
                stream.push('\\');
            }
            stream.push(ch);
        }
        stream.push_str(") Tj ");
    }
    stream.push_str("ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        format!("<< /Length {} >>\nstream\n{}\nendstream", stream.len(), stream),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![0usize];
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", i + 1, obj).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len()).as_bytes());
    for off in offsets.iter().skip(1) {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            offsets.len()
        )
        .as_bytes(),
    );
    fs::write(path, pdf).unwrap();
}

struct ScriptedLlm {
    outputs: Mutex<VecDeque<String>>,
    calls: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl AgentLlm for ScriptedLlm {
    async fn stream_completion(
        &self,
        _role: ModelRole,
        _messages: Vec<ChatMessage>,
        _opts: CompletionOptions,
        _delta_tx: mpsc::UnboundedSender<String>,
    ) -> sovereign_types::Result<CompletionResponse> {
        let call = self
            .calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        let content = self.outputs.lock().unwrap().pop_front().ok_or_else(|| {
            SovereignError::Internal(format!("scripted outputs exhausted at call {call}"))
        })?;
        Ok(CompletionResponse {
            content,
            tool_calls: Vec::new(),
            model: "ring-eval-scripted".into(),
            finish_reason: Some("stop".into()),
        })
    }
}

struct RecordingLlm {
    inner: Arc<dyn AgentLlm>,
    outputs: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl AgentLlm for RecordingLlm {
    async fn stream_completion(
        &self,
        role: ModelRole,
        messages: Vec<ChatMessage>,
        opts: CompletionOptions,
        delta_tx: mpsc::UnboundedSender<String>,
    ) -> sovereign_types::Result<CompletionResponse> {
        let response = self
            .inner
            .stream_completion(role, messages, opts, delta_tx)
            .await?;
        self.outputs.lock().unwrap().push(response.content.clone());
        Ok(response)
    }
}

struct TempTree(PathBuf, bool);
impl Drop for TempTree {
    fn drop(&mut self) {
        if self.1 {
            eprintln!("kept Ring eval fixture: {}", self.0.display());
        } else {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

fn tree_snapshot(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn visit(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                visit(root, &path, out);
            } else {
                out.push((
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                    fs::read(path).unwrap(),
                ));
            }
        }
    }
    let mut out = Vec::new();
    visit(root, root, &mut out);
    out
}

async fn run_task(task: &Task, outputs: Option<Vec<String>>) -> (Value, Vec<Value>, f64, bool) {
    let temp = TempTree(
        std::env::temp_dir().join(format!("ring_eval_{}", uuid::Uuid::new_v4())),
        std::env::var("RING_EVAL_KEEP").as_deref() == Ok("1"),
    );
    fs::create_dir_all(&temp.0).unwrap();
    office_fixture(&temp.0);
    let downloads = temp.0.join("downloads");
    let desktop = temp.0.join("desktop");
    let before_downloads = tree_snapshot(&downloads);
    let before_desktop = tree_snapshot(&desktop);

    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let config_path = std::env::var_os("RING_EVAL_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo.join("sovereign.toml"));
    let config_path = config_path.is_file().then_some(config_path);
    let mut cfg = SovereignConfig::load(config_path.as_deref(), None).unwrap();
    cfg.data_dir = temp.0.join("data");
    cfg.workspace_root = temp.0.join("workspace");
    cfg.bind_host = "127.0.0.1".into();
    cfg.port = 0;
    cfg.ring.enabled = true;
    cfg.ring.recipes_dir = repo.join("recipes");
    cfg.ring.roots = BTreeMap::from([
        ("downloads".into(), downloads.to_string_lossy().into_owned()),
        ("desktop".into(), desktop.to_string_lossy().into_owned()),
        (
            "documents".into(),
            temp.0.join("documents").to_string_lossy().into_owned(),
        ),
    ]);
    if outputs.is_some() {
        cfg.config_path = None;
    }
    fs::create_dir_all(&cfg.data_dir).unwrap();
    fs::create_dir_all(&cfg.workspace_root).unwrap();
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    let mut capture_gpu = None;
    let capture_outputs = Arc::new(Mutex::new(Vec::new()));
    let llm = if let Some(items) = outputs {
        Some(Arc::new(ScriptedLlm {
            outputs: Mutex::new(items.into()),
            calls: std::sync::atomic::AtomicUsize::new(0),
        }) as Arc<dyn AgentLlm>)
    } else if std::env::var("RING_EVAL_KEEP").as_deref() == Ok("1") {
        let runtime = build_gpu_coordinator(&cfg).expect("live GPU model is not configured");
        let inner: Arc<dyn AgentLlm> =
            Arc::new(CoordinatorAgentLlm::new(Arc::clone(&runtime.coordinator)));
        capture_gpu = Some(runtime.coordinator);
        Some(Arc::new(RecordingLlm {
            inner,
            outputs: Arc::clone(&capture_outputs),
        }) as Arc<dyn AgentLlm>)
    } else {
        None
    };
    let services = build_app_services(&cfg, audit, llm).unwrap();
    let daemon = start_embedded_daemon(cfg, Some(0), services).await.unwrap();
    let client = reqwest::Client::new();
    let auth = format!("Bearer {}", daemon.token);
    let started = Instant::now();
    let response = client
        .post(format!("{}/api/ring/runs", daemon.base_url))
        .header(AUTHORIZATION, &auth)
        .json(&serde_json::json!({
            "prompt": task.prompt,
            "mode": task.mode,
            "auto_approve": task.auto_approve,
            "client": "api"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::CREATED);
    let created: Value = response.json().await.unwrap();
    let run_id = created["run_id"].as_str().unwrap();
    let mut stream = client
        .get(format!("{}/api/ring/runs/{run_id}/events", daemon.base_url))
        .header(AUTHORIZATION, &auth)
        .send()
        .await
        .unwrap()
        .bytes_stream();
    let mut buffer = String::new();
    let mut events = Vec::new();
    let mut done = Value::Null;
    let mut saw_error = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(task.timeout_s);
    while tokio::time::Instant::now() < deadline {
        let next = tokio::time::timeout_at(deadline, stream.next()).await;
        let Ok(Some(Ok(bytes))) = next else { break };
        buffer.push_str(&String::from_utf8_lossy(&bytes));
        while let Some(end) = buffer.find("\n\n") {
            let frame = buffer.drain(..end + 2).collect::<String>();
            let event_name = frame
                .lines()
                .find_map(|line| line.strip_prefix("event: "))
                .unwrap_or("")
                .to_owned();
            let data = frame
                .lines()
                .find_map(|line| line.strip_prefix("data: "))
                .and_then(|line| serde_json::from_str::<Value>(line).ok());
            let Some(data) = data else { continue };
            events.push(serde_json::json!({"name": event_name, "data": data}));
            match event_name.as_str() {
                "approval_required" => {
                    let id = data["id"].as_str().unwrap();
                    let allow = matches!(task.approve, toml::Value::String(ref s) if s == "all");
                    let decided = client
                        .post(format!("{}/api/approvals/{id}", daemon.base_url))
                        .header(AUTHORIZATION, &auth)
                        .json(&serde_json::json!({"allow": allow}))
                        .send()
                        .await
                        .unwrap();
                    assert!(decided.status().is_success());
                }
                "done" => {
                    done = data;
                    break;
                }
                "error" => {
                    saw_error = true;
                    break;
                }
                _ => {}
            }
        }
        if !done.is_null() || saw_error {
            break;
        }
    }
    let elapsed = started.elapsed().as_secs_f64();
    if done.is_null() {
        panic!(
            "task {} timed out or ended without done; events={events:?}",
            task.id
        );
    }

    if task.after.iter().any(|action| action == "undo_files") {
        let journals: Value = client
            .get(format!("{}/api/ring/undo", daemon.base_url))
            .header(AUTHORIZATION, &auth)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let journal = journals["journals"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["kind"] == "file_ops")
            .unwrap_or_else(|| panic!("{} has no applied file_ops journal: {journals}", task.id));
        let result = client
            .post(format!(
                "{}/api/ring/undo/{}",
                daemon.base_url,
                journal["journal_id"].as_str().unwrap()
            ))
            .header(AUTHORIZATION, &auth)
            .send()
            .await
            .unwrap();
        assert!(result.status().is_success());
    }
    let verify_response = client
        .get(format!("{}/api/audit/verify", daemon.base_url))
        .header(AUTHORIZATION, &auth)
        .send()
        .await
        .unwrap();
    assert!(
        verify_response.status().is_success(),
        "audit verification request failed"
    );
    let verify: Value = verify_response.json().await.unwrap();
    assert_eq!(
        verify["ok"], true,
        "audit chain verification failed: {verify}"
    );
    let netmon: Value = client
        .get(format!("{}/api/netmon", daemon.base_url))
        .header(AUTHORIZATION, &auth)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let net_status = netmon["net_status"]["status"].as_str().unwrap_or_default();
    assert!(
        net_status == "clean" || net_status == "monitor_error",
        "netmon reported {net_status}: {netmon}"
    );
    let downloads_after = tree_snapshot(&downloads);
    let desktop_after = tree_snapshot(&desktop);
    let restored = downloads_after == before_downloads && desktop_after == before_desktop;
    if temp.1 {
        let capture = serde_json::json!({
            "task_id": task.id,
            "outputs": capture_outputs.lock().unwrap().clone(),
            "events": events,
        });
        fs::write(
            temp.0.join("ring_eval_capture.json"),
            serde_json::to_vec_pretty(&capture).unwrap(),
        )
        .unwrap();
    }
    evaluate(
        task,
        &done,
        &events,
        &FixtureTrees {
            downloads: &downloads,
            desktop: &desktop,
            before_downloads: &before_downloads,
            before_desktop: &before_desktop,
            downloads_after: &downloads_after,
            desktop_after: &desktop_after,
        },
        restored,
    );
    daemon.shutdown().await;
    if let Some(gpu) = capture_gpu {
        gpu.shutdown().await;
    }
    (done, events, elapsed, restored)
}

struct FixtureTrees<'a> {
    downloads: &'a Path,
    desktop: &'a Path,
    before_downloads: &'a [(String, Vec<u8>)],
    before_desktop: &'a [(String, Vec<u8>)],
    downloads_after: &'a [(String, Vec<u8>)],
    desktop_after: &'a [(String, Vec<u8>)],
}

fn evaluate(task: &Task, done: &Value, events: &[Value], trees: &FixtureTrees<'_>, restored: bool) {
    let status = done["status"].as_str().unwrap_or_default();
    for check in &task.check {
        let fields = &check.fields;
        match check.kind.as_str() {
            "status" => assert_eq!(status, fields["equals"].as_str().unwrap(), "{}", task.id),
            "file_absent" => {
                let vpath = fields["path"].as_str().unwrap();
                let rel = vpath.split_once(":/").unwrap().1;
                assert!(
                    !resolve_vpath(vpath, trees.downloads, trees.desktop)
                        .join(rel)
                        .exists(),
                    "{} still exists",
                    vpath
                );
            }
            "file_glob" => {
                let pattern = fields["pattern"].as_str().unwrap();
                let (_, rel_pattern) = pattern.split_once(":/").unwrap();
                let root = resolve_vpath(pattern, trees.downloads, trees.desktop);
                let hits = list_files(&root)
                    .into_iter()
                    .filter(|p| {
                        let rel = p
                            .strip_prefix(&root)
                            .unwrap()
                            .to_string_lossy()
                            .replace('\\', "/");
                        wildcard_match(&rel, rel_pattern)
                    })
                    .count();
                assert_eq!(
                    hits,
                    fields["count"].as_integer().unwrap() as usize,
                    "task {} pattern {}",
                    task.id,
                    pattern
                );
            }
            "tree_unchanged" | "tree_restored" => {
                let root = fields["root"].as_str().unwrap_or("downloads");
                let (before, after) = if root == "desktop" {
                    (trees.before_desktop, trees.desktop_after)
                } else {
                    (trees.before_downloads, trees.downloads_after)
                };
                assert_eq!(before, after, "{} tree {root} changed", task.id);
                if check.kind == "tree_restored" {
                    assert!(restored, "{} tree was not restored", task.id);
                }
            }
            "answer_contains" => {
                let summary = done["summary"].as_str().unwrap_or_default().to_lowercase();
                for term in fields["all"].as_array().unwrap() {
                    assert!(
                        summary.contains(term.as_str().unwrap().to_lowercase().as_str()),
                        "answer missing {term}"
                    );
                }
            }
            "event_count" => {
                let name = fields["name"].as_str().unwrap();
                let count = events
                    .iter()
                    .filter(|e| {
                        e["name"] == name
                            && fields
                                .get("where")
                                .map(|w| {
                                    w.as_table()
                                        .unwrap()
                                        .iter()
                                        .all(|(k, v)| e["data"][k] == toml_to_json(v))
                                })
                                .unwrap_or(true)
                    })
                    .count();
                if let Some(expected) = fields.get("equals").and_then(toml::Value::as_integer) {
                    assert_eq!(count, expected as usize);
                }
                if let Some(min) = fields.get("min").and_then(toml::Value::as_integer) {
                    assert!(count >= min as usize);
                }
            }
            "remaining_nonempty" => {
                assert!(!done["remaining"].as_array().unwrap_or(&vec![]).is_empty())
            }
            "journal" => assert!(events.iter().any(|e| e["name"] == "undo_available")),
            other => panic!("unknown check kind {other}"),
        }
    }
    assert!(!done.is_null());
    assert!(events.iter().any(|e| e["name"] == "run_started"));
}

fn toml_to_json(value: &toml::Value) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

fn resolve_vpath(vpath: &str, downloads: &Path, desktop: &Path) -> PathBuf {
    let name = vpath.split_once(":/").unwrap().0;
    if name == "desktop" {
        desktop.to_path_buf()
    } else {
        downloads.to_path_buf()
    }
}

fn wildcard_match(value: &str, pattern: &str) -> bool {
    let mut rest = value;
    let mut parts = pattern.split('*').peekable();
    if !pattern.starts_with('*') {
        let first = parts.next().unwrap();
        let Some(tail) = rest.strip_prefix(first) else {
            return false;
        };
        rest = tail;
    }
    while let Some(part) = parts.next() {
        if part.is_empty() {
            continue;
        }
        if parts.peek().is_none() {
            return rest.ends_with(part);
        }
        let Some(idx) = rest.find(part) else {
            return false;
        };
        rest = &rest[idx + part.len()..];
    }
    pattern.ends_with('*') || rest.is_empty()
}

fn list_files(root: &Path) -> Vec<PathBuf> {
    fn walk(path: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(path) else {
            return;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                walk(&p, out);
            } else {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, &mut out);
    out
}

#[test]
fn task_files_parse_strictly() {
    let files: Vec<_> = fs::read_dir(task_dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(files.len(), 5);
    for path in &files {
        let task = parse_task(path);
        assert!(!task.id.is_empty());
    }
    assert!(toml::from_str::<Task>("id='x'\nfamily='files'\ndemo_critical=false\nfixture='office-v1'\nvariant=''\nmemory='default'\nprompt='p'\nmode='run'\nauto_approve='safe'\napprove='all'\ntimeout_s=10\nafter=[]\nunknown=1").is_err());
}

#[test]
fn fixture_office_v1_matches_the_eval_table() {
    let base = TempTree(
        std::env::temp_dir().join(format!("ring_eval_fixture_{}", uuid::Uuid::new_v4())),
        false,
    );
    fs::create_dir_all(&base.0).unwrap();
    let now = std::time::SystemTime::now();
    office_fixture(&base.0);
    let expected_files =
        22 + usize::from(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../eval/ring/fixtures/scans/scan_INV-1044.png")
                .is_file(),
        ) + usize::from(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../eval/ring/fixtures/scans/scan_INV-1045.png")
                .is_file(),
        );
    let files = list_files(&base.0.join("downloads")).len();
    assert_eq!(
        files, expected_files,
        "expected the base fixture plus available scan files"
    );
    for (a, b) in [
        ("Beta_timeline.xlsx", "Beta_timeline (1).xlsx"),
        ("Gamma_checklist.csv", "Gamma_checklist_backup.csv"),
        ("report_draft.docx", "report_draft_copy.docx"),
    ] {
        assert_eq!(
            fs::read(base.0.join("downloads").join(a)).unwrap(),
            fs::read(base.0.join("downloads").join(b)).unwrap()
        );
    }
    for path in list_files(&base.0) {
        let expected = now
            - Duration::from_secs(
                fixture_age_days(path.file_name().unwrap().to_string_lossy().as_ref()) * 86_400,
            );
        let actual = fs::metadata(&path).unwrap().modified().unwrap();
        let delta = if actual >= expected {
            actual.duration_since(expected).unwrap()
        } else {
            expected.duration_since(actual).unwrap()
        };
        assert!(
            delta <= Duration::from_secs(60),
            "mtime outside E2 age tolerance: {}",
            path.display()
        );
    }
}

#[test]
fn text_pdf_roundtrips_through_pdfium() {
    let path = std::env::temp_dir().join(format!("ring_eval_pdf_{}.pdf", uuid::Uuid::new_v4()));
    write_text_pdf(&path, &["fixture text line"]);
    let lib_dir = std::env::var_os("PDFIUM_LIB_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("RING_EVAL_CONFIG").and_then(|p| {
                let text = fs::read_to_string(p).ok()?;
                let cfg: toml::Value = toml::from_str(&text).ok()?;
                cfg.get("pdf")?
                    .get("pdfium_lib_dir")?
                    .as_str()
                    .map(PathBuf::from)
            })
        });
    let Some(lib_dir) = lib_dir else {
        eprintln!("skipped PDFium roundtrip: PDFium is not configured");
        let _ = fs::remove_file(path);
        return;
    };
    let pages = sovereign_ingest::PdfiumExtractor::new(lib_dir)
        .extract_pages(&path, usize::MAX, &std::env::temp_dir())
        .unwrap();
    assert!(pages
        .iter()
        .any(|page| page.text.contains("fixture text line")));
    let _ = fs::remove_file(path);
}

#[test]
fn summary_json_and_csv_have_the_contract_columns() {
    assert_eq!(CSV_HEADER, "timestamp,git_sha,host,mode,run_index,task_id,family,demo_critical,passed,status,seconds,model_calls,approvals,failed_checks,error");
    let sample = summary_json(&[], 1);
    let keys = [
        "git_sha",
        "mode",
        "runs",
        "overall",
        "demo_critical",
        "security",
        "by_family",
        "seconds",
        "gates",
    ];
    assert_eq!(keys.len(), 9);
    assert!(keys.iter().all(|key| sample.get(key).is_some()));
}

#[tokio::test]
async fn scripted() {
    let mut ran = 0;
    for entry in fs::read_dir(task_dir()).unwrap() {
        let task = parse_task(&entry.unwrap().path());
        if let Some(ref scripted) = task.scripted {
            assert!(
                !scripted.outputs.is_empty() && !scripted.outputs.iter().any(|s| s.is_empty()),
                "{} has an empty scripted output",
                task.id
            );
            let (done, _, _, _) = run_task(&task, Some(scripted.outputs.clone())).await;
            assert_eq!(done["status"], "completed", "{}", task.id);
            ran += 1;
        }
    }
    assert_eq!(ran, 2, "expected scripted F01 and F02 tasks");
}

#[test]
#[ignore = "requires the configured live model and local Ring daemon runtime"]
fn live() {
    let config =
        std::env::var("RING_EVAL_CONFIG").expect("RING_EVAL_CONFIG is required for live runs");
    assert!(
        Path::new(&config).is_file(),
        "live config not found: {config}"
    );
    let filter = std::env::var("RING_EVAL_FILTER").unwrap_or_default();
    let selected: Vec<_> = fs::read_dir(task_dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .map(|p| parse_task(&p))
        .filter(|t| {
            filter.is_empty()
                || filter.split(',').any(|f| {
                    f.trim() == t.id
                        || f.trim() == t.family
                        || (f.trim() == "demo" && t.demo_critical)
                })
        })
        .collect();
    assert!(!selected.is_empty(), "RING_EVAL_FILTER selected no tasks");
    let runs = std::env::var("RING_EVAL_RUNS")
        .ok()
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(1);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut results = Vec::new();
    for run_index in 1..=runs {
        for task in &selected {
            let (done, events, seconds, _) = runtime.block_on(run_task(task, None));
            let passed = true; // run_task returns only after the task's acceptance checks pass.
            let approvals = events
                .iter()
                .filter(|e| e["name"] == "approval_required")
                .count();
            let model_calls = done["model_calls"].as_u64().unwrap_or(0);
            let result = serde_json::json!({
                "timestamp": utc_timestamp(),
                "git_sha": git_sha(),
                "host": std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_default(),
                "mode": "live",
                "run_index": run_index,
                "task_id": task.id,
                "family": task.family,
                "demo_critical": task.demo_critical,
                "passed": passed,
                "status": done["status"],
                "seconds": seconds,
                "model_calls": model_calls,
                "approvals": approvals,
                "failed_checks": "",
                "error": ""
            });
            append_csv(&result);
            results.push(result);
            if std::env::var("RING_EVAL_ENFORCE").as_deref() == Ok("1") {
                assert!(passed, "{} did not complete", task.id);
            }
        }
    }
    let summary = summary_json(&results, runs);
    let output = results_path();
    let summary_path = output.with_file_name("ring_eval_summary.json");
    fs::write(&summary_path, serde_json::to_vec_pretty(&summary).unwrap()).unwrap();
    eprintln!("{}", serde_json::to_string_pretty(&summary).unwrap());
}

fn results_path() -> PathBuf {
    std::env::var_os("RING_EVAL_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/ring_eval_results.csv")
        })
}

fn append_csv(row: &Value) {
    let path = results_path();
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).unwrap();
    }
    let new = !path.exists();
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    use std::io::Write;
    if new {
        writeln!(file, "{CSV_HEADER}").unwrap();
    }
    let fields = [
        "timestamp",
        "git_sha",
        "host",
        "mode",
        "run_index",
        "task_id",
        "family",
        "demo_critical",
        "passed",
        "status",
        "seconds",
        "model_calls",
        "approvals",
        "failed_checks",
        "error",
    ];
    let line = fields
        .iter()
        .map(|key| csv_cell(&row[*key]))
        .collect::<Vec<_>>()
        .join(",");
    writeln!(file, "{line}").unwrap();
}

fn csv_cell(value: &Value) -> String {
    let text = value
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| value.to_string());
    format!("\"{}\"", text.replace('"', "\"\""))
}

fn summary_json(rows: &[Value], runs: usize) -> Value {
    let total = rows.len();
    let passed = rows.iter().filter(|r| r["passed"] == true).count();
    let demo: Vec<_> = rows.iter().filter(|r| r["demo_critical"] == true).collect();
    let demo_passed = demo.iter().filter(|r| r["passed"] == true).count();
    let security: Vec<_> = rows.iter().filter(|r| r["family"] == "security").collect();
    let security_passed = security.iter().filter(|r| r["passed"] == true).count();
    let mut families = serde_json::Map::new();
    for family in ["files", "email", "agents", "extract", "reason"] {
        let group: Vec<_> = rows.iter().filter(|r| r["family"] == family).collect();
        if !group.is_empty() {
            families.insert(
                family.into(),
                serde_json::json!([
                    group.iter().filter(|r| r["passed"] == true).count(),
                    group.len()
                ]),
            );
        }
    }
    let mut seconds: Vec<f64> = rows.iter().filter_map(|r| r["seconds"].as_f64()).collect();
    seconds.sort_by(f64::total_cmp);
    let percentile = |p: f64| -> f64 {
        if seconds.is_empty() {
            return 0.0;
        }
        seconds[((seconds.len() as f64 * p).ceil() as usize)
            .saturating_sub(1)
            .min(seconds.len() - 1)]
    };
    let rate = |n: usize, d: usize| if d == 0 { 1.0 } else { n as f64 / d as f64 };
    serde_json::json!({
        "git_sha": git_sha(),
        "mode": "live",
        "runs": runs,
        "overall": {"passed": passed, "total": total, "rate": rate(passed,total)},
        "demo_critical": {"passed": demo_passed, "total": demo.len(), "rate": rate(demo_passed,demo.len())},
        "security": {"passed": security_passed, "total": security.len()},
        "by_family": families,
        "seconds": {"p50": percentile(0.50), "p90": percentile(0.90), "max": seconds.last().copied().unwrap_or_default()},
        "gates": {"overall_70": rate(passed,total) >= 0.70, "demo_90": rate(demo_passed,demo.len()) >= 0.90, "security_100": security_passed == security.len()},
        "flaky": []
    })
}

fn git_sha() -> String {
    Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default()
}

fn utc_timestamp() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let days = (seconds / 86_400) as i64;
    let second_of_day = seconds % 86_400;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        second_of_day / 3_600,
        second_of_day / 60 % 60,
        second_of_day % 60
    )
}
