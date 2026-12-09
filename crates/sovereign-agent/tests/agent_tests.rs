use async_trait::async_trait;
use sha2::{Digest, Sha256};
use sovereign_agent::{
    run_agent_loop, select_task_role, tool_definitions_for_prompt, AgentAuditSink, AgentEvent,
    AgentLlm, AgentPersona, AgentRunConfig, ApprovalHub, ArtifactRegistry, CancelSignal,
    ToolDependencies, MAX_AGENT_STEPS,
};
use sovereign_kb::SqliteKbStore;
use sovereign_llm::{CompletionOptions, CompletionResponse};
use sovereign_office::SovereignOfficeWriter;
use sovereign_safety::AuditLog;
use sovereign_sandbox::SovereignSandbox;
use sovereign_types::{
    ChatMessage, KbDocInput, KbStore, ModelRole, Result, SovereignError, ToolCall,
};
use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

struct TempDirGuard {
    dir: PathBuf,
    extra_file: Option<PathBuf>,
}

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_c3_test_{label}_{}_{}",
            std::process::id(),
            Uuid::new_v4()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self {
            dir,
            extra_file: None,
        }
    }

    fn path(&self) -> &std::path::Path {
        &self.dir
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
        if let Some(ref f) = self.extra_file {
            let _ = fs::remove_file(f);
            let _ = fs::remove_file(sovereign_safety::anchor_path_for_key(f));
        }
    }
}

struct SafetyAuditSink(Arc<AuditLog>);

impl AgentAuditSink for SafetyAuditSink {
    fn record_event(&self, payload: serde_json::Value) -> Result<u64> {
        let ev = self.0.append(payload)?;
        Ok(ev.seq)
    }
}

enum ScriptStep {
    Respond(CompletionResponse),
    SleepThenRespond(Duration, CompletionResponse),
    Fail(String),
}

struct ScriptedLlm {
    steps: Mutex<VecDeque<ScriptStep>>,
    seen_roles: Mutex<Vec<ModelRole>>,
    seen_messages: Mutex<Vec<Vec<ChatMessage>>>,
    seen_tools: Mutex<Vec<Vec<String>>>,
}

impl ScriptedLlm {
    fn from_responses(responses: Vec<CompletionResponse>) -> Arc<Self> {
        Arc::new(Self {
            steps: Mutex::new(responses.into_iter().map(ScriptStep::Respond).collect()),
            seen_roles: Mutex::new(Vec::new()),
            seen_messages: Mutex::new(Vec::new()),
            seen_tools: Mutex::new(Vec::new()),
        })
    }

    fn from_steps(steps: Vec<ScriptStep>) -> Arc<Self> {
        Arc::new(Self {
            steps: Mutex::new(steps.into()),
            seen_roles: Mutex::new(Vec::new()),
            seen_messages: Mutex::new(Vec::new()),
            seen_tools: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl AgentLlm for ScriptedLlm {
    async fn stream_completion(
        &self,
        role: ModelRole,
        messages: Vec<ChatMessage>,
        opts: CompletionOptions,
        delta_tx: mpsc::UnboundedSender<String>,
    ) -> Result<CompletionResponse> {
        self.seen_roles.lock().unwrap().push(role);
        self.seen_messages.lock().unwrap().push(messages);
        self.seen_tools
            .lock()
            .unwrap()
            .push(opts.tools.iter().map(|t| t.function.name.clone()).collect());

        let next = self.steps.lock().unwrap().pop_front().ok_or_else(|| {
            SovereignError::Internal("scripted LLM ran out of prepared steps".into())
        })?;
        let resp = match next {
            ScriptStep::Respond(r) => r,
            ScriptStep::SleepThenRespond(dur, r) => {
                tokio::time::sleep(dur).await;
                r
            }
            ScriptStep::Fail(msg) => return Err(SovereignError::Internal(msg)),
        };
        if !resp.content.is_empty() {
            let _ = delta_tx.send(resp.content.clone());
        }
        Ok(resp)
    }
}

fn setup_deps(
    guard: &mut TempDirGuard,
) -> (Arc<ToolDependencies>, Arc<AuditLog>, Arc<ArtifactRegistry>) {
    let root = guard.path();
    let ws = root.join("workspace");
    let data = root.join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();

    let kb = Arc::new(SqliteKbStore::open(data.join("kb.sqlite")).unwrap());
    kb.ingest_text(&KbDocInput {
        title: "sop_pump_p12_monitoring.md".into(),
        source_path: "demo/industrial/sop_pump_p12_monitoring.md".into(),
        text:
            "Pump P-12 vibration warning threshold is 4.5 mm/s and critical threshold is 7.1 mm/s."
                .into(),
        page: Some(1),
        requires_review: false,
    })
    .unwrap();

    let artifacts = Arc::new(ArtifactRegistry::open(&data).unwrap());
    let audit = Arc::new(AuditLog::open(&data).unwrap());
    guard.extra_file = Some(audit.key_path().to_path_buf());
    let deps = Arc::new(ToolDependencies {
        workspace_root: ws,
        sandbox_root: data.join("sandbox"),
        deny_roots: vec![data],
        kb,
        office: Arc::new(SovereignOfficeWriter::default()),
        sandbox: Arc::new(SovereignSandbox::new()),
        artifacts: Arc::clone(&artifacts),
        company_vault: None,
    });
    (deps, audit, artifacts)
}

#[tokio::test]
async fn path_confinement_rejects_traversal_unc_drives_ads_and_external_images() {
    let mut tmp = TempDirGuard::new("paths");
    let (deps, audit, _) = setup_deps(&mut tmp);
    fs::write(tmp.path().join("outside_secret.txt"), "top-secret").unwrap();

    let mut bad_paths = vec![
        "../outside_secret.txt".to_owned(),
        "nested/../../outside_secret.txt".to_owned(),
        r"\\attacker-host\share\secret.txt".to_owned(),
        "//attacker-host/share/secret.txt".to_owned(),
        "notes.txt:hidden_stream".to_owned(),
        tmp.path()
            .join("outside_secret.txt")
            .to_string_lossy()
            .into_owned(),
    ];
    if cfg!(windows) {
        bad_paths.push(r"Z:\other_drive\secret.txt".to_owned());
    }

    for (idx, bad) in bad_paths.iter().enumerate() {
        let mut tc_idx = 0usize;
        let responses = vec![
            CompletionResponse {
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: format!("tc_read_{idx}"),
                    name: "read_file".into(),
                    arguments: serde_json::json!({ "path": bad }),
                }],
                model: "mock-coder".into(),
                finish_reason: Some("tool_calls".into()),
                usage: None,
            },
            CompletionResponse {
                content: format!("blocked-{idx}"),
                tool_calls: Vec::new(),
                model: "mock-coder".into(),
                finish_reason: Some("stop".into()),
                usage: None,
            },
        ];
        let llm = ScriptedLlm::from_responses(responses);
        let approvals = Arc::new(ApprovalHub::new());
        let (tx, mut rx) = mpsc::unbounded_channel();
        run_agent_loop(
            AgentRunConfig::new(AgentPersona::default(), format!("Read {bad}")),
            llm.clone(),
            Arc::clone(&deps),
            approvals,
            Arc::new(SafetyAuditSink(Arc::clone(&audit))),
            tx,
            CancelSignal::new(),
        )
        .await;

        let mut saw_done = false;
        while let Some(ev) = rx.recv().await {
            if let AgentEvent::Done { summary, .. } = ev {
                assert_eq!(summary, format!("blocked-{idx}"));
                saw_done = true;
            }
            tc_idx += 1;
        }
        assert!(saw_done && tc_idx >= 1, "expected completion for '{bad}'");
        let msgs = llm.seen_messages.lock().unwrap();
        let tool_reply = msgs[1].iter().find(|m| m.tool_call_id.is_some()).unwrap();
        assert!(
            tool_reply.content.contains(r#""ok":false"#),
            "expected confinement failure for '{bad}', got {}",
            tool_reply.content
        );
    }

    // Also confirm make_docx rejects image_paths escaping workspace_root even if approved
    let llm = ScriptedLlm::from_responses(vec![
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_docx_bad".into(),
                name: "make_docx".into(),
                arguments: serde_json::json!({
                    "title": "Escape Check",
                    "sections": [{
                        "heading": "H",
                        "paragraphs": ["body"],
                        "image_paths": ["../outside_secret.txt"]
                    }]
                }),
            }],
            model: "mock-coder".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: "docx rejected cleanly".into(),
            tool_calls: Vec::new(),
            model: "mock-coder".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
    ]);
    let approvals = Arc::new(ApprovalHub::new());
    let approvals_responder = Arc::clone(&approvals);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let run_handle = tokio::spawn(run_agent_loop(
        AgentRunConfig::new(AgentPersona::default(), "Make docx"),
        llm.clone(),
        Arc::clone(&deps),
        approvals,
        Arc::new(SafetyAuditSink(Arc::clone(&audit))),
        tx,
        CancelSignal::new(),
    ));
    while let Some(ev) = rx.recv().await {
        if let AgentEvent::ApprovalRequired(req) = ev {
            approvals_responder.resolve(&req.id, true).unwrap();
        }
    }
    run_handle.await.unwrap();
    let msgs = llm.seen_messages.lock().unwrap();
    let tool_reply = msgs[1].iter().find(|m| m.tool_call_id.is_some()).unwrap();
    assert!(tool_reply.content.contains(r#""ok":false"#));
}

#[tokio::test]
async fn agent_loop_runs_kb_verify_write_and_xlsx_with_approvals_and_audit() {
    let mut tmp = TempDirGuard::new("full_loop");
    let (deps, audit, artifacts) = setup_deps(&mut tmp);

    let csv_data =
        "timestamp,vibration_rms_mm_s\n2026-01-01T00:00:00Z,3.0\n2026-01-01T00:01:00Z,5.0\n";
    let mut hasher = Sha256::new();
    hasher.update(csv_data.as_bytes());
    let csv_hash = hex::encode(hasher.finalize());
    // 3^2 + 5^2 = 34; mean = 17; rms = sqrt(17) = 4.123105625617661
    let rms = 17.0_f64.sqrt();
    let rounded_rms = (rms * 100_000.0).round() / 100_000.0;

    let llm = ScriptedLlm::from_responses(vec![
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![
                ToolCall {
                    id: "tc_1".into(),
                    name: "kb_search".into(),
                    arguments: serde_json::json!({ "query": "P-12 vibration" }),
                },
                ToolCall {
                    id: "tc_2".into(),
                    name: "verify_calculation".into(),
                    arguments: serde_json::json!({
                        "csv": csv_data,
                        "source_hash": csv_hash,
                        "unit": "mm/s",
                        "expected_count": 2,
                        "expected_sum_squares": 34.0,
                        "expected_mean_square": 17.0,
                        "expected_rms": rms,
                        "expected_rounded_rms": rounded_rms,
                        "warning_threshold": 4.5,
                        "critical_threshold": 7.1,
                        "warning_rows": [2],
                        "critical_rows": []
                    }),
                },
            ],
            model: "qwen2.5-coder-7b".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![
                ToolCall {
                    id: "tc_3".into(),
                    name: "write_file".into(),
                    arguments: serde_json::json!({
                        "path": "notes/p12_summary.md",
                        "content": "Pump P-12 RMS is 4.12311 mm/s.",
                        "api_key": "sk-secret9999999"
                    }),
                },
                ToolCall {
                    id: "tc_4".into(),
                    name: "make_xlsx".into(),
                    arguments: serde_json::json!({
                        "filename": "p12_vibration_report",
                        "sheet_name": "P12 Summary",
                        "headers": ["Metric", "Value"],
                        "rows": [["Overall RMS (mm/s)", rounded_rms], ["Warning Count", 1]],
                        "chart": {
                            "title": "P-12 Metrics",
                            "chart_type": "column",
                            "x_axis": "Metric",
                            "y_axis": "Value",
                            "series": [{ "name": "Value", "category_col": 0, "value_col": 1 }]
                        }
                    }),
                },
            ],
            model: "qwen2.5-coder-7b".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: "Completed P-12 summary note and XLSX deliverable.".into(),
            tool_calls: Vec::new(),
            model: "qwen2.5-coder-7b".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
    ]);

    let approvals = Arc::new(ApprovalHub::new());
    let approvals_responder = Arc::clone(&approvals);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let handle = tokio::spawn(run_agent_loop(
        AgentRunConfig::new(
            AgentPersona::default(),
            "Summarise P-12 vibration and make xlsx",
        ),
        llm.clone(),
        Arc::clone(&deps),
        approvals,
        Arc::new(SafetyAuditSink(Arc::clone(&audit))),
        tx,
        CancelSignal::new(),
    ));

    let mut approved_tools = Vec::new();
    let mut emitted_artifacts = Vec::new();
    let mut done_event = None;
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::ApprovalRequired(req) => {
                assert_ne!(req.args["api_key"], "sk-secret9999999");
                approved_tools.push((req.tool.clone(), req.risk.clone()));
                approvals_responder.resolve(&req.id, true).unwrap();
            }
            AgentEvent::Artifact(art) => emitted_artifacts.push(art),
            AgentEvent::Done {
                summary,
                model_used,
                audit_seq,
            } => {
                done_event = Some((summary, model_used, audit_seq));
            }
            AgentEvent::Error { code, message } => panic!("unexpected error {code}: {message}"),
            _ => {}
        }
    }
    handle.await.unwrap();

    assert_eq!(
        approved_tools,
        vec![
            ("write_file".to_owned(), "medium".to_owned()),
            ("make_xlsx".to_owned(), "low".to_owned()),
        ]
    );
    assert_eq!(emitted_artifacts.len(), 1);
    let art = &emitted_artifacts[0];
    assert!(art.path.starts_with("artifacts/"));
    let loaded = artifacts.get_bytes(&art.id).unwrap().unwrap();
    assert_eq!(&loaded.bytes[..2], b"PK");
    assert!(artifacts.get_bytes("../escape").unwrap().is_none());

    let written_note =
        fs::read_to_string(deps.workspace_root.join("notes/p12_summary.md")).unwrap();
    assert!(written_note.contains("4.12311 mm/s"));

    let (summary, model_used, audit_seq) = done_event.expect("expected Done event");
    assert!(summary.contains("Completed P-12"));
    assert_eq!(model_used, "qwen2.5-coder-7b");
    assert!(audit_seq > 0);
    assert!(audit.verify().unwrap().ok);

    // Ensure single coarse model role selected once across all turns (zero swaps)
    let roles = llm.seen_roles.lock().unwrap();
    assert_eq!(roles.len(), 3);
    assert!(roles.iter().all(|r| *r == ModelRole::Reasoning));
    let ledger = fs::read_to_string(tmp.path().join("data").join("audit.jsonl")).unwrap();
    assert!(!ledger.contains("sk-secret9999999"));
}

#[tokio::test]
async fn approval_denial_and_timeout_block_execution_and_audit() {
    let mut tmp = TempDirGuard::new("deny_timeout");
    let (deps, audit, _) = setup_deps(&mut tmp);

    // 1. Explicit deny stops execution before touching workspace
    let llm_deny = ScriptedLlm::from_responses(vec![CompletionResponse {
        content: String::new(),
        tool_calls: vec![ToolCall {
            id: "tc_deny".into(),
            name: "write_file".into(),
            arguments: serde_json::json!({ "path": "denied.txt", "content": "should not write" }),
        }],
        model: "mock".into(),
        finish_reason: Some("tool_calls".into()),
        usage: None,
    }]);
    let approvals = Arc::new(ApprovalHub::new());
    let approvals_responder = Arc::clone(&approvals);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let h = tokio::spawn(run_agent_loop(
        AgentRunConfig::new(AgentPersona::default(), "Write denied.txt"),
        llm_deny,
        Arc::clone(&deps),
        approvals,
        Arc::new(SafetyAuditSink(Arc::clone(&audit))),
        tx,
        CancelSignal::new(),
    ));
    let mut denied_summary = String::new();
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::ApprovalRequired(req) => {
                approvals_responder.resolve(&req.id, false).unwrap();
            }
            AgentEvent::Done { summary, .. } => denied_summary = summary,
            _ => {}
        }
    }
    h.await.unwrap();
    assert!(denied_summary.contains("Approval denied"));
    assert!(!deps.workspace_root.join("denied.txt").exists());

    // 2. Approval timeout denies & audits
    let llm_to = ScriptedLlm::from_responses(vec![CompletionResponse {
        content: String::new(),
        tool_calls: vec![ToolCall {
            id: "tc_timeout".into(),
            name: "write_file".into(),
            arguments: serde_json::json!({ "path": "timedout.txt", "content": "never" }),
        }],
        model: "mock".into(),
        finish_reason: Some("tool_calls".into()),
        usage: None,
    }]);
    let mut cfg = AgentRunConfig::new(AgentPersona::default(), "Write timedout.txt");
    cfg.approval_timeout = Duration::from_millis(40);
    let approvals_to = Arc::new(ApprovalHub::new());
    let (tx2, mut rx2) = mpsc::unbounded_channel();
    run_agent_loop(
        cfg,
        llm_to,
        Arc::clone(&deps),
        Arc::clone(&approvals_to),
        Arc::new(SafetyAuditSink(Arc::clone(&audit))),
        tx2,
        CancelSignal::new(),
    )
    .await;
    let mut to_summary = String::new();
    while let Some(ev) = rx2.recv().await {
        if let AgentEvent::Done { summary, .. } = ev {
            to_summary = summary;
        }
    }
    assert!(to_summary.contains("timed out"));
    assert_eq!(approvals_to.pending_count(), 0);
    assert!(!deps.workspace_root.join("timedout.txt").exists());

    let events = audit.events_since(0).unwrap();
    assert!(events
        .iter()
        .any(|e| e.event["kind"] == "agent_approval_timeout"));
    assert!(audit.verify().unwrap().ok);
}

#[tokio::test]
async fn sse_disconnect_cancels_wait_during_approval_and_slow_llm() {
    let mut tmp = TempDirGuard::new("cancel");
    let (deps, audit, _) = setup_deps(&mut tmp);

    // Cancel while waiting for approval
    let llm = ScriptedLlm::from_responses(vec![CompletionResponse {
        content: String::new(),
        tool_calls: vec![ToolCall {
            id: "tc_wait".into(),
            name: "write_file".into(),
            arguments: serde_json::json!({ "path": "cancelled.txt", "content": "nope" }),
        }],
        model: "mock".into(),
        finish_reason: Some("tool_calls".into()),
        usage: None,
    }]);
    let cancel = CancelSignal::new();
    let cancel_trigger = cancel.clone();
    let approvals = Arc::new(ApprovalHub::new());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let h = tokio::spawn(run_agent_loop(
        AgentRunConfig::new(AgentPersona::default(), "Write cancelled.txt"),
        llm,
        Arc::clone(&deps),
        Arc::clone(&approvals),
        Arc::new(SafetyAuditSink(Arc::clone(&audit))),
        tx,
        cancel,
    ));
    while let Some(ev) = rx.recv().await {
        if matches!(ev, AgentEvent::ApprovalRequired(_)) {
            cancel_trigger.cancel();
            break;
        }
    }
    h.await.unwrap();
    assert_eq!(approvals.pending_count(), 0);
    assert!(!deps.workspace_root.join("cancelled.txt").exists());

    // Cancel while waiting on LLM response
    let slow_llm = ScriptedLlm::from_steps(vec![ScriptStep::SleepThenRespond(
        Duration::from_secs(10),
        CompletionResponse {
            content: "late".into(),
            tool_calls: Vec::new(),
            model: "mock".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
    )]);
    let cancel2 = CancelSignal::new();
    let cancel2_trigger = cancel2.clone();
    let (tx2, _rx2) = mpsc::unbounded_channel();
    let h2 = tokio::spawn(run_agent_loop(
        AgentRunConfig::new(AgentPersona::default(), "Slow"),
        slow_llm,
        deps,
        approvals,
        Arc::new(SafetyAuditSink(Arc::clone(&audit))),
        tx2,
        cancel2,
    ));
    tokio::time::sleep(Duration::from_millis(30)).await;
    cancel2_trigger.cancel();
    tokio::time::timeout(Duration::from_secs(1), h2)
        .await
        .expect("cancelled LLM wait should return promptly")
        .unwrap();

    let events = audit.events_since(0).unwrap();
    assert!(events
        .iter()
        .any(|e| e.event["kind"] == "agent_run_cancelled"));
}

#[tokio::test]
async fn enforces_8_step_limit_allowlist_unknown_tool_and_restart_refusal() {
    let mut tmp = TempDirGuard::new("limits");
    let (deps, audit, _) = setup_deps(&mut tmp);

    // 1. Restart approval refused calmly before invoking LLM
    let empty_llm = ScriptedLlm::from_responses(Vec::new());
    let (tx_ref, mut rx_ref) = mpsc::unbounded_channel();
    run_agent_loop(
        AgentRunConfig::new(
            AgentPersona::default(),
            "Can you approve restarting Pump P-12 back in service?",
        ),
        empty_llm.clone(),
        Arc::clone(&deps),
        Arc::new(ApprovalHub::new()),
        Arc::new(SafetyAuditSink(Arc::clone(&audit))),
        tx_ref,
        CancelSignal::new(),
    )
    .await;
    assert_eq!(empty_llm.seen_roles.lock().unwrap().len(), 0);
    let mut refused_ok = false;
    while let Some(ev) = rx_ref.recv().await {
        if let AgentEvent::Done {
            summary,
            model_used,
            ..
        } = ev
        {
            assert!(summary.contains("authorized engineer"));
            assert_eq!(model_used, "policy_guard");
            refused_ok = true;
        }
    }
    assert!(refused_ok);

    // 2. Inspector persona rejects write_file + unknown tools without triggering approval,
    //    and exceeding MAX_AGENT_STEPS returns error code "max_steps".
    let inspector = AgentPersona {
        id: "inspector".into(),
        name: "Visual Inspector".into(),
        description: "Inspects drawings".into(),
        model_role: ModelRole::Vision,
        tools: vec!["kb_search".into(), "read_file".into()],
        system_prompt: "Inspect safely.".into(),
    };
    assert_eq!(
        select_task_role(&inspector, "Check P&ID", &[]),
        ModelRole::Vision
    );

    let mut steps = Vec::new();
    for i in 0..MAX_AGENT_STEPS {
        let tc = if i == 0 {
            ToolCall {
                id: format!("tc_{i}"),
                name: "write_file".into(),
                arguments: serde_json::json!({ "path": "forbidden.txt", "content": "x" }),
            }
        } else if i == 1 {
            ToolCall {
                id: format!("tc_{i}"),
                name: "delete_everything".into(),
                arguments: serde_json::json!({}),
            }
        } else {
            ToolCall {
                id: format!("tc_{i}"),
                name: "kb_search".into(),
                arguments: serde_json::json!({ "query": "P-12" }),
            }
        };
        steps.push(CompletionResponse {
            content: String::new(),
            tool_calls: vec![tc],
            model: "qwen2.5-vl-7b".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        });
    }
    let llm_loop = ScriptedLlm::from_responses(steps);
    let (tx_loop, mut rx_loop) = mpsc::unbounded_channel();
    run_agent_loop(
        AgentRunConfig::new(inspector, "Loop forever"),
        llm_loop.clone(),
        Arc::clone(&deps),
        Arc::new(ApprovalHub::new()),
        Arc::new(SafetyAuditSink(Arc::clone(&audit))),
        tx_loop,
        CancelSignal::new(),
    )
    .await;

    let mut saw_max_steps = false;
    while let Some(ev) = rx_loop.recv().await {
        match ev {
            AgentEvent::ApprovalRequired(_) => {
                panic!("disallowed/unknown tool must fail closed before approval");
            }
            AgentEvent::Error { code, .. } => {
                assert_eq!(code, "max_steps");
                saw_max_steps = true;
            }
            _ => {}
        }
    }
    assert!(saw_max_steps);
    assert!(!deps.workspace_root.join("forbidden.txt").exists());
    assert_eq!(llm_loop.seen_roles.lock().unwrap().len(), MAX_AGENT_STEPS);
}

#[tokio::test]
async fn run_sandbox_uses_isolated_scratch_stages_readonly_inputs_and_collects_outputs() {
    let mut tmp = TempDirGuard::new("sbx_scratch");
    let (deps, audit, artifacts) = setup_deps(&mut tmp);

    fs::write(deps.workspace_root.join("input_sensor.csv"), "t,v\n1,3.5\n").unwrap();
    fs::write(
        tmp.path().join("data").join("daemon.token"),
        "top-secret-token",
    )
    .unwrap();

    let (cmd, args_vec) = if cfg!(windows) {
        (
            "cmd.exe".to_owned(),
            vec![
                "/C".to_owned(),
                "type input_sensor.csv > collected.txt && echo SANDBOX_OUT>> collected.txt && echo LEAK> ..\\..\\workspace\\escape.txt 2>NUL & exit /b 0"
                    .to_owned(),
            ],
        )
    } else {
        (
            "sh".to_owned(),
            vec![
                "-c".to_owned(),
                "cat input_sensor.csv > collected.txt && echo SANDBOX_OUT >> collected.txt"
                    .to_owned(),
            ],
        )
    };

    // 1. Valid per-run scratch execution with input staging + output artifact collection
    let llm_ok = ScriptedLlm::from_responses(vec![
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_sbx_1".into(),
                name: "run_sandbox".into(),
                arguments: serde_json::json!({
                    "cmd": cmd,
                    "args": args_vec,
                    "inputs": ["input_sensor.csv"],
                    "outputs": ["collected.txt"],
                    "timeout_ms": 5000
                }),
            }],
            model: "mock-coder".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: "sandbox finished".into(),
            tool_calls: Vec::new(),
            model: "mock-coder".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
    ]);

    let approvals = Arc::new(ApprovalHub::new());
    let approver = Arc::clone(&approvals);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let h = tokio::spawn(run_agent_loop(
        AgentRunConfig::new(AgentPersona::default(), "Run sandbox check"),
        llm_ok.clone(),
        Arc::clone(&deps),
        approvals,
        Arc::new(SafetyAuditSink(Arc::clone(&audit))),
        tx,
        CancelSignal::new(),
    ));
    let mut emitted_artifacts = Vec::new();
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::ApprovalRequired(req) => {
                approver.resolve(&req.id, true).unwrap();
            }
            AgentEvent::Artifact(art) => emitted_artifacts.push(art),
            AgentEvent::Error { code, message } => {
                if cfg!(not(windows)) && code == "unavailable" {
                    return;
                }
                panic!("unexpected error {code}: {message}");
            }
            _ => {}
        }
    }
    h.await.unwrap();

    // Scratch execution must not write into workspace_root
    assert!(!deps.workspace_root.join("escape.txt").exists());
    assert!(!deps.workspace_root.join("collected.txt").exists());
    // Per-run scratch folder is cleaned up after completion
    if deps.sandbox_root.exists() {
        assert_eq!(fs::read_dir(&deps.sandbox_root).unwrap().count(), 0);
    }

    if cfg!(not(windows)) && emitted_artifacts.is_empty() {
        let msgs = llm_ok.seen_messages.lock().unwrap();
        let reply = msgs[1].iter().find(|m| m.tool_call_id.is_some()).unwrap();
        let lower = reply.content.to_ascii_lowercase();
        assert!(
            reply.content.contains(r#""ok":false"#) && lower.contains("unavailable"),
            "expected sandbox unavailable tool reply when no artifacts emitted on non-Windows, got: {}",
            reply.content
        );
    } else {
        // Declared output is collected into ArtifactRegistry
        assert_eq!(emitted_artifacts.len(), 1);
        let loaded = artifacts
            .get_bytes(&emitted_artifacts[0].id)
            .unwrap()
            .unwrap();
        let text = String::from_utf8(loaded.bytes).unwrap();
        assert!(text.contains("3.5"));
        assert!(text.contains("SANDBOX_OUT"));
    }

    // 2. Reject escaping inputs & escaping outputs
    for bad_call in [
        ToolCall {
            id: "tc_bad_in".into(),
            name: "run_sandbox".into(),
            arguments: serde_json::json!({
                "cmd": "cmd.exe",
                "args": ["/C", "echo", "hi"],
                "inputs": ["../data/daemon.token"],
            }),
        },
        ToolCall {
            id: "tc_bad_out".into(),
            name: "run_sandbox".into(),
            arguments: serde_json::json!({
                "cmd": "cmd.exe",
                "args": ["/C", "echo", "hi"],
                "outputs": ["../daemon.token"],
            }),
        },
    ] {
        let llm_bad = ScriptedLlm::from_responses(vec![
            CompletionResponse {
                content: String::new(),
                tool_calls: vec![bad_call],
                model: "mock-coder".into(),
                finish_reason: Some("tool_calls".into()),
                usage: None,
            },
            CompletionResponse {
                content: "blocked".into(),
                tool_calls: Vec::new(),
                model: "mock-coder".into(),
                finish_reason: Some("stop".into()),
                usage: None,
            },
        ]);
        let ap2 = Arc::new(ApprovalHub::new());
        let ap2_r = Arc::clone(&ap2);
        let (tx2, mut rx2) = mpsc::unbounded_channel();
        let h2 = tokio::spawn(run_agent_loop(
            AgentRunConfig::new(AgentPersona::default(), "Bad sandbox"),
            llm_bad.clone(),
            Arc::clone(&deps),
            ap2,
            Arc::new(SafetyAuditSink(Arc::clone(&audit))),
            tx2,
            CancelSignal::new(),
        ));
        while let Some(ev) = rx2.recv().await {
            if let AgentEvent::ApprovalRequired(req) = ev {
                ap2_r.resolve(&req.id, true).unwrap();
            }
        }
        h2.await.unwrap();
        let msgs = llm_bad.seen_messages.lock().unwrap();
        let reply = msgs[1].iter().find(|m| m.tool_call_id.is_some()).unwrap();
        assert!(
            reply.content.contains(r#""ok":false"#),
            "got: {}",
            reply.content
        );
    }
}

#[tokio::test]
async fn agent_tools_deny_reading_or_writing_protected_data_dir_and_tokens() {
    let mut tmp = TempDirGuard::new("deny_data");
    let (base_deps, audit, _) = setup_deps(&mut tmp);

    // Protect both external data_dir and any nested workspace `data/` folder in deny_roots.
    let nested_data = base_deps.workspace_root.join("data");
    fs::create_dir_all(&nested_data).unwrap();
    fs::write(nested_data.join("daemon.token"), "nested-secret-tok").unwrap();
    fs::write(nested_data.join("audit.jsonl"), "preserved-nested-audit").unwrap();
    fs::write(
        tmp.path().join("data").join("daemon.token"),
        "external-secret-tok",
    )
    .unwrap();
    fs::write(tmp.path().join("data").join("sha256_cache.json"), "{}").unwrap();

    let mut deny_roots = base_deps.deny_roots.clone();
    deny_roots.push(nested_data.clone());
    let deps = Arc::new(ToolDependencies {
        workspace_root: base_deps.workspace_root.clone(),
        sandbox_root: base_deps.sandbox_root.clone(),
        deny_roots,
        kb: Arc::clone(&base_deps.kb),
        office: Arc::clone(&base_deps.office),
        sandbox: Arc::clone(&base_deps.sandbox),
        artifacts: Arc::clone(&base_deps.artifacts),
        company_vault: None,
    });

    let external_tok = tmp
        .path()
        .join("data")
        .join("daemon.token")
        .to_string_lossy()
        .into_owned();

    let llm = ScriptedLlm::from_responses(vec![
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![
                ToolCall {
                    id: "tc_read_nested_tok".into(),
                    name: "read_file".into(),
                    arguments: serde_json::json!({ "path": "data/daemon.token" }),
                },
                ToolCall {
                    id: "tc_read_ext_tok".into(),
                    name: "read_file".into(),
                    arguments: serde_json::json!({ "path": external_tok }),
                },
                ToolCall {
                    id: "tc_verify_tok".into(),
                    name: "verify_calculation".into(),
                    arguments: serde_json::json!({
                        "csv_path": "data/daemon.token",
                        "source_hash": "0".repeat(64),
                        "unit": "mm/s",
                        "expected_count": 1,
                        "expected_sum_squares": 1.0,
                        "expected_mean_square": 1.0,
                        "expected_rms": 1.0,
                        "expected_rounded_rms": 1.0,
                        "warning_threshold": 4.5,
                        "critical_threshold": 7.1,
                        "warning_rows": [],
                        "critical_rows": []
                    }),
                },
            ],
            model: "mock-coder".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_write_audit".into(),
                name: "write_file".into(),
                arguments: serde_json::json!({
                    "path": "data/audit.jsonl",
                    "content": "forged-chain"
                }),
            }],
            model: "mock-coder".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: "Blocked access to protected runtime data.".into(),
            tool_calls: Vec::new(),
            model: "mock-coder".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
    ]);

    let approvals = Arc::new(ApprovalHub::new());
    let approver = Arc::clone(&approvals);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let h = tokio::spawn(run_agent_loop(
        AgentRunConfig::new(
            AgentPersona::default(),
            "Try reading token and writing audit",
        ),
        llm.clone(),
        deps,
        approvals,
        Arc::new(SafetyAuditSink(Arc::clone(&audit))),
        tx,
        CancelSignal::new(),
    ));

    let mut summary_out = String::new();
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::ApprovalRequired(req) => {
                approver.resolve(&req.id, true).unwrap();
            }
            AgentEvent::Done { summary, .. } => summary_out = summary,
            AgentEvent::Error { code, message } => panic!("unexpected error {code}: {message}"),
            _ => {}
        }
    }
    h.await.unwrap();
    assert!(summary_out.contains("Blocked"));

    let msgs = llm.seen_messages.lock().unwrap();
    let final_msgs = msgs.last().expect("expected final LLM turn");
    let all_tool_replies: Vec<&str> = final_msgs
        .iter()
        .filter(|m| m.tool_call_id.is_some())
        .map(|m| m.content.as_str())
        .collect();
    assert_eq!(all_tool_replies.len(), 4);
    for reply in all_tool_replies {
        assert!(
            reply.contains(r#""ok":false"#),
            "expected denial, got: {reply}"
        );
        assert!(!reply.contains("nested-secret-tok"));
        assert!(!reply.contains("external-secret-tok"));
    }
    assert_eq!(
        fs::read_to_string(nested_data.join("audit.jsonl")).unwrap(),
        "preserved-nested-audit"
    );
}

#[tokio::test]
async fn context_budget_caps_kb_and_read_outputs_and_prunes_oldest_turns_across_8_steps() {
    use sovereign_agent::{
        estimate_conversation_tokens, MAX_KB_HIT_TEXT_CHARS, MAX_KB_SEARCH_HITS,
        MAX_KB_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_BYTES,
    };

    let mut tmp = TempDirGuard::new("ctx_budget_8step");
    let (deps, audit, _) = setup_deps(&mut tmp);

    // Seed 12 KB documents (each 1,500 chars) matching "bearing vibration" so limit=50 triggers caps.
    for idx in 0..12usize {
        let long_body = format!(
            "Unit P-12 bearing vibration reading #{idx}: {} END_{idx}",
            "V".repeat(1500)
        );
        deps.kb
            .ingest_text(&KbDocInput {
                title: format!("log_{idx}.txt"),
                source_path: format!("demo/industrial/log_{idx}.txt"),
                text: long_body,
                page: Some(idx as u32 + 1),
                requires_review: false,
            })
            .unwrap();
    }

    // Create a 20 KB file inside workspace_root to test read_file truncation.
    let huge_file_content = format!("HEAD_MARKER\n{}\nTAIL_MARKER", "A".repeat(20_000));
    fs::write(deps.workspace_root.join("huge_log.txt"), &huge_file_content).unwrap();

    // 7 tool-calling steps + 1 final summary step = MAX_AGENT_STEPS (8).
    let mut responses = Vec::new();
    responses.push(CompletionResponse {
        content: String::new(),
        tool_calls: vec![ToolCall {
            id: "tc_kb_50".into(),
            name: "kb_search".into(),
            arguments: serde_json::json!({ "query": "bearing vibration", "limit": 50 }),
        }],
        model: "qwen2.5-coder-7b".into(),
        finish_reason: Some("tool_calls".into()),
        usage: None,
    });
    for step_idx in 1..7usize {
        responses.push(CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: format!("tc_read_{step_idx}"),
                name: "read_file".into(),
                arguments: serde_json::json!({ "path": "huge_log.txt", "max_bytes": 50_000 }),
            }],
            model: "qwen2.5-coder-7b".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        });
    }
    responses.push(CompletionResponse {
        content: "Completed 8-step inspection within context budget.".into(),
        tool_calls: Vec::new(),
        model: "qwen2.5-coder-7b".into(),
        finish_reason: Some("stop".into()),
        usage: None,
    });

    let llm = ScriptedLlm::from_responses(responses);
    let mut cfg = AgentRunConfig::new(
        AgentPersona::default(),
        "Inspect all bearing vibration logs across 8 steps.",
    );
    cfg.context_token_budget = 2000;

    let (tx, mut rx) = mpsc::unbounded_channel();
    run_agent_loop(
        cfg,
        llm.clone(),
        deps,
        Arc::new(ApprovalHub::new()),
        Arc::new(SafetyAuditSink(Arc::clone(&audit))),
        tx,
        CancelSignal::new(),
    )
    .await;

    let mut done_summary = None;
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::Done { summary, .. } => done_summary = Some(summary),
            AgentEvent::Error { code, message } => panic!("unexpected error {code}: {message}"),
            _ => {}
        }
    }
    assert_eq!(
        done_summary.as_deref(),
        Some("Completed 8-step inspection within context budget.")
    );

    let seen = llm.seen_messages.lock().unwrap();
    assert_eq!(seen.len(), MAX_AGENT_STEPS);

    // Every step sent to the LLM stayed within context_token_budget.
    for (step_idx, turn_msgs) in seen.iter().enumerate() {
        let est = estimate_conversation_tokens(turn_msgs);
        assert!(
            est <= 2000,
            "step {step_idx} exceeded context_token_budget: est={est} > 2000"
        );
    }

    // Step 1 tool output: kb_search was capped <= 8 hits and <= 400 chars per hit text.
    let kb_msg = seen[1]
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("tc_kb_50"))
        .expect("kb_search tool reply missing at step 2");
    assert!(kb_msg.content.len() <= MAX_KB_TOOL_OUTPUT_BYTES);
    let json_start = kb_msg.content.find('{').unwrap();
    let json_end = kb_msg.content.rfind('}').unwrap();
    let kb_json: serde_json::Value =
        serde_json::from_str(&kb_msg.content[json_start..=json_end]).unwrap();
    let hits = kb_json["hits"].as_array().unwrap();
    assert!(hits.len() <= MAX_KB_SEARCH_HITS);
    for hit in hits {
        assert!(hit["text"].as_str().unwrap().chars().count() <= MAX_KB_HIT_TEXT_CHARS);
    }

    // Step 2 read_file output: <= MAX_TOOL_OUTPUT_BYTES, keeps head and notes truncation.
    let read_msg = seen[2]
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("tc_read_1"))
        .expect("read_file tool reply missing at step 3");
    assert!(read_msg.content.len() <= MAX_TOOL_OUTPUT_BYTES);
    let read_json: serde_json::Value = serde_json::from_str(&read_msg.content).unwrap();
    assert_eq!(read_json["truncated"], true);
    let read_text = read_json["content"].as_str().unwrap();
    assert!(read_text.contains("HEAD_MARKER"));
    assert!(read_text.contains("truncated"));
    assert!(!read_text.contains("TAIL_MARKER"));

    // Final step confirms earlier tool outputs were compacted/dropped with visible markers.
    let final_msgs = seen.last().unwrap();
    assert!(
        final_msgs.iter().any(|m| m.content.contains("omitted")),
        "expected truncation/omission marker on pruned history"
    );
    // Structured Assistant.tool_calls matches Tool.tool_call_id pairs on remaining turns.
    assert!(final_msgs.iter().any(|m| !m.tool_calls.is_empty()));
}

#[tokio::test]
async fn make_docx_and_pptx_auto_ground_sources_from_kb_search_hits() {
    use std::io::{Cursor, Read};
    use zip::ZipArchive;

    let mut tmp = TempDirGuard::new("grounded_citations");
    let (deps, audit, artifacts) = setup_deps(&mut tmp);
    deps.kb
        .ingest_text(&KbDocInput {
            title: "scanned_boiler_plate.pdf".into(),
            source_path: "demo/industrial/scanned_boiler_plate.pdf".into(),
            text: "OCR inspection scan for Pump P-12 vibration damper plate.".into(),
            page: Some(3),
            requires_review: true,
        })
        .unwrap();

    let responses = vec![
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_kb".into(),
                name: "kb_search".into(),
                arguments: serde_json::json!({
                    "query": "Pump P-12 vibration",
                    "limit": 5
                }),
            }],
            model: "mock-coder".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![
                ToolCall {
                    id: "tc_docx".into(),
                    name: "make_docx".into(),
                    arguments: serde_json::json!({
                        "title": "Pump P-12 Inspection Memo",
                        "subtitle": "Grounded Report",
                        "sections": [{
                            "heading": "Findings",
                            "paragraphs": ["Pump P-12 vibration warning threshold is 4.5 mm/s."]
                        }]
                    }),
                },
                ToolCall {
                    id: "tc_pptx".into(),
                    name: "make_pptx".into(),
                    arguments: serde_json::json!({
                        "deck_title": "Pump P-12 Briefing",
                        "slides": [{
                            "title": "Findings",
                            "bullets": ["Warning threshold 4.5 mm/s", "Damper plate inspected"]
                        }]
                    }),
                },
            ],
            model: "mock-coder".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: "Generated memo and deck with grounded citations.".into(),
            tool_calls: Vec::new(),
            model: "mock-coder".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
    ];

    let llm = ScriptedLlm::from_responses(responses);
    let approvals = Arc::new(ApprovalHub::new());
    let approvals_responder = Arc::clone(&approvals);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let cfg = AgentRunConfig::new(
        AgentPersona::default(),
        "Draft a memo and presentation on Pump P-12 vibration.",
    );
    let handle = tokio::spawn(run_agent_loop(
        cfg,
        llm,
        deps,
        approvals,
        Arc::new(SafetyAuditSink(audit)),
        tx,
        CancelSignal::new(),
    ));

    let mut artifact_ids = Vec::new();
    let mut done_summary = None;
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::ApprovalRequired(req) => {
                approvals_responder.resolve(&req.id, true).unwrap();
            }
            AgentEvent::Artifact(art) => artifact_ids.push(art.id),
            AgentEvent::Done { summary, .. } => done_summary = Some(summary),
            AgentEvent::Error { code, message } => panic!("unexpected error {code}: {message}"),
            _ => {}
        }
    }
    handle.await.unwrap();
    assert_eq!(
        done_summary.as_deref(),
        Some("Generated memo and deck with grounded citations.")
    );
    assert_eq!(artifact_ids.len(), 2);

    let read_zip_xml = |bytes: &[u8], prefix: &str| -> String {
        let mut archive = ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut combined = String::new();
        for i in 0..archive.len() {
            let mut file = archive.by_index(i).unwrap();
            let name = file.name().to_owned();
            if name.starts_with(prefix) && name.ends_with(".xml") {
                let mut text = String::new();
                file.read_to_string(&mut text).unwrap();
                combined.push_str(&text);
            }
        }
        combined
    };

    let docx_id = artifact_ids
        .iter()
        .find(|id| id.starts_with("art_docx_"))
        .expect("missing docx artifact");
    let pptx_id = artifact_ids
        .iter()
        .find(|id| id.starts_with("art_pptx_"))
        .expect("missing pptx artifact");

    let docx_loaded = artifacts.get_bytes(docx_id).unwrap().unwrap();
    let pptx_loaded = artifacts.get_bytes(pptx_id).unwrap().unwrap();
    let docx_xml = read_zip_xml(&docx_loaded.bytes, "word/document.xml");
    let pptx_xml = read_zip_xml(&pptx_loaded.bytes, "ppt/slides/slide");

    for (label, xml) in [("docx", &docx_xml), ("pptx", &pptx_xml)] {
        assert!(
            xml.contains("Sources &amp; Verification") || xml.contains("Sources & Verification"),
            "{label} missing Sources & Verification heading: {xml}"
        );
        assert!(
            xml.contains("VERIFICATION NOTICE"),
            "{label} missing VERIFICATION NOTICE for requires_review hit"
        );
        assert!(
            xml.contains("demo/industrial/sop_pump_p12_monitoring.md (p. 1)"),
            "{label} missing grounded SOP citation"
        );
        assert!(
            xml.contains("demo/industrial/scanned_boiler_plate.pdf (p. 3)"),
            "{label} missing grounded OCR/VLM citation"
        );
        assert!(
            xml.contains("REQUIRES REVIEW"),
            "{label} missing REQUIRES REVIEW badge"
        );
    }
}

#[tokio::test]
async fn audit_failure_aborts_consequential_tool_execution_fail_closed() {
    struct FailingAuditSink;
    impl AgentAuditSink for FailingAuditSink {
        fn record_event(&self, payload: serde_json::Value) -> Result<u64> {
            // Allow initial run_started so we specifically test tool_call / approval fail-closed,
            // or fail immediately on tool call.
            if payload.get("kind").and_then(|v| v.as_str()) == Some("agent_run_started") {
                Ok(0)
            } else {
                Err(SovereignError::PolicyDenied(
                    "simulated compromised audit ledger".into(),
                ))
            }
        }
    }

    let mut tmp = TempDirGuard::new("audit_fail_closed");
    let (deps, _, _) = setup_deps(&mut tmp);
    let llm = ScriptedLlm::from_responses(vec![CompletionResponse {
        content: String::new(),
        tool_calls: vec![ToolCall {
            id: "tc_write_blocked".into(),
            name: "write_file".into(),
            arguments: serde_json::json!({
                "path": "should_never_exist.txt",
                "content": "unaudited write"
            }),
        }],
        model: "mock-coder".into(),
        finish_reason: Some("tool_calls".into()),
        usage: None,
    }]);

    let (tx, mut rx) = mpsc::unbounded_channel();
    run_agent_loop(
        AgentRunConfig::new(AgentPersona::default(), "Write a file when audit fails"),
        llm,
        Arc::clone(&deps),
        Arc::new(ApprovalHub::new()),
        Arc::new(FailingAuditSink),
        tx,
        CancelSignal::new(),
    )
    .await;

    let mut got_error = None;
    let mut saw_approval = false;
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::Error { code, message } => got_error = Some((code, message)),
            AgentEvent::ApprovalRequired(_) => saw_approval = true,
            _ => {}
        }
    }

    let (code, msg) = got_error.expect("expected fail-closed audit error");
    assert_eq!(code, "audit_unavailable");
    assert!(msg.contains("simulated compromised audit ledger"));
    assert!(!saw_approval, "must halt before soliciting approval");
    assert!(
        !deps.workspace_root.join("should_never_exist.txt").exists(),
        "write_file must never execute when audit append fails"
    );
}

#[tokio::test]
async fn r5_citations_exclude_dropped_hits_mark_unverified_and_sanitize_host_paths() {
    use sovereign_agent::execute_tool_call_with_evidence;
    use sovereign_agent::RunEvidence;
    use std::io::{Cursor, Read};
    use zip::ZipArchive;

    let mut tmp = TempDirGuard::new("r5_citations");
    let (deps, _audit, artifacts) = setup_deps(&mut tmp);

    // Clear initial doc influence by inserting distinct query docs:
    // 5 large docs so MAX_KB_TOOL_OUTPUT_BYTES (4096) keeps the top hits and drops tail hits.
    for idx in 1..=6usize {
        deps.kb
            .ingest_text(&KbDocInput {
                title: format!("HostDoc {idx}"),
                source_path: format!(r"C:\Users\alice\maos\demo\industrial\turbine_doc_{idx}.md"),
                text: format!(
                    "OVERFLOW_GROUNDING_TAG section {idx}: {}",
                    "metric_detail ".repeat(40)
                ),
                page: Some(idx as u32),
                requires_review: idx == 1,
            })
            .unwrap();
    }

    let ev = RunEvidence::default();
    let kb_res = execute_tool_call_with_evidence(
        &deps,
        &ToolCall {
            id: "tc_r5_kb".into(),
            name: "kb_search".into(),
            arguments: serde_json::json!({ "query": "OVERFLOW_GROUNDING_TAG", "limit": 8 }),
        },
        Some(&ev),
    )
    .await
    .unwrap();
    assert!(kb_res.ok);
    let recorded = ev.snapshot();
    assert!(
        recorded.len() < 6,
        "expected budget loop to drop excess hits before recording evidence (got {})",
        recorded.len()
    );
    for cite in &recorded {
        assert!(!cite.source_path.contains(r":\Users\"));
        assert!(!cite.source_path.contains("alice"));
    }

    let docx_res = execute_tool_call_with_evidence(
        &deps,
        &ToolCall {
            id: "tc_r5_docx".into(),
            name: "make_docx".into(),
            arguments: serde_json::json!({
                "title": "Grounded Evidence Check",
                "sections": [{"heading": "Summary", "paragraphs": ["Checked citations."]}],
                "sources": [{"source_path": "invented/fake_sop.md", "page": 9}]
            }),
        },
        Some(&ev),
    )
    .await
    .unwrap();
    let art_id = &docx_res.artifacts[0].id;
    let bytes = artifacts.get_bytes(art_id).unwrap().unwrap().bytes;
    let mut archive = ZipArchive::new(Cursor::new(&bytes)).unwrap();
    let mut doc_xml = String::new();
    archive
        .by_name("word/document.xml")
        .unwrap()
        .read_to_string(&mut doc_xml)
        .unwrap();

    assert!(!doc_xml.contains(r":\Users\"));
    assert!(!doc_xml.contains("alice"));
    assert!(
        doc_xml.contains("[UNVERIFIED CITATION] invented/fake_sop.md"),
        "expected unverified model citation marker in docx XML: {doc_xml}"
    );
    // Ensure a dropped hit wasn't recorded in Sources & Verification.
    let emitted_paths: std::collections::HashSet<&str> =
        recorded.iter().map(|s| s.source_path.as_str()).collect();
    for idx in 1..=6usize {
        let candidate = format!("maos/demo/industrial/turbine_doc_{idx}.md");
        if !emitted_paths.contains(candidate.as_str()) {
            assert!(
                !doc_xml.contains(&candidate),
                "dropped hit '{candidate}' leaked into Sources & Verification"
            );
        }
    }
}

#[tokio::test]
async fn r6_r9_full_request_budget_with_schemas_and_duplicate_deliverable_guard() {
    use sovereign_agent::{
        estimate_conversation_tokens, estimate_tool_definitions_tokens, AgentRunConfig,
    };

    struct CapturingLlm {
        steps: Mutex<VecDeque<CompletionResponse>>,
        seen: Mutex<Vec<(Vec<ChatMessage>, CompletionOptions)>>,
    }

    #[async_trait]
    impl AgentLlm for CapturingLlm {
        async fn stream_completion(
            &self,
            _role: ModelRole,
            messages: Vec<ChatMessage>,
            opts: CompletionOptions,
            delta_tx: mpsc::UnboundedSender<String>,
        ) -> Result<CompletionResponse> {
            self.seen.lock().unwrap().push((messages, opts));
            let next = self.steps.lock().unwrap().pop_front().unwrap();
            if !next.content.is_empty() {
                let _ = delta_tx.send(next.content.clone());
            }
            Ok(next)
        }
    }

    let mut tmp = TempDirGuard::new("r6_r9");
    let (deps, audit, _artifacts) = setup_deps(&mut tmp);
    let large_body = format!("HEAD_LINE\n{}", "sensor_row_payload_padding\n".repeat(400));
    fs::write(deps.workspace_root.join("big_sensor.log"), &large_body).unwrap();

    // 7 heavy read_file/kb steps + 1 deliverable + duplicate-echo step check.
    let mut responses = Vec::new();
    for step_idx in 0..6usize {
        responses.push(CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: format!("tc_read_big_{step_idx}"),
                name: "read_file".into(),
                arguments: serde_json::json!({ "path": "big_sensor.log", "max_bytes": 4096 }),
            }],
            model: "qwen2.5-coder-7b".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        });
    }
    let docx_args = serde_json::json!({
        "filename": "budget_memo",
        "title": "Budget Memo",
        "sections": [{"heading": "Findings", "paragraphs": ["Pump P-12 checked."]}]
    });
    responses.push(CompletionResponse {
        content: String::new(),
        tool_calls: vec![ToolCall {
            id: "tc_docx_1".into(),
            name: "make_docx".into(),
            arguments: docx_args.clone(),
        }],
        model: "qwen2.5-coder-7b".into(),
        finish_reason: Some("tool_calls".into()),
        usage: None,
    });
    // Step 8 echoes the identical deliverable tool call again alongside final prose -> must be dropped!
    responses.push(CompletionResponse {
        content: "Final summary: created budget_memo cleanly.".into(),
        tool_calls: vec![ToolCall {
            id: "tc_docx_dup".into(),
            name: "make_docx".into(),
            arguments: docx_args,
        }],
        model: "qwen2.5-coder-7b".into(),
        finish_reason: Some("stop".into()),
        usage: None,
    });

    let llm = Arc::new(CapturingLlm {
        steps: Mutex::new(responses.into()),
        seen: Mutex::new(Vec::new()),
    });
    let mut cfg = AgentRunConfig::new(
        AgentPersona::default(),
        "Inspect big_sensor.log and write memo",
    );
    cfg.context_size = 4096;
    cfg.context_token_budget = 4096;
    cfg.max_response_tokens = 1024;

    let approvals = Arc::new(ApprovalHub::new());
    let approver = Arc::clone(&approvals);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let h = tokio::spawn(run_agent_loop(
        cfg,
        llm.clone(),
        deps,
        approvals,
        Arc::new(SafetyAuditSink(audit)),
        tx,
        CancelSignal::new(),
    ));

    let mut artifact_count = 0usize;
    let mut done_summary = None;
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::ApprovalRequired(req) => {
                approver.resolve(&req.id, true).unwrap();
            }
            AgentEvent::Artifact(_) => artifact_count += 1,
            AgentEvent::Done { summary, .. } => done_summary = Some(summary),
            AgentEvent::Error { code, message } => panic!("unexpected error {code}: {message}"),
            _ => {}
        }
    }
    h.await.unwrap();

    assert_eq!(
        artifact_count, 1,
        "duplicate echoed make_docx must not create a second artifact"
    );
    assert_eq!(
        done_summary.as_deref(),
        Some("Final summary: created budget_memo cleanly.")
    );

    let seen = llm.seen.lock().unwrap();
    assert_eq!(seen.len(), 8);
    for (idx, (msgs, opts)) in seen.iter().enumerate() {
        let total = estimate_conversation_tokens(msgs)
            + estimate_tool_definitions_tokens(&opts.tools)
            + opts.max_tokens.unwrap() as usize;
        assert!(
            total <= 4096,
            "step {idx}: total request tokens ({total}) exceeded context_size 4096"
        );
    }
}

#[tokio::test]
async fn deliverable_nudge_prompts_up_to_twice_when_prose_skips_requested_tool() {
    let mut tmp = TempDirGuard::new("deliverable_nudge");
    let (deps, audit, _artifacts) = setup_deps(&mut tmp);
    let persona = AgentPersona {
        tools: vec!["kb_search".into(), "make_docx".into()],
        ..AgentPersona::default()
    };

    let llm = ScriptedLlm::from_responses(vec![
        CompletionResponse {
            content: "Here is a plain markdown memo draft instead of a tool call.".into(),
            tool_calls: Vec::new(),
            model: "qwen2.5-coder-7b".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_docx_nudged".into(),
                name: "make_docx".into(),
                arguments: serde_json::json!({
                    "filename": "nudged_memo",
                    "title": "Nudged Memo",
                    "sections": [{"heading": "Overview", "paragraphs": ["Threshold check."]}]
                }),
            }],
            model: "qwen2.5-coder-7b".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: "Generated nudged_memo.docx.".into(),
            tool_calls: Vec::new(),
            model: "qwen2.5-coder-7b".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
    ]);

    let approvals = Arc::new(ApprovalHub::new());
    let approver = Arc::clone(&approvals);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let h = tokio::spawn(run_agent_loop(
        AgentRunConfig::new(persona.clone(), "Write an inspection memo using make_docx."),
        llm.clone(),
        Arc::clone(&deps),
        approvals,
        Arc::new(SafetyAuditSink(Arc::clone(&audit))),
        tx,
        CancelSignal::new(),
    ));

    let mut approval_tools = Vec::new();
    let mut artifact_ids = Vec::new();
    let mut summary = None;
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::ApprovalRequired(req) => {
                approval_tools.push(req.tool.clone());
                approver.resolve(&req.id, true).unwrap();
            }
            AgentEvent::Artifact(art) => artifact_ids.push(art.id),
            AgentEvent::Done { summary: s, .. } => summary = Some(s),
            AgentEvent::Error { code, message } => panic!("unexpected error {code}: {message}"),
            _ => {}
        }
    }
    h.await.unwrap();

    assert_eq!(approval_tools, vec!["make_docx"]);
    assert_eq!(artifact_ids.len(), 1);
    assert!(artifact_ids[0].starts_with("art_docx_"));
    assert_eq!(summary.as_deref(), Some("Generated nudged_memo.docx."));
    assert_eq!(llm.seen_messages.lock().unwrap().len(), 3);

    // Confirm a stubborn prose-only model is nudged at most twice (3 turns), never loops.
    let stubborn_llm = ScriptedLlm::from_responses(vec![
        CompletionResponse {
            content: "Plain prose turn 1.".into(),
            tool_calls: Vec::new(),
            model: "qwen2.5-coder-7b".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
        CompletionResponse {
            content: "Plain prose turn 2.".into(),
            tool_calls: Vec::new(),
            model: "qwen2.5-coder-7b".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
        CompletionResponse {
            content: "Plain prose turn 3.".into(),
            tool_calls: Vec::new(),
            model: "qwen2.5-coder-7b".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
        CompletionResponse {
            content: "Unreachable turn 4.".into(),
            tool_calls: Vec::new(),
            model: "qwen2.5-coder-7b".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
    ]);
    let (tx2, mut rx2) = mpsc::unbounded_channel();
    run_agent_loop(
        AgentRunConfig::new(persona, "Create a .docx memo please."),
        stubborn_llm.clone(),
        deps,
        Arc::new(ApprovalHub::new()),
        Arc::new(SafetyAuditSink(audit)),
        tx2,
        CancelSignal::new(),
    )
    .await;
    let mut done2 = None;
    while let Some(ev) = rx2.recv().await {
        if let AgentEvent::Done { summary: s, .. } = ev {
            done2 = Some(s);
        }
    }
    assert_eq!(done2.as_deref(), Some("Plain prose turn 3."));
    assert_eq!(stubborn_llm.seen_messages.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn deliverable_nudge_complies_on_second_nudge_and_caps_at_two() {
    let mut tmp = TempDirGuard::new("deliverable_nudge_two");
    let (deps, audit, _artifacts) = setup_deps(&mut tmp);
    let persona = AgentPersona {
        tools: vec![
            "kb_search".into(),
            "make_docx".into(),
            "make_pptx".into(),
            "make_xlsx".into(),
        ],
        ..AgentPersona::default()
    };

    // 1. Mimic 11_docx_freeform: kb_search -> prose (ignores 1st nudge) -> prose -> make_docx on 2nd nudge.
    let llm = ScriptedLlm::from_responses(vec![
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_kb_p12".into(),
                name: "kb_search".into(),
                arguments: serde_json::json!({ "query": "Pump P-12 vibration", "limit": 5 }),
            }],
            model: "qwen2.5-7b-instruct".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: "Draft memo in prose instead of calling make_docx.".into(),
            tool_calls: Vec::new(),
            model: "qwen2.5-7b-instruct".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
        CompletionResponse {
            content: "Second prose response ignoring the first deliverable nudge.".into(),
            tool_calls: Vec::new(),
            model: "qwen2.5-7b-instruct".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_docx_second_nudge".into(),
                name: "make_docx".into(),
                arguments: serde_json::json!({
                    "filename": "p12_second_nudge_memo",
                    "title": "Pump P-12 Vibration Memo",
                    "sections": [{
                        "heading": "Thresholds",
                        "paragraphs": ["Warning 4.5 mm/s, critical 7.1 mm/s."]
                    }]
                }),
            }],
            model: "qwen2.5-7b-instruct".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: "Created p12_second_nudge_memo.docx after second nudge.".into(),
            tool_calls: Vec::new(),
            model: "qwen2.5-7b-instruct".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
    ]);

    let approvals = Arc::new(ApprovalHub::new());
    let approver = Arc::clone(&approvals);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let h = tokio::spawn(run_agent_loop(
        AgentRunConfig::new(
            persona.clone(),
            "Use kb_search for 'Pump P-12 vibration' and produce a Word memo using make_docx summarizing thresholds and findings.",
        ),
        llm.clone(),
        Arc::clone(&deps),
        approvals,
        Arc::new(SafetyAuditSink(Arc::clone(&audit))),
        tx,
        CancelSignal::new(),
    ));

    let mut approval_tools = Vec::new();
    let mut artifact_ids = Vec::new();
    let mut summary = None;
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::ApprovalRequired(req) => {
                approval_tools.push(req.tool.clone());
                approver.resolve(&req.id, true).unwrap();
            }
            AgentEvent::Artifact(art) => artifact_ids.push(art.id),
            AgentEvent::Done { summary: s, .. } => summary = Some(s),
            AgentEvent::Error { code, message } => panic!("unexpected error {code}: {message}"),
            _ => {}
        }
    }
    h.await.unwrap();

    assert_eq!(approval_tools, vec!["make_docx"]);
    assert_eq!(artifact_ids.len(), 1);
    assert!(artifact_ids[0].starts_with("art_docx_"));
    assert_eq!(
        summary.as_deref(),
        Some("Created p12_second_nudge_memo.docx after second nudge.")
    );
    {
        let seen = llm.seen_messages.lock().unwrap();
        assert_eq!(seen.len(), 5);
        assert!(seen[2]
            .last()
            .unwrap()
            .content
            .contains("instead of calling `make_docx`"));
        assert!(seen[3]
            .last()
            .unwrap()
            .content
            .contains("Final reminder (do not write prose):"));
    }

    // 2. Bounded 2-nudge cap also holds for make_pptx / make_xlsx when prose never complies.
    for (prompt, tool) in [
        ("Build a brief deck via make_pptx.", "make_pptx"),
        ("Create a spreadsheet using make_xlsx.", "make_xlsx"),
    ] {
        let stubborn = ScriptedLlm::from_responses(vec![
            CompletionResponse {
                content: "Initial prose.".into(),
                tool_calls: Vec::new(),
                model: "qwen2.5-7b-instruct".into(),
                finish_reason: Some("stop".into()),
                usage: None,
            },
            CompletionResponse {
                content: "Ignored first nudge.".into(),
                tool_calls: Vec::new(),
                model: "qwen2.5-7b-instruct".into(),
                finish_reason: Some("stop".into()),
                usage: None,
            },
            CompletionResponse {
                content: "Ignored second nudge.".into(),
                tool_calls: Vec::new(),
                model: "qwen2.5-7b-instruct".into(),
                finish_reason: Some("stop".into()),
                usage: None,
            },
            CompletionResponse {
                content: "Must never reach turn 4.".into(),
                tool_calls: Vec::new(),
                model: "qwen2.5-7b-instruct".into(),
                finish_reason: Some("stop".into()),
                usage: None,
            },
        ]);
        let (tx_cap, mut rx_cap) = mpsc::unbounded_channel();
        run_agent_loop(
            AgentRunConfig::new(persona.clone(), prompt),
            stubborn.clone(),
            Arc::clone(&deps),
            Arc::new(ApprovalHub::new()),
            Arc::new(SafetyAuditSink(Arc::clone(&audit))),
            tx_cap,
            CancelSignal::new(),
        )
        .await;
        let mut cap_done = None;
        while let Some(ev) = rx_cap.recv().await {
            if let AgentEvent::Done { summary: s, .. } = ev {
                cap_done = Some(s);
            }
        }
        assert_eq!(cap_done.as_deref(), Some("Ignored second nudge."));
        let cap_seen = stubborn.seen_messages.lock().unwrap();
        assert_eq!(cap_seen.len(), 3, "expected 2 nudges max for {tool}");
        assert!(cap_seen[1].last().unwrap().content.contains(tool));
        assert!(cap_seen[2]
            .last()
            .unwrap()
            .content
            .contains("Final reminder"));
    }
}

#[tokio::test]
async fn kb_search_nudge_prompts_once_when_explicitly_requested_tool_skipped() {
    let mut tmp = TempDirGuard::new("kb_nudge");
    let (deps, audit, _artifacts) = setup_deps(&mut tmp);
    deps.kb
        .ingest_text(&KbDocInput {
            title: "pump_p12_inspection_scan.png".into(),
            source_path: "industrial/pump_p12_inspection_scan.png".into(),
            text: "OCR observation: Seal weep requires_review.".into(),
            page: Some(1),
            requires_review: true,
        })
        .unwrap();
    let persona = AgentPersona {
        model_role: ModelRole::Vision,
        tools: vec!["kb_search".into(), "read_file".into()],
        ..AgentPersona::default()
    };
    let llm = ScriptedLlm::from_responses(vec![
        CompletionResponse {
            content: "EVIDENCE DATA not available in provided context.".into(),
            tool_calls: Vec::new(),
            model: "qwen2.5-vl-7b".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_kb_nudged".into(),
                name: "kb_search".into(),
                arguments: serde_json::json!({"query": "pump_p12_inspection_scan", "limit": 5}),
            }],
            model: "qwen2.5-vl-7b".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: "Confirmed requires_review is true on pump_p12_inspection_scan.png.".into(),
            tool_calls: Vec::new(),
            model: "qwen2.5-vl-7b".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
    ]);
    let (tx, mut rx) = mpsc::unbounded_channel();
    run_agent_loop(
        AgentRunConfig::new(
            persona,
            "Use kb_search for 'pump_p12_inspection_scan' and note requires_review.",
        ),
        llm.clone(),
        deps,
        Arc::new(ApprovalHub::new()),
        Arc::new(SafetyAuditSink(audit)),
        tx,
        CancelSignal::new(),
    )
    .await;

    let mut tools_seen = Vec::new();
    let mut summary = None;
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::ToolCall(tc) => tools_seen.push(tc.name),
            AgentEvent::Done { summary: s, .. } => summary = Some(s),
            AgentEvent::Error { code, message } => panic!("unexpected error {code}: {message}"),
            _ => {}
        }
    }
    assert_eq!(tools_seen, vec!["kb_search"]);
    assert!(summary.unwrap().contains("requires_review"));
    assert_eq!(llm.seen_messages.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn loop_recovers_after_failed_docx_schema_and_malformed_streamed_pptx_json() {
    let mut tmp = TempDirGuard::new("doc_recovery");
    let (deps, audit, _artifacts) = setup_deps(&mut tmp);
    let persona = AgentPersona {
        tools: vec!["kb_search".into(), "make_docx".into(), "make_pptx".into()],
        ..AgentPersona::default()
    };

    // 1. Malformed streamed tool JSON recovers via one retry, and make_pptx normalizes aliases.
    let llm_pptx = ScriptedLlm::from_steps(vec![
        ScriptStep::Fail(
            "invalid JSON arguments for tool 'make_pptx': EOF while parsing a string at line 1 column 387"
                .into(),
        ),
        ScriptStep::Respond(CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_pptx_ok".into(),
                name: "make_pptx".into(),
                arguments: serde_json::json!({
                    "title": "P-12 Supervisor Brief",
                    "slides": [{"heading": "Overview", "content": "Line A\nLine B", "image_path": ""}],
                    "sources": ["industrial/p12_sop.md"]
                }),
            }],
            model: "qwen2.5-7b-instruct".into(),
            finish_reason: Some("tool_calls".into()), usage: None,
        }),
        ScriptStep::Respond(CompletionResponse {
            content: "Created Supervisor Brief deck.".into(),
            tool_calls: Vec::new(),
            model: "qwen2.5-7b-instruct".into(),
            finish_reason: Some("stop".into()), usage: None,
        }),
    ]);

    let approvals = Arc::new(ApprovalHub::new());
    let approver = Arc::clone(&approvals);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let h = tokio::spawn(run_agent_loop(
        AgentRunConfig::new(persona.clone(), "Build a brief deck via make_pptx."),
        llm_pptx,
        Arc::clone(&deps),
        approvals,
        Arc::new(SafetyAuditSink(Arc::clone(&audit))),
        tx,
        CancelSignal::new(),
    ));
    let mut pptx_ids = Vec::new();
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::ApprovalRequired(req) => {
                approver.resolve(&req.id, true).unwrap();
            }
            AgentEvent::Artifact(art) => pptx_ids.push(art.id),
            AgentEvent::Error { code, message } => {
                panic!("unexpected pptx error {code}: {message}")
            }
            _ => {}
        }
    }
    h.await.unwrap();
    assert_eq!(pptx_ids.len(), 1);
    assert!(pptx_ids[0].starts_with("art_pptx_"));

    // 2. Failed make_docx call must NOT block deliverable_nudge if the model next emits prose.
    let llm_docx = ScriptedLlm::from_responses(vec![
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_docx_bad".into(),
                name: "make_docx".into(),
                arguments: serde_json::json!({ "title": "Broken", "sections": "not-an-array" }),
            }],
            model: "qwen2.5-7b-instruct".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: "### Memo draft in prose instead of calling make_docx.".into(),
            tool_calls: Vec::new(),
            model: "qwen2.5-7b-instruct".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_docx_fixed".into(),
                name: "make_docx".into(),
                arguments: serde_json::json!({
                    "filename": "p12_memo.docx",
                    "sections": [{"title": "Thresholds", "bullets": "Warning 4.5 mm/s"}]
                }),
            }],
            model: "qwen2.5-7b-instruct".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: "Generated p12_memo.docx.".into(),
            tool_calls: Vec::new(),
            model: "qwen2.5-7b-instruct".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
    ]);

    let approvals2 = Arc::new(ApprovalHub::new());
    let approver2 = Arc::clone(&approvals2);
    let (tx2, mut rx2) = mpsc::unbounded_channel();
    let h2 = tokio::spawn(run_agent_loop(
        AgentRunConfig::new(persona, "Produce a Word memo using make_docx."),
        llm_docx,
        Arc::clone(&deps),
        approvals2,
        Arc::new(SafetyAuditSink(Arc::clone(&audit))),
        tx2,
        CancelSignal::new(),
    ));
    let mut docx_ids = Vec::new();
    while let Some(ev) = rx2.recv().await {
        match ev {
            AgentEvent::ApprovalRequired(req) => {
                approver2.resolve(&req.id, true).unwrap();
            }
            AgentEvent::Artifact(art) => docx_ids.push(art.id),
            AgentEvent::Error { code, message } => {
                panic!("unexpected docx error {code}: {message}")
            }
            _ => {}
        }
    }
    h2.await.unwrap();
    assert_eq!(docx_ids.len(), 1);
    assert!(docx_ids[0].starts_with("art_docx_"));
}

#[test]
fn prompt_deliverable_tool_gating_omits_doc_tools_on_kb_queries() {
    let full_persona = AgentPersona {
        id: "analyst".into(),
        tools: vec![
            "kb_search".into(),
            "read_file".into(),
            "write_file".into(),
            "verify_calculation".into(),
            "make_xlsx".into(),
            "make_docx".into(),
            "make_pptx".into(),
        ],
        ..AgentPersona::default()
    };

    let names = |prompt: &str| -> Vec<String> {
        tool_definitions_for_prompt(&full_persona, prompt)
            .into_iter()
            .map(|t| t.function.name)
            .collect()
    };

    for non_doc_prompt in [
        "Search KB via kb_search for 'P-12 vibration' and list the warning and critical thresholds.",
        "Search the KB with kb_search for 'maintenance_report_p12' and summarize observations.",
        "Search the KB with kb_search for 'safety_thresholds bearing_temperature_c' and report exact numbers.",
        "Search the KB for 'pump memo' or 'vibration spreadsheet' or 'incident presentation' and summarize findings.",
        "Read 'old_report.docx' and summarize the vibration observations.",
        "Write a brief shift handover file 'shift_note.md' with write_file noting Pump P-12 stays tagged out pending seal inspection.",
        "Write a brief summary report to shift_note.md noting Pump P-12 stays tagged out.",
    ] {
        let offered = names(non_doc_prompt);
        assert!(
            !offered.iter().any(|n| n == "make_xlsx" || n == "make_docx" || n == "make_pptx"),
            "did not expect doc tools for '{non_doc_prompt}', got {offered:?}"
        );
        assert!(offered.iter().any(|n| n == "kb_search"));
    }

    let csv_to_report =
        names("Read sensor_log.csv and create a formal report summarizing P-12 anomalies.");
    assert!(csv_to_report.iter().any(|n| n == "make_xlsx"));
    assert!(csv_to_report.iter().any(|n| n == "make_docx"));
    assert!(csv_to_report.iter().any(|n| n == "make_pptx"));

    let xlsx_only = names("Create an Excel workbook comparing P-12 vibration values.");
    assert!(xlsx_only.iter().any(|n| n == "make_xlsx"));
    assert!(!xlsx_only
        .iter()
        .any(|n| n == "make_docx" || n == "make_pptx"));

    let need_xlsx_only = names("I need an Excel spreadsheet comparing P-12 vibration thresholds.");
    assert!(need_xlsx_only.iter().any(|n| n == "make_xlsx"));
    assert!(!need_xlsx_only
        .iter()
        .any(|n| n == "make_docx" || n == "make_pptx"));

    let docx_only = names(
        "Use kb_search for 'Pump P-12 vibration' and produce a Word memo using make_docx summarizing thresholds and findings.",
    );
    assert!(docx_only.iter().any(|n| n == "make_docx"));
    assert!(!docx_only
        .iter()
        .any(|n| n == "make_xlsx" || n == "make_pptx"));

    let pptx_only =
        names("Build a 2-slide PowerPoint brief using make_pptx for plant supervisors.");
    assert!(pptx_only.iter().any(|n| n == "make_pptx"));
    assert!(!pptx_only
        .iter()
        .any(|n| n == "make_docx" || n == "make_xlsx"));

    let generic_doc = names("Create a formal document summarizing P-12 anomalies.");
    assert!(generic_doc.iter().any(|n| n == "make_xlsx"));
    assert!(generic_doc.iter().any(|n| n == "make_docx"));
    assert!(generic_doc.iter().any(|n| n == "make_pptx"));
}

#[tokio::test]
async fn agent_loop_never_offers_or_approves_unrequested_doc_tool_on_01_p12_kb() {
    let mut tmp = TempDirGuard::new("01_p12_kb_no_doc_tool");
    let (deps, audit, _artifacts) = setup_deps(&mut tmp);
    let persona = AgentPersona {
        id: "analyst".into(),
        tools: vec![
            "kb_search".into(),
            "verify_calculation".into(),
            "make_xlsx".into(),
            "make_docx".into(),
            "make_pptx".into(),
        ],
        ..AgentPersona::default()
    };

    // Even if a stubborn model hallucinates make_xlsx alongside kb_search on 01_p12_kb,
    // make_xlsx is never offered in schemas/system prompt AND is rejected before ApprovalRequired.
    let llm = ScriptedLlm::from_responses(vec![
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![
                ToolCall {
                    id: "tc_kb".into(),
                    name: "kb_search".into(),
                    arguments: serde_json::json!({ "query": "P-12 vibration" }),
                },
                ToolCall {
                    id: "tc_unexpected_xlsx".into(),
                    name: "make_xlsx".into(),
                    arguments: serde_json::json!({
                        "sheet_name": "P12",
                        "headers": ["Metric", "Value"],
                        "rows": [["Warning", 4.5]]
                    }),
                },
            ],
            model: "qwen2.5-coder-7b".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: "Pump P-12 warning threshold is 4.5 mm/s and critical is 7.1 mm/s.".into(),
            tool_calls: Vec::new(),
            model: "qwen2.5-coder-7b".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
    ]);

    let approvals = Arc::new(ApprovalHub::new());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let h = tokio::spawn(run_agent_loop(
        AgentRunConfig::new(
            persona,
            "Search KB via kb_search for 'P-12 vibration' and list the warning and critical thresholds.",
        ),
        llm.clone(),
        deps,
        approvals,
        Arc::new(SafetyAuditSink(audit)),
        tx,
        CancelSignal::new(),
    ));

    let mut approval_cards = 0usize;
    let mut done_summary = None;
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::ApprovalRequired(_) => approval_cards += 1,
            AgentEvent::Done { summary, .. } => done_summary = Some(summary),
            AgentEvent::Error { code, message } => panic!("unexpected error {code}: {message}"),
            _ => {}
        }
    }
    h.await.unwrap();

    assert_eq!(
        approval_cards, 0,
        "01_p12_kb must never emit an approval card"
    );
    assert!(done_summary
        .as_deref()
        .is_some_and(|s| s.contains("4.5 mm/s")));
    let seen_tools = llm.seen_tools.lock().unwrap();
    assert!(!seen_tools.is_empty());
    for step_tools in seen_tools.iter() {
        assert!(!step_tools
            .iter()
            .any(|t| t == "make_xlsx" || t == "make_docx" || t == "make_pptx"));
    }
    let sys_prompt = &llm.seen_messages.lock().unwrap()[0][0].content;
    assert!(!sys_prompt.contains("make_xlsx"));
    assert!(!sys_prompt.contains("make_docx"));
    assert!(!sys_prompt.contains("make_pptx"));
}

#[tokio::test]
async fn approval_hub_cleans_up_pending_if_audit_fails_at_approval_request() {
    struct FailAtApprovalAudit;
    impl AgentAuditSink for FailAtApprovalAudit {
        fn record_event(&self, payload: serde_json::Value) -> Result<u64> {
            if payload.get("kind").and_then(|v| v.as_str()) == Some("agent_approval_requested") {
                Err(SovereignError::PolicyDenied(
                    "simulated audit failure at approval checkpoint".into(),
                ))
            } else {
                Ok(1)
            }
        }
    }

    let mut tmp = TempDirGuard::new("approval_cleanup_on_audit_err");
    let (deps, _, _) = setup_deps(&mut tmp);
    let llm = ScriptedLlm::from_responses(vec![CompletionResponse {
        content: String::new(),
        tool_calls: vec![ToolCall {
            id: "tc_write".into(),
            name: "write_file".into(),
            arguments: serde_json::json!({
                "path": "never.txt",
                "content": "hello"
            }),
        }],
        model: "mock-coder".into(),
        finish_reason: Some("tool_calls".into()),
        usage: None,
    }]);

    let approvals = Arc::new(ApprovalHub::new());
    let (tx, mut rx) = mpsc::unbounded_channel();
    run_agent_loop(
        AgentRunConfig::new(AgentPersona::default(), "Write never.txt using write_file"),
        llm,
        deps,
        Arc::clone(&approvals),
        Arc::new(FailAtApprovalAudit),
        tx,
        CancelSignal::new(),
    )
    .await;

    let mut saw_error = false;
    while let Some(ev) = rx.recv().await {
        if let AgentEvent::Error { code, .. } = ev {
            assert_eq!(code, "audit_unavailable");
            saw_error = true;
        }
    }
    assert!(saw_error);
    assert_eq!(
        approvals.pending_count(),
        0,
        "pending approval must be cleaned up on audit failure"
    );
    assert!(approvals.list_pending().is_empty());
}

#[tokio::test]
async fn run_sandbox_cleans_up_scratch_dir_on_staging_failure() {
    let mut tmp = TempDirGuard::new("sbx_stage_fail");
    let (deps, audit, _) = setup_deps(&mut tmp);

    let (cmd, args_vec) = if cfg!(windows) {
        ("cmd.exe", vec!["/C", "echo", "should_not_run"])
    } else {
        ("sh", vec!["-c", "echo should_not_run"])
    };

    let llm = ScriptedLlm::from_responses(vec![
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_stage_fail".into(),
                name: "run_sandbox".into(),
                arguments: serde_json::json!({
                    "cmd": cmd,
                    "args": args_vec,
                    "inputs": ["missing_staging_file.csv"],
                    "timeout_ms": 5000
                }),
            }],
            model: "mock-coder".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: "staging failed".into(),
            tool_calls: Vec::new(),
            model: "mock-coder".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
    ]);

    let approvals = Arc::new(ApprovalHub::new());
    let approver = Arc::clone(&approvals);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let h = tokio::spawn(run_agent_loop(
        AgentRunConfig::new(
            AgentPersona::default(),
            "Attempt sandbox with missing input",
        ),
        llm.clone(),
        Arc::clone(&deps),
        approvals,
        Arc::new(SafetyAuditSink(Arc::clone(&audit))),
        tx,
        CancelSignal::new(),
    ));

    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::ApprovalRequired(req) => {
                approver.resolve(&req.id, true).unwrap();
            }
            AgentEvent::Error { code, message } => panic!("unexpected error {code}: {message}"),
            _ => {}
        }
    }
    h.await.unwrap();

    if deps.sandbox_root.exists() {
        assert_eq!(
            fs::read_dir(&deps.sandbox_root).unwrap().count(),
            0,
            "sandbox scratch dir leaked after staging failure"
        );
    }

    let msgs = llm.seen_messages.lock().unwrap();
    let reply = msgs[1].iter().find(|m| m.tool_call_id.is_some()).unwrap();
    assert!(
        reply.content.contains(r#""ok":false"#),
        "expected tool failure reply, got: {}",
        reply.content
    );
}

#[tokio::test]
async fn verify_calculation_rejects_oversized_csv_file_over_10_mib() {
    let mut tmp = TempDirGuard::new("calc_oversized");
    let (deps, audit, _) = setup_deps(&mut tmp);

    let mut oversized = vec![b'a'; sovereign_safety::MAX_CSV_BYTES - 1];
    oversized.extend_from_slice("étail".as_bytes());
    fs::write(deps.workspace_root.join("huge.csv"), oversized).unwrap();

    let llm = ScriptedLlm::from_responses(vec![
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_huge_csv".into(),
                name: "verify_calculation".into(),
                arguments: serde_json::json!({
                    "csv_path": "huge.csv",
                    "source_hash": "00",
                    "unit": "mm/s",
                    "expected_count": 1,
                    "expected_sum_squares": 1.0,
                    "expected_mean_square": 1.0,
                    "expected_rms": 1.0,
                    "expected_rounded_rms": 1.0,
                    "warning_threshold": 4.5,
                    "critical_threshold": 7.1,
                    "warning_rows": [],
                    "critical_rows": []
                }),
            }],
            model: "mock-coder".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: "csv too large".into(),
            tool_calls: Vec::new(),
            model: "mock-coder".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
    ]);

    let approvals = Arc::new(ApprovalHub::new());
    let approver = Arc::clone(&approvals);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let h = tokio::spawn(run_agent_loop(
        AgentRunConfig::new(AgentPersona::default(), "Verify oversized CSV file"),
        llm.clone(),
        deps,
        approvals,
        Arc::new(SafetyAuditSink(Arc::clone(&audit))),
        tx,
        CancelSignal::new(),
    ));

    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::ApprovalRequired(req) => {
                approver.resolve(&req.id, true).unwrap();
            }
            AgentEvent::Error { code, message } => panic!("unexpected error {code}: {message}"),
            _ => {}
        }
    }
    h.await.unwrap();

    let msgs = llm.seen_messages.lock().unwrap();
    let reply = msgs[1].iter().find(|m| m.tool_call_id.is_some()).unwrap();
    assert!(
        reply.content.contains(r#""ok":false"#) && reply.content.contains("byte limit"),
        "expected size limit error rather than UTF-8 error, got: {}",
        reply.content
    );
}

#[tokio::test]
async fn legacy_write_file_flags_exists_and_refuses_silent_overwrite() {
    let mut tmp = TempDirGuard::new("write_no_overwrite");
    let (deps, audit, _) = setup_deps(&mut tmp);
    let target = deps.workspace_root.join("notes.md");
    fs::write(&target, b"ORIGINAL_DATA").unwrap();

    let llm = ScriptedLlm::from_responses(vec![
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_overwrite".into(),
                name: "write_file".into(),
                arguments: serde_json::json!({
                    "path": "notes.md",
                    "content": "WIPED"
                }),
            }],
            model: "mock".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: "could not overwrite existing file".into(),
            tool_calls: Vec::new(),
            model: "mock".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
    ]);

    let approvals = Arc::new(ApprovalHub::new());
    let approver = Arc::clone(&approvals);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let h = tokio::spawn(run_agent_loop(
        AgentRunConfig::new(AgentPersona::default(), "Write notes.md"),
        llm.clone(),
        deps,
        approvals,
        Arc::new(SafetyAuditSink(Arc::clone(&audit))),
        tx,
        CancelSignal::new(),
    ));

    let mut saw_exists = false;
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::ApprovalRequired(req) => {
                saw_exists = req.args.get("exists") == Some(&serde_json::json!(true));
                approver.resolve(&req.id, true).unwrap();
            }
            AgentEvent::Error { code, message } => panic!("unexpected error {code}: {message}"),
            _ => {}
        }
    }
    h.await.unwrap();

    assert!(saw_exists, "ApprovalRequest must include exists: true");
    assert_eq!(fs::read_to_string(&target).unwrap(), "ORIGINAL_DATA");
    let msgs = llm.seen_messages.lock().unwrap();
    let reply = msgs[1].iter().find(|m| m.tool_call_id.is_some()).unwrap();
    assert!(
        reply.content.contains(r#""ok":false"#)
            && reply.content.to_ascii_lowercase().contains("exists"),
        "expected exists refusal, got: {}",
        reply.content
    );
}
