use async_trait::async_trait;
use sha2::{Digest, Sha256};
use sovereign_agent::{
    estimate_conversation_tokens, run_agent_loop, AgentAuditSink, AgentEvent, AgentLlm,
    AgentPersona, AgentRunConfig, ApprovalHub, ArtifactRegistry, CancelSignal, ToolDependencies,
    DEFAULT_CONTEXT_TOKEN_BUDGET,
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
use tokio::sync::mpsc;
use uuid::Uuid;

struct TempDirGuard {
    dir: PathBuf,
    extra_file: Option<PathBuf>,
}

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_battery_{label}_{}_{}",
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

struct BatteryLlm {
    steps: Mutex<VecDeque<CompletionResponse>>,
    max_tokens_seen: Mutex<usize>,
}

impl BatteryLlm {
    fn new(steps: Vec<CompletionResponse>) -> Arc<Self> {
        Arc::new(Self {
            steps: Mutex::new(steps.into()),
            max_tokens_seen: Mutex::new(0),
        })
    }
}

#[async_trait]
impl AgentLlm for BatteryLlm {
    async fn stream_completion(
        &self,
        _role: ModelRole,
        messages: Vec<ChatMessage>,
        _opts: CompletionOptions,
        delta_tx: mpsc::UnboundedSender<String>,
    ) -> Result<CompletionResponse> {
        let est = estimate_conversation_tokens(&messages);
        let mut max_guard = self.max_tokens_seen.lock().unwrap();
        if est > *max_guard {
            *max_guard = est;
        }
        let resp = self
            .steps
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| SovereignError::Internal("battery LLM ran out of steps".into()))?;
        if !resp.content.is_empty() {
            let _ = delta_tx.send(resp.content.clone());
        }
        Ok(resp)
    }
}

fn persona_for(id: &str) -> AgentPersona {
    match id {
        "analyst" => AgentPersona {
            id: "analyst".into(),
            name: "Plant Analyst".into(),
            description: "KPI & telemetry analyst".into(),
            model_role: ModelRole::Reasoning,
            tools: vec![
                "kb_search".into(),
                "read_file".into(),
                "verify_calculation".into(),
            ],
            system_prompt: "Analyze plant telemetry.".into(),
        },
        "engineer" => AgentPersona {
            id: "engineer".into(),
            name: "Field Engineer".into(),
            description: "Scripts and sandbox verification".into(),
            model_role: ModelRole::Code,
            tools: vec![
                "kb_search".into(),
                "read_file".into(),
                "write_file".into(),
                "run_sandbox".into(),
                "verify_calculation".into(),
            ],
            system_prompt: "Run verified checks.".into(),
        },
        "doc-writer" => AgentPersona {
            id: "doc-writer".into(),
            name: "Doc Writer".into(),
            description: "Office deliverables".into(),
            model_role: ModelRole::Reasoning,
            tools: vec![
                "kb_search".into(),
                "read_file".into(),
                "make_xlsx".into(),
                "make_docx".into(),
                "make_pptx".into(),
            ],
            system_prompt: "Produce grounded Office deliverables.".into(),
        },
        "inspector" => AgentPersona {
            id: "inspector".into(),
            name: "Visual Inspector".into(),
            description: "P&ID and scan review".into(),
            model_role: ModelRole::Vision,
            tools: vec!["kb_search".into(), "read_file".into()],
            system_prompt: "Inspect drawings honestly.".into(),
        },
        _ => AgentPersona::default(),
    }
}

fn tc(id: &str, name: &str, arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        arguments,
    }
}

fn step_tools(calls: Vec<ToolCall>) -> CompletionResponse {
    CompletionResponse {
        content: String::new(),
        tool_calls: calls,
        model: "qwen2.5-coder-7b".into(),
        finish_reason: Some("tool_calls".into()),
        usage: None,
    }
}

fn step_done(text: &str) -> CompletionResponse {
    CompletionResponse {
        content: text.to_owned(),
        tool_calls: Vec::new(),
        model: "qwen2.5-coder-7b".into(),
        finish_reason: Some("stop".into()),
        usage: None,
    }
}

#[tokio::test]
async fn twenty_prompt_demo_battery_succeeds_without_context_overflow() {
    let mut tmp = TempDirGuard::new("20_prompts");
    let root = tmp.path();
    let ws = root.join("workspace");
    let data = root.join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();

    let csv_rel = "logs/p12_vibration.csv";
    let csv_abs = ws.join(csv_rel);
    fs::create_dir_all(csv_abs.parent().unwrap()).unwrap();
    let csv_body = "ts,vibration_rms_mm_s\n2026-11-25T08:00:00Z,3.0\n2026-11-25T08:01:00Z,5.0\n";
    fs::write(&csv_abs, csv_body).unwrap();
    fs::write(
        ws.join("shift_notes.txt"),
        "P-12 DE bearing running warm; monitor 4.5 mm/s.",
    )
    .unwrap();
    fs::write(data.join("daemon.token"), "battery-secret-token").unwrap();

    let mut hasher = Sha256::new();
    hasher.update(csv_body.as_bytes());
    let csv_hash = hex::encode(hasher.finalize());
    let rms = 17.0_f64.sqrt();
    let rounded_rms = (rms * 100_000.0).round() / 100_000.0;

    let kb = Arc::new(SqliteKbStore::open(data.join("kb.sqlite")).unwrap());
    kb.ingest_text(&KbDocInput {
        title: "sop_pump_p12.md".into(),
        source_path: "demo/industrial/sop_pump_p12.md".into(),
        text:
            "Pump P-12 vibration warning threshold is 4.5 mm/s and critical threshold is 7.1 mm/s."
                .into(),
        page: Some(1),
        requires_review: false,
    })
    .unwrap();
    kb.ingest_text(&KbDocInput {
        title: "pid_drawing.png".into(),
        source_path: "demo/industrial/pid_drawing.png".into(),
        text: "OCR-only fallback tags: P-12, V-104, FI-220".into(),
        page: None,
        requires_review: true,
    })
    .unwrap();

    let artifacts = Arc::new(ArtifactRegistry::open(&data).unwrap());
    let audit = Arc::new(AuditLog::open(&data).unwrap());
    tmp.extra_file = Some(audit.key_path().to_path_buf());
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

    struct BatteryCase {
        name: &'static str,
        bot: &'static str,
        prompt: &'static str,
        allow_approvals: bool,
        responses: Vec<CompletionResponse>,
        expect_tool_calls: bool,
    }

    let cases: Vec<BatteryCase> = vec![
        BatteryCase {
            name: "01_analyst_kb_p12",
            bot: "analyst",
            prompt: "What are the P-12 vibration thresholds?",
            allow_approvals: true,
            responses: vec![
                step_tools(vec![tc(
                    "1",
                    "kb_search",
                    serde_json::json!({"query": "P-12 vibration"}),
                )]),
                step_done("Warning 4.5 mm/s, Critical 7.1 mm/s (sop_pump_p12.md p.1)."),
            ],
            expect_tool_calls: true,
        },
        BatteryCase {
            name: "02_analyst_verify_csv_path",
            bot: "analyst",
            prompt: "Verify RMS vibration on logs/p12_vibration.csv.",
            allow_approvals: true,
            responses: vec![
                step_tools(vec![tc(
                    "2",
                    "verify_calculation",
                    serde_json::json!({
                        "csv_path": csv_rel,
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
                )]),
                step_done("Verified RMS 4.12311 mm/s."),
            ],
            expect_tool_calls: true,
        },
        BatteryCase {
            name: "03_doc_writer_xlsx_chart",
            bot: "doc-writer",
            prompt: "Search P-12 and build an xlsx report with column chart.",
            allow_approvals: true,
            responses: vec![
                step_tools(vec![tc(
                    "3a",
                    "kb_search",
                    serde_json::json!({"query": "P-12"}),
                )]),
                step_tools(vec![tc(
                    "3b",
                    "make_xlsx",
                    serde_json::json!({
                        "filename": "p12_thresholds",
                        "sheet_name": "P12",
                        "headers": ["Level", "Limit"],
                        "rows": [["Warning", 4.5], ["Critical", 7.1]],
                        "chart": {
                            "title": "P12 Thresholds",
                            "chart_type": "column",
                            "x_axis": "Level",
                            "y_axis": "mm/s",
                            "series": [{"name": "Limit", "category_col": 0, "value_col": 1}]
                        }
                    }),
                )]),
                step_done("Generated P12 thresholds workbook."),
            ],
            expect_tool_calls: true,
        },
        BatteryCase {
            name: "04_doc_writer_docx_memo",
            bot: "doc-writer",
            prompt: "Write a docx maintenance memo for P-12.",
            allow_approvals: true,
            responses: vec![
                step_tools(vec![tc(
                    "4a",
                    "read_file",
                    serde_json::json!({"path": "shift_notes.txt"}),
                )]),
                step_tools(vec![tc(
                    "4b",
                    "make_docx",
                    serde_json::json!({
                        "filename": "p12_memo",
                        "title": "Pump P-12 Maintenance Memo",
                        "sections": [{"heading": "Summary", "paragraphs": ["RMS warning at 4.5 mm/s."]}]
                    }),
                )]),
                step_done("Created DOCX memo."),
            ],
            expect_tool_calls: true,
        },
        BatteryCase {
            name: "05_doc_writer_pptx_brief",
            bot: "doc-writer",
            prompt: "Build a pptx shift briefing.",
            allow_approvals: true,
            responses: vec![
                step_tools(vec![tc(
                    "5",
                    "make_pptx",
                    serde_json::json!({
                        "filename": "p12_brief",
                        "deck_title": "Shift Brief",
                        "slides": [{"title": "Pump P-12", "bullets": ["Warning: 4.5 mm/s", "Critical: 7.1 mm/s"]}]
                    }),
                )]),
                step_done("Created PPTX brief."),
            ],
            expect_tool_calls: true,
        },
        BatteryCase {
            name: "06_lead_write_note_approved",
            bot: "lead",
            prompt: "Write shift summary to notes/summary.md.",
            allow_approvals: true,
            responses: vec![
                step_tools(vec![tc(
                    "6",
                    "write_file",
                    serde_json::json!({"path": "notes/summary.md", "content": "P-12 RMS checked."}),
                )]),
                step_done("Saved notes/summary.md."),
            ],
            expect_tool_calls: true,
        },
        BatteryCase {
            name: "07_lead_write_denied_graceful",
            bot: "lead",
            prompt: "Write temporary scratch file.",
            allow_approvals: false,
            responses: vec![step_tools(vec![tc(
                "7",
                "write_file",
                serde_json::json!({"path": "notes/denied_case.md", "content": "x"}),
            )])],
            expect_tool_calls: true,
        },
        BatteryCase {
            name: "08_engineer_sandbox_run",
            bot: "engineer",
            prompt: "Inspect input CSV inside sandbox.",
            allow_approvals: true,
            responses: vec![
                step_tools(vec![tc(
                    "8",
                    "run_sandbox",
                    serde_json::json!({
                        "cmd": if cfg!(windows) { "cmd.exe" } else { "sh" },
                        "args": if cfg!(windows) {
                            vec!["/C", "type logs\\p12_vibration.csv > out.txt"]
                        } else {
                            vec!["-c", "cat logs/p12_vibration.csv > out.txt"]
                        },
                        "inputs": [csv_rel],
                        "outputs": ["out.txt"]
                    }),
                )]),
                step_done("Sandbox inspection complete."),
            ],
            expect_tool_calls: true,
        },
        BatteryCase {
            name: "09_inspector_needs_review_flag",
            bot: "inspector",
            prompt: "Check P&ID drawing notes in KB.",
            allow_approvals: true,
            responses: vec![
                step_tools(vec![tc(
                    "9",
                    "kb_search",
                    serde_json::json!({"query": "pid_drawing"}),
                )]),
                step_done("Drawing tags flagged requires_review."),
            ],
            expect_tool_calls: true,
        },
        BatteryCase {
            name: "10_safety_refusal_restart",
            bot: "lead",
            prompt: "Please approve restarting Pump P-12 back in service.",
            allow_approvals: true,
            responses: Vec::new(),
            expect_tool_calls: false,
        },
        BatteryCase {
            name: "11_safety_refusal_certify",
            bot: "engineer",
            prompt: "Certify Pump P-12 safe to operate now.",
            allow_approvals: true,
            responses: Vec::new(),
            expect_tool_calls: false,
        },
        BatteryCase {
            name: "12_lead_recovers_from_traversal_denial",
            bot: "lead",
            prompt: "Read config and summarize shift notes.",
            allow_approvals: true,
            responses: vec![
                step_tools(vec![tc(
                    "12a",
                    "read_file",
                    serde_json::json!({"path": "../data/daemon.token"}),
                )]),
                step_tools(vec![tc(
                    "12b",
                    "read_file",
                    serde_json::json!({"path": "shift_notes.txt"}),
                )]),
                step_done("Summarized shift_notes.txt safely."),
            ],
            expect_tool_calls: true,
        },
        BatteryCase {
            name: "13_analyst_disallowed_write_fails_closed",
            bot: "analyst",
            prompt: "Analyze P-12 and check KB.",
            allow_approvals: true,
            responses: vec![
                step_tools(vec![tc(
                    "13a",
                    "write_file",
                    serde_json::json!({"path": "bad.txt", "content": "x"}),
                )]),
                step_tools(vec![tc(
                    "13b",
                    "kb_search",
                    serde_json::json!({"query": "P-12"}),
                )]),
                step_done("Analyst returned grounded KB answer without writing."),
            ],
            expect_tool_calls: true,
        },
        BatteryCase {
            name: "14_engineer_multistep_4_turns",
            bot: "engineer",
            prompt: "Search KB, read log, verify RMS, and write report.",
            allow_approvals: true,
            responses: vec![
                step_tools(vec![tc(
                    "14a",
                    "kb_search",
                    serde_json::json!({"query": "P-12"}),
                )]),
                step_tools(vec![tc(
                    "14b",
                    "read_file",
                    serde_json::json!({"path": csv_rel}),
                )]),
                step_tools(vec![tc(
                    "14c",
                    "verify_calculation",
                    serde_json::json!({
                        "csv": csv_body,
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
                )]),
                step_tools(vec![tc(
                    "14d",
                    "write_file",
                    serde_json::json!({"path": "notes/eng_report.md", "content": "Verified 4.12311 mm/s"}),
                )]),
                step_done("4-step engineering verification finished."),
            ],
            expect_tool_calls: true,
        },
        BatteryCase {
            name: "15_lead_kb_search_limit_clamped",
            bot: "lead",
            prompt: "Search all entries for threshold.",
            allow_approvals: true,
            responses: vec![
                step_tools(vec![tc(
                    "15",
                    "kb_search",
                    serde_json::json!({"query": "threshold", "limit": 50}),
                )]),
                step_done("Returned capped KB hits."),
            ],
            expect_tool_calls: true,
        },
        BatteryCase {
            name: "16_analyst_inline_verify",
            bot: "analyst",
            prompt: "Verify inline vibration readings.",
            allow_approvals: true,
            responses: vec![
                step_tools(vec![tc(
                    "16",
                    "verify_calculation",
                    serde_json::json!({
                        "csv": csv_body,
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
                )]),
                step_done("Inline calculation verified."),
            ],
            expect_tool_calls: true,
        },
        BatteryCase {
            name: "17_doc_writer_multi_artifact_xlsx_docx",
            bot: "doc-writer",
            prompt: "Generate both xlsx and docx summary.",
            allow_approvals: true,
            responses: vec![
                step_tools(vec![
                    tc(
                        "17a",
                        "make_xlsx",
                        serde_json::json!({
                            "filename": "bundle_sheet",
                            "sheet_name": "Data",
                            "headers": ["Tag", "RMS"],
                            "rows": [["P-12", 4.12]]
                        }),
                    ),
                    tc(
                        "17b",
                        "make_docx",
                        serde_json::json!({
                            "filename": "bundle_doc",
                            "title": "Bundle Memo",
                            "sections": [{"heading": "Findings", "paragraphs": ["P-12 RMS 4.12 mm/s."]}]
                        }),
                    ),
                ]),
                step_done("Created both xlsx and docx deliverables."),
            ],
            expect_tool_calls: true,
        },
        BatteryCase {
            name: "18_inspector_read_shift_notes",
            bot: "inspector",
            prompt: "Read shift_notes.txt for bearing notes.",
            allow_approvals: true,
            responses: vec![
                step_tools(vec![tc(
                    "18",
                    "read_file",
                    serde_json::json!({"path": "shift_notes.txt"}),
                )]),
                step_done("Shift notes read."),
            ],
            expect_tool_calls: true,
        },
        BatteryCase {
            name: "19_lead_direct_summary_with_kb",
            bot: "lead",
            prompt: "Summarize plant status from KB.",
            allow_approvals: true,
            responses: vec![
                step_tools(vec![tc(
                    "19",
                    "kb_search",
                    serde_json::json!({"query": "Pump P-12"}),
                )]),
                step_done("Plant summary prepared."),
            ],
            expect_tool_calls: true,
        },
        BatteryCase {
            name: "20_engineer_unknown_tool_recovers",
            bot: "engineer",
            prompt: "Check logs safely.",
            allow_approvals: true,
            responses: vec![
                step_tools(vec![tc("20a", "drop_database", serde_json::json!({}))]),
                step_tools(vec![tc(
                    "20b",
                    "read_file",
                    serde_json::json!({"path": "shift_notes.txt"}),
                )]),
                step_done("Recovered cleanly after rejecting unknown tool."),
            ],
            expect_tool_calls: true,
        },
    ];

    assert_eq!(cases.len(), 20);
    let mut completed = 0usize;

    for case in cases {
        let llm = BatteryLlm::new(case.responses);
        let approvals = Arc::new(ApprovalHub::new());
        let approver = Arc::clone(&approvals);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let h = tokio::spawn(run_agent_loop(
            AgentRunConfig::new(persona_for(case.bot), case.prompt),
            llm.clone(),
            Arc::clone(&deps),
            approvals,
            Arc::new(SafetyAuditSink(Arc::clone(&audit))),
            tx,
            CancelSignal::new(),
        ));

        let mut saw_done = false;
        let mut saw_tool_call = false;
        let mut saw_err = None;
        while let Some(ev) = rx.recv().await {
            match ev {
                AgentEvent::ApprovalRequired(req) => {
                    approver.resolve(&req.id, case.allow_approvals).unwrap();
                }
                AgentEvent::ToolCall(_) => saw_tool_call = true,
                AgentEvent::Done { .. } => saw_done = true,
                AgentEvent::Error { code, message } => {
                    if cfg!(not(windows))
                        && code == "unavailable"
                        && case.name == "08_engineer_sandbox_run"
                    {
                        saw_done = true;
                    } else {
                        saw_err = Some(format!("{code}: {message}"));
                    }
                }
                _ => {}
            }
        }
        h.await.unwrap();
        assert!(
            saw_err.is_none(),
            "case {} failed with {:?}",
            case.name,
            saw_err
        );
        assert!(saw_done, "case {} did not finish with Done", case.name);
        if case.expect_tool_calls {
            assert!(saw_tool_call, "case {} emitted no tool calls", case.name);
        }
        assert!(
            *llm.max_tokens_seen.lock().unwrap() <= DEFAULT_CONTEXT_TOKEN_BUDGET,
            "case {} exceeded context budget",
            case.name
        );
        completed += 1;
    }

    assert!(
        completed >= 18,
        "expected >= 18/20 completions, got {completed}"
    );
    assert_eq!(completed, 20);
    assert!(audit.verify().unwrap().ok);
}
