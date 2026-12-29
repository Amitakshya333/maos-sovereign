//! Team room: coworker roster, thread tabs, message history, live SSE runs,
//! steering notes, inline non-strict approval cards, and details aside (Order 04).

use super::super::canvas::{Canvas, Ink};
use super::super::chrome;
use super::super::face::{self, Pose};
use super::super::kit;
use super::super::msg::{self, CoreFx, Key, Room, Tone};
use super::super::net::Ctx;
use super::super::rows::{self, AskKind, Mate, ThreadRow};
use super::super::state::DeskState;
use super::super::text;
use crate::cli_output::{sanitize_multiline_text, sanitize_terminal_text};
use crate::daemon_client::reconnect::{ReconnectPolicy, SupervisedUpdate};
use crate::daemon_client::ring::{RingStartRunRequest, RingStreamFrameEvent};
use crate::tui::shell::approval_card::ApprovalTier;
use serde_json::Value;
use sovereign_agent::ring::{AutoApprove, RunMode};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tokio::sync::{mpsc, watch};

const MAX_WATCHERS: usize = 4;
const MAX_STEER_CHARS: usize = 500;
const DAY_SECS: i64 = 86_400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanStep {
    pub id: String,
    pub title: String,
    pub agent: Option<String>,
    pub status: String,
    pub tier: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegationItem {
    pub who: String,
    pub note: String,
    pub status: String,
    pub summary: String,
    pub findings: Vec<String>,
    pub error_msg: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteerNote {
    pub text: String,
    pub applied: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunEntry {
    pub run_id: String,
    pub turn_index: u64,
    pub prompt: String,
    pub status: String,
    pub summary: String,
    pub live_line: Option<String>,
    pub started_at: u64,
    pub draft_buf: String,
    pub shown_chars: usize,
    pub plan: Vec<PlanStep>,
    pub delegations: Vec<DelegationItem>,
    pub artifacts: Vec<String>,
    pub duration_secs: Option<u64>,
    pub undoable: usize,
    pub details_loaded: bool,
    pub approval_note: Option<String>,
    pub approval_id: Option<String>,
    pub steer_notes: Vec<SteerNote>,
    pub last_seq: Option<i64>,
}

impl RunEntry {
    pub fn is_live(&self) -> bool {
        matches!(
            self.status.as_str(),
            "running" | "queued" | "pending" | "waiting_approval" | "planning"
        )
    }

    pub fn is_steerable(&self) -> bool {
        matches!(self.status.as_str(), "running" | "waiting_approval")
    }

    pub fn target_answer(&self) -> &str {
        if !self.draft_buf.is_empty() {
            &self.draft_buf
        } else {
            &self.summary
        }
    }

    pub fn advance_reveal(&mut self, dt_secs: f64, still: bool) {
        let total = self.target_answer().chars().count();
        if still {
            self.shown_chars = total;
            return;
        }
        if self.shown_chars >= total {
            return;
        }
        let lag = total - self.shown_chars;
        let rate = if lag > 400 { 220.0 } else { 75.0 };
        let step = (dt_secs * rate).max(1.0) as usize;
        self.shown_chars = (self.shown_chars + step).min(total);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ThreadData {
    pub thread_id: String,
    pub runs: Vec<RunEntry>,
    pub files: Vec<(String, String)>,
    pub loading: bool,
    pub details_requested: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryStats {
    pub coworker_chars: usize,
    pub coworker_cap: usize,
}

#[derive(Debug, Default)]
pub struct State {
    pub selected_thread: HashMap<String, Option<String>>,
    pub threads: HashMap<String, ThreadData>,
    pub watchers: HashMap<String, watch::Sender<bool>>,
    pub watcher_order: Vec<String>,
    pub pending_starts: Vec<(String, String)>,
    pub roster_scroll: usize,
    pub memory: HashMap<String, MemoryStats>,
    pub expanded: HashSet<String>,
    pub narrow_details: bool,
    pub now_unix: i64,
    pub last_draw_now: f64,
}

impl State {
    pub fn refresh_clock(&mut self) {
        self.now_unix = chrono::Local::now().timestamp();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    Talk(String),
    PickThread(Option<String>),
    FillStarter(String),
    ToggleExpand(String),
    TryAgain(String),
    ContinueRun(String),
    UndoRun(String),
    OpenFiles,
    OpenAskInbox(String),
}

#[derive(Debug, Clone)]
pub enum Fx {
    LoadThread {
        thread_id: String,
    },
    LoadRun {
        thread_id: String,
        run_id: String,
    },
    LoadThreadFiles {
        thread_id: String,
    },
    LoadMemory {
        bot_id: String,
    },
    StartRun {
        who: String,
        thread_id: Option<String>,
        prompt: String,
        req: RingStartRunRequest,
    },
    SteerRun {
        thread_id: String,
        run_id: String,
        note: String,
    },
    ResumeRun {
        thread_id: String,
        run_id: String,
    },
    UndoRun {
        run_id: String,
    },
    WatchRun {
        thread_id: String,
        run_id: String,
        after: Option<i64>,
        cancel: watch::Receiver<bool>,
    },
}

#[derive(Debug, Clone)]
pub enum Msg {
    ThreadLoaded {
        thread_id: String,
        value: Value,
    },
    RunLoaded {
        thread_id: String,
        run_id: String,
        value: Value,
    },
    ThreadFilesLoaded {
        thread_id: String,
        files: Vec<Value>,
    },
    MemoryLoaded {
        bot_id: String,
        stats: Option<MemoryStats>,
    },
    StartOk {
        who: String,
        prompt: String,
        thread_id: Option<String>,
        run_id: String,
    },
    StartFailed {
        who: String,
        prompt: String,
        error: String,
    },
    SteerFailed {
        thread_id: String,
        run_id: String,
        note: String,
        error: String,
    },
    StreamUpdate {
        thread_id: String,
        run_id: String,
        update: SupervisedUpdate<RingStreamFrameEvent>,
    },
    StreamEnded {
        thread_id: String,
        run_id: String,
    },
    UndoFinished {
        tone: Tone,
        message: String,
    },
}

fn clean_one(s: &str) -> String {
    sanitize_terminal_text(s).trim().to_owned()
}

fn clean_multi(s: &str) -> String {
    sanitize_multiline_text(s).trim().to_owned()
}

fn file_basename(path: &str) -> String {
    let norm = path.replace('\\', "/");
    norm.rsplit('/').next().unwrap_or(&norm).to_owned()
}

fn format_joined_note(task: &str) -> String {
    let cleaned = clean_one(task);
    if cleaned.is_empty() {
        return "joined to help".to_owned();
    }
    let mut chars = cleaned.chars();
    let lower_first = match chars.next() {
        Some(first) => format!("{}{}", first.to_lowercase(), chars.as_str()),
        None => String::new(),
    };
    format!("joined to {}", text::cut(&lower_first, 60))
}

fn starters_for(role_template: &str) -> &'static [&'static str] {
    match role_template {
        "lead" => &[
            "What should we do first today?",
            "Summarize what changed this week",
        ],
        "analyst" => &["Compare two spreadsheets", "Find what changed in a report"],
        "writer" => &["Draft a memo from my notes", "Make this shorter"],
        "monitor" => &[
            "Watch a folder for new files",
            "What changed since yesterday?",
        ],
        _ => &["Start with a file, a folder or a question"],
    }
}

fn thread_owner(t: &ThreadRow, crew: &[Mate]) -> String {
    if !t.who.is_empty() {
        return t.who.clone();
    }
    rows::infer_coworker_id(&t.title, crew)
}

fn threads_for(s: &DeskState, who: &str) -> Vec<ThreadRow> {
    let mut list: Vec<ThreadRow> = s
        .data
        .threads
        .iter()
        .filter(|t| thread_owner(t, &s.data.crew) == who)
        .cloned()
        .collect();
    list.sort_by(|a, b| {
        b.updated_at
            .as_deref()
            .unwrap_or("")
            .cmp(a.updated_at.as_deref().unwrap_or(""))
    });
    list
}

fn current_thread_id(s: &DeskState) -> Option<String> {
    s.team.selected_thread.get(&s.who).cloned().flatten()
}

/// Public helper for Home / Search / Library to open a specific coworker thread.
pub fn open_thread(s: &mut DeskState, who: &str, thread_id: &str) -> Vec<msg::Fx> {
    s.team
        .selected_thread
        .insert(who.to_owned(), Some(thread_id.to_owned()));
    let mut fx = s.go(Room::Team, None, Some(who));
    fx.push(msg::Fx::Team(Fx::LoadThread {
        thread_id: thread_id.to_owned(),
    }));
    fx.push(msg::Fx::Team(Fx::LoadThreadFiles {
        thread_id: thread_id.to_owned(),
    }));
    fx
}

fn parse_delegation(v: &Value) -> Option<DelegationItem> {
    let who = v
        .get("agent")
        .or_else(|| v.get("who"))
        .or_else(|| v.get("bot_id"))
        .and_then(Value::as_str)
        .map(clean_one)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "analyst".to_owned());
    let task = v
        .get("task")
        .or_else(|| v.get("prompt"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let status = v
        .get("status")
        .and_then(Value::as_str)
        .map(clean_one)
        .unwrap_or_else(|| "finished".to_owned());
    let report = v.get("report");
    let summary = report
        .and_then(|r| r.get("summary"))
        .or_else(|| v.get("summary"))
        .and_then(Value::as_str)
        .map(clean_multi)
        .unwrap_or_default();
    let findings = report
        .and_then(|r| r.get("findings"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|f| {
                    f.get("claim")
                        .and_then(Value::as_str)
                        .or_else(|| f.as_str())
                })
                .map(clean_one)
                .filter(|s| !s.is_empty())
                .take(5)
                .collect()
        })
        .unwrap_or_default();
    let error_msg = report
        .and_then(|r| r.pointer("/error/message"))
        .or_else(|| v.pointer("/error/message"))
        .and_then(Value::as_str)
        .map(clean_one)
        .filter(|s| !s.is_empty());

    Some(DelegationItem {
        who,
        note: format_joined_note(task),
        status,
        summary,
        findings,
        error_msg,
    })
}

fn parse_plan_steps(v: &Value) -> Vec<PlanStep> {
    let arr = v
        .pointer("/plan/steps")
        .or_else(|| v.get("steps"))
        .and_then(Value::as_array);
    let Some(steps) = arr else {
        return Vec::new();
    };
    steps
        .iter()
        .filter_map(|st| {
            let id = st
                .get("id")
                .or_else(|| st.get("step_id"))
                .and_then(Value::as_str)
                .map(clean_one)
                .unwrap_or_default();
            let title = st
                .get("title")
                .and_then(Value::as_str)
                .map(clean_one)
                .filter(|s| !s.is_empty())?;
            let agent = st
                .get("agent")
                .or_else(|| st.get("bot_id"))
                .and_then(Value::as_str)
                .map(clean_one)
                .filter(|s| !s.is_empty());
            let status = st
                .get("status")
                .and_then(Value::as_str)
                .map(clean_one)
                .unwrap_or_else(|| "pending".to_owned());
            let tier = st
                .get("tier")
                .and_then(Value::as_str)
                .map(clean_one)
                .unwrap_or_else(|| "safe".to_owned());
            Some(PlanStep {
                id,
                title,
                agent,
                status,
                tier,
            })
        })
        .collect()
}

fn parse_artifacts(v: &Value) -> Vec<String> {
    v.get("artifacts")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|a| {
                    a.get("path")
                        .or_else(|| a.get("name"))
                        .and_then(Value::as_str)
                        .or_else(|| a.as_str())
                })
                .map(|p| file_basename(&clean_one(p)))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Convert a daemon run JSON object into a sanitized `RunEntry`.
/// Accepts both a flat run object (inside `GET /api/ring/threads/{id}` `runs[]`)
/// and the wrapped `GET /api/ring/runs/{id}` payload `{ "run": { ... }, "plan": ..., "delegations": ..., "artifacts": ... }`.
pub fn parse_run_entry(v: &Value, crew: &[Mate]) -> RunEntry {
    let run_obj = v.get("run").filter(|x| x.is_object()).unwrap_or(v);
    let run_id = run_obj
        .get("run_id")
        .or_else(|| v.get("run_id"))
        .and_then(Value::as_str)
        .map(clean_one)
        .unwrap_or_default();
    let turn_index = run_obj
        .get("turn_index")
        .or_else(|| v.get("turn_index"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let raw_prompt = run_obj
        .get("prompt")
        .or_else(|| v.get("prompt"))
        .and_then(Value::as_str)
        .map(clean_multi)
        .unwrap_or_default();
    let prompt = rows::strip_leading_mention(&raw_prompt, crew);
    let status = run_obj
        .get("status")
        .or_else(|| v.get("status"))
        .and_then(Value::as_str)
        .map(clean_one)
        .unwrap_or_else(|| "completed".to_owned());
    let summary = run_obj
        .get("summary")
        .or_else(|| run_obj.get("reply"))
        .or_else(|| v.get("summary"))
        .or_else(|| v.get("reply"))
        .and_then(Value::as_str)
        .map(clean_multi)
        .unwrap_or_default();
    let plan = {
        let p = parse_plan_steps(v);
        if p.is_empty() && v.get("run").is_some() {
            parse_plan_steps(run_obj)
        } else {
            p
        }
    };
    let delegations = v
        .get("delegations")
        .or_else(|| run_obj.get("delegations"))
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_delegation).collect())
        .unwrap_or_default();
    let artifacts = {
        let a = parse_artifacts(v);
        if a.is_empty() && v.get("run").is_some() {
            parse_artifacts(run_obj)
        } else {
            a
        }
    };
    let duration_secs = run_obj
        .get("duration_ms")
        .or_else(|| v.get("duration_ms"))
        .and_then(Value::as_u64)
        .map(|ms| ms / 1000)
        .or_else(|| {
            run_obj
                .get("duration_secs")
                .or_else(|| v.get("duration_secs"))
                .and_then(Value::as_u64)
        });
    let undoable = run_obj
        .get("undoable")
        .or_else(|| v.get("undoable"))
        .and_then(Value::as_array)
        .map(Vec::len)
        .or_else(|| {
            run_obj
                .get("undoable_count")
                .or_else(|| v.get("undoable_count"))
                .and_then(Value::as_u64)
                .map(|n| n as usize)
        })
        .unwrap_or(0);
    let is_non_null = |obj: &Value, key: &str| obj.get(key).is_some_and(|x| !x.is_null());
    let details_loaded = is_non_null(v, "plan")
        || is_non_null(v, "delegations")
        || is_non_null(v, "artifacts")
        || is_non_null(run_obj, "plan")
        || is_non_null(run_obj, "delegations")
        || is_non_null(run_obj, "artifacts");
    let last_seq = v
        .get("last_seq")
        .or_else(|| run_obj.get("last_seq"))
        .and_then(Value::as_i64)
        .filter(|&n| n > 0);
    let shown_chars = summary.chars().count();
    RunEntry {
        run_id,
        turn_index,
        prompt,
        status,
        draft_buf: summary.clone(),
        summary,
        live_line: None,
        started_at: 0,
        shown_chars,
        plan,
        delegations,
        artifacts,
        duration_secs,
        undoable,
        details_loaded,
        approval_note: None,
        approval_id: None,
        steer_notes: Vec::new(),
        last_seq,
    }
}

/// Convert `ring_get_thread` JSON into runs sorted by `turn_index`.
pub fn parse_thread_runs(v: &Value, crew: &[Mate]) -> Vec<RunEntry> {
    let mut runs: Vec<RunEntry> = v
        .get("runs")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(|r| parse_run_entry(r, crew)).collect())
        .unwrap_or_default();
    runs.sort_by_key(|r| r.turn_index);
    runs
}

/// Apply one Ring SSE event to a `RunEntry`. Never exposes `run_id`, `step_id`,
/// raw tool names, or `thinking` text.
pub fn apply_ring_event(
    run: &mut RunEntry,
    event: &str,
    data: &Value,
    _now: f64,
    _crew: &[Mate],
) -> (Vec<msg::Fx>, Option<String>) {
    let mut fx = Vec::new();
    let mut toast: Option<String> = None;

    match event {
        "plan" => {
            let steps = parse_plan_steps(data);
            if !steps.is_empty() {
                run.plan = steps;
            }
        }
        "step_started" => {
            let step_id = data
                .get("step_id")
                .or_else(|| data.get("id"))
                .and_then(Value::as_str)
                .map(clean_one)
                .filter(|s| !s.is_empty());
            let title_opt = data
                .get("title")
                .and_then(Value::as_str)
                .map(clean_one)
                .filter(|s| !s.is_empty());
            if let Some(ref title) = title_opt {
                run.live_line = Some(title.clone());
            }
            let matched = if let Some(ref sid) = step_id {
                run.plan.iter_mut().find(|p| !p.id.is_empty() && p.id == *sid)
            } else {
                None
            };
            if let Some(st) = matched {
                st.status = "running".to_owned();
            } else if let Some(ref title) = title_opt {
                if let Some(st) = run.plan.iter_mut().find(|p| p.title == *title) {
                    st.status = "running".to_owned();
                }
            }
        }
        "step_result" => {
            let status_raw = data
                .get("status")
                .and_then(Value::as_str)
                .map(clean_one)
                .unwrap_or_else(|| "done".to_owned());
            let mapped = if status_raw.starts_with("skipped") {
                "skipped"
            } else if status_raw == "ok" || status_raw == "completed" {
                "done"
            } else {
                status_raw.as_str()
            };
            let step_id = data
                .get("step_id")
                .or_else(|| data.get("id"))
                .and_then(Value::as_str)
                .map(clean_one)
                .filter(|s| !s.is_empty());
            let title_opt = data
                .get("title")
                .and_then(Value::as_str)
                .map(clean_one)
                .filter(|s| !s.is_empty());
            let by_id = if let Some(ref sid) = step_id {
                run.plan.iter_mut().find(|p| !p.id.is_empty() && p.id == *sid)
            } else {
                None
            };
            if let Some(st) = by_id {
                st.status = mapped.to_owned();
            } else if let Some(ref title) = title_opt {
                if let Some(st) = run.plan.iter_mut().find(|p| p.title == *title) {
                    st.status = mapped.to_owned();
                }
            } else if let Some(st) = run.plan.iter_mut().find(|p| p.status == "running") {
                st.status = mapped.to_owned();
            }
        }
        "delegation" => {
            if let Some(del) = parse_delegation(data) {
                if let Some(existing) = run
                    .delegations
                    .iter_mut()
                    .find(|d| d.who == del.who && d.note == del.note)
                {
                    *existing = del;
                } else {
                    run.delegations.push(del);
                }
            }
        }
        "token" => {
            if data.get("reset").and_then(Value::as_bool) == Some(true) {
                run.draft_buf.clear();
                run.shown_chars = 0;
            }
            let delta = data
                .get("delta")
                .and_then(Value::as_str)
                .map(sanitize_multiline_text)
                .unwrap_or_default();
            let draft = data.get("draft").and_then(Value::as_bool).unwrap_or(true);
            if draft {
                run.draft_buf.push_str(&delta);
            } else {
                run.draft_buf = delta;
                run.shown_chars = run.draft_buf.chars().count();
            }
        }
        "verifier" => {
            if data.get("ok").and_then(Value::as_bool) == Some(false) {
                run.draft_buf.clear();
                run.shown_chars = 0;
            }
        }
        "reply" => {
            if let Some(md) = data.get("text_md").and_then(Value::as_str) {
                let clean = clean_multi(md);
                run.draft_buf = clean.clone();
                run.summary = clean;
                run.shown_chars = run.draft_buf.chars().count();
            }
            if let Some(cits) = data.get("citations").and_then(Value::as_array) {
                for cit in cits {
                    if cit.get("kind").and_then(Value::as_str) == Some("file") {
                        if let Some(label) = cit.get("label").and_then(Value::as_str).map(clean_one)
                        {
                            if !label.is_empty() && !run.artifacts.contains(&label) {
                                run.artifacts.push(label);
                            }
                        }
                    }
                }
            }
        }
        "approval_required" => {
            run.status = "waiting_approval".to_owned();
            if let Some(id) = data
                .get("approval_id")
                .or_else(|| data.get("id"))
                .and_then(Value::as_str)
                .map(clean_one)
            {
                run.approval_id = Some(id);
            }
            fx.push(msg::Fx::Core(CoreFx::Refresh));
        }
        "approval_resolved" => {
            let decision = data
                .get("decision")
                .and_then(Value::as_str)
                .map(clean_one);
            let note = match decision.as_deref() {
                Some("auto_allowed") => "– Allowed by a standing rule",
                Some("timed_out") => "– Not allowed (timed out)",
                Some("allow") | Some("allowed") => "✓ Allowed by you",
                Some("deny") | Some("denied") => "– You said no",
                _ => match data.get("allow").and_then(Value::as_bool) {
                    Some(true) => "✓ Allowed by you",
                    _ => "– You said no",
                },
            };
            run.approval_note = Some(note.to_owned());
            run.approval_id = None;
            if run.status == "waiting_approval" {
                run.status = "running".to_owned();
            }
        }
        "artifact" => {
            if let Some(path) = data
                .get("path")
                .or_else(|| data.get("name"))
                .and_then(Value::as_str)
                .map(clean_one)
            {
                let base = file_basename(&path);
                if !base.is_empty() && !run.artifacts.contains(&base) {
                    run.artifacts.push(base);
                }
            }
        }
        "undo_available" => {
            run.undoable = run.undoable.max(1);
        }
        "notify" => {
            if let Some(title) = data.get("title").and_then(Value::as_str).map(clean_one) {
                if !title.is_empty() {
                    toast = Some(title);
                }
            }
        }
        "steer_applied" => {
            let note = data
                .get("note")
                .and_then(Value::as_str)
                .map(clean_one)
                .unwrap_or_default();
            if let Some(pos) = run
                .steer_notes
                .iter()
                .position(|sn| !sn.applied && sn.text.trim() == note)
            {
                run.steer_notes[pos].applied = true;
            } else if let Some(first) = run.steer_notes.iter_mut().find(|sn| !sn.applied) {
                // Redaction may have altered the text; match by order.
                first.applied = true;
            }
        }
        "done" => {
            let final_st = data
                .get("status")
                .and_then(Value::as_str)
                .map(clean_one)
                .unwrap_or_else(|| "completed".to_owned());
            run.status = final_st;
            if let Some(sum) = data.get("summary").and_then(Value::as_str).map(clean_multi) {
                if !sum.is_empty() {
                    run.summary = sum.clone();
                    if run.draft_buf.is_empty() {
                        run.draft_buf = sum;
                    }
                }
            }
            if let Some(ms) = data.get("duration_ms").and_then(Value::as_u64) {
                run.duration_secs = Some(ms / 1000);
            }
            run.live_line = None;
            run.shown_chars = run.target_answer().chars().count();
        }
        "error" => {
            run.status = "failed".to_owned();
            if let Some(msg) = data
                .get("message")
                .or_else(|| data.get("error"))
                .and_then(Value::as_str)
                .map(clean_one)
            {
                if !msg.is_empty() {
                    run.summary = msg;
                }
            }
            run.live_line = None;
            run.shown_chars = run.target_answer().chars().count();
        }
        // Intentionally silent per Order 04 event table.
        _ => {}
    }

    (fx, toast)
}

fn ensure_watcher(s: &mut DeskState, thread_id: &str, run_id: &str) -> Option<msg::Fx> {
    if s.team.watchers.contains_key(run_id) {
        return None;
    }
    let after = if let Some(run) = active_thread_run_mut(s, thread_id, run_id) {
        if run.last_seq.is_none() && run.is_live() {
            // Reset any pre-populated draft before initial replay from seq 0 to avoid duplication.
            run.draft_buf.clear();
            run.shown_chars = 0;
        }
        run.last_seq
    } else {
        None
    };
    while s.team.watcher_order.len() >= MAX_WATCHERS {
        let oldest = s.team.watcher_order.remove(0);
        if let Some(tx) = s.team.watchers.remove(&oldest) {
            let _ = tx.send(true);
        }
    }
    let (cancel_tx, cancel_rx) = watch::channel(false);
    s.team.watchers.insert(run_id.to_owned(), cancel_tx);
    s.team.watcher_order.push(run_id.to_owned());
    Some(msg::Fx::Team(Fx::WatchRun {
        thread_id: thread_id.to_owned(),
        run_id: run_id.to_owned(),
        after,
        cancel: cancel_rx,
    }))
}

fn stop_watcher(s: &mut DeskState, run_id: &str) {
    if let Some(tx) = s.team.watchers.remove(run_id) {
        let _ = tx.send(true);
    }
    s.team.watcher_order.retain(|id| id != run_id);
}

fn active_thread_run_mut<'a>(
    s: &'a mut DeskState,
    thread_id: &str,
    run_id: &str,
) -> Option<&'a mut RunEntry> {
    s.team
        .threads
        .get_mut(thread_id)?
        .runs
        .iter_mut()
        .find(|r| r.run_id == run_id)
}

fn extract_attachments(text: &str, s: &DeskState) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest.find('@') {
        let after = &rest[pos + 1..];
        let end = after.find(char::is_whitespace).unwrap_or(after.len());
        let token = &after[..end];
        if !token.is_empty() {
            if let Some(f) = s
                .data
                .files
                .iter()
                .find(|f| f.name.eq_ignore_ascii_case(token))
            {
                if !f.vpath.is_empty() && !out.contains(&f.vpath) {
                    out.push(f.vpath.clone());
                    if out.len() >= 10 {
                        break;
                    }
                }
            }
        }
        rest = &after[end..];
    }
    out
}

fn start_run_request(
    s: &DeskState,
    who: &str,
    thread_id: Option<String>,
    text: &str,
) -> RingStartRunRequest {
    let prompt = if who != "lead" && !text.contains('@') {
        format!("@{who} {text}")
    } else {
        text.to_owned()
    };
    RingStartRunRequest {
        prompt,
        attachments: extract_attachments(text, s),
        mode: if s.data.dry_run {
            RunMode::DryRun
        } else {
            RunMode::Run
        },
        auto_approve: AutoApprove::None,
        client: "tui".to_owned(),
        thread_id,
        model_id: s.data.model.clone(),
        enable_thinking: false,
        bot_id: (who != "lead").then(|| who.to_owned()),
    }
}

fn roster_second_line(s: &DeskState, mate: &Mate) -> (String, bool, bool) {
    // Returns (text, shimmer, is_warn).
    if s.data.asks.iter().any(|a| a.who == mate.id) {
        return ("Needs you".to_owned(), false, true);
    }
    if s.data.has_live_run_for(&mate.id) {
        return ("Working on it".to_owned(), true, false);
    }
    if let Some(t) = threads_for(s, &mate.id).first() {
        let last_sum = s
            .team
            .threads
            .get(&t.thread_id)
            .and_then(|td| td.runs.last())
            .map(|r| r.summary.split('\n').next().unwrap_or("").trim().to_owned())
            .filter(|x| !x.is_empty())
            .unwrap_or_else(|| rows::strip_leading_mention(&t.title, &s.data.crew));
        if !last_sum.is_empty() {
            return (last_sum, false, false);
        }
    }
    (mate.role.clone(), false, false)
}

fn draw_roster(c: &mut Canvas<msg::Act>, s: &mut DeskState, w: i32) {
    let h = c.h;
    let tones = s.tones;
    let b: i32 = if h >= 32 { 3 } else { 2 };
    let p = b + 1;
    let nx = b + 6;
    let slim = w < 20;
    c.fill(0, 1, w, h - 2, tones.side);

    let max_vis = ((h - 7) / p).max(1) as usize;
    let sel_idx = s.data.crew.iter().position(|m| m.id == s.who).unwrap_or(0);
    if sel_idx < s.team.roster_scroll {
        s.team.roster_scroll = sel_idx;
    } else if sel_idx >= s.team.roster_scroll + max_vis {
        s.team.roster_scroll = sel_idx + 1 - max_vis;
    }
    if !slim {
        super::pane::title(c, 2, w - 4, "Team");
    }

    let crew: Vec<Mate> = s.data.crew.clone();
    for (vis_i, mate) in crew
        .iter()
        .skip(s.team.roster_scroll)
        .take(max_vis)
        .enumerate()
    {
        let y = 5 + vis_i as i32 * p;
        if y + 2 >= h - 2 {
            break;
        }
        let on = s.who == mate.id;
        let has_ask = s.data.asks.iter().any(|a| a.who == mate.id);
        let working = s.data.has_live_run_for(&mate.id);
        let plain = c.look.color == crate::tui::shell::theme::ColorMode::NoColor || c.look.ascii;
        let row_bg_col = if on && !plain {
            tones.raised
        } else {
            tones.side
        };
        if on {
            kit::row_bg(c, 0, y, w, b, tones.raised);
            let bar = if c.look.ascii { "|" } else { "▌" };
            let bar_col = face::name_color(&mate.looks, &tones);
            for dy in 0..b {
                c.put(
                    0,
                    y + dy,
                    bar,
                    bar_col,
                    Ink {
                        bg: if plain { None } else { Some(row_bg_col) },
                        ..Ink::default()
                    },
                );
            }
        }
        chrome::mascot(
            c,
            s,
            2,
            y,
            b + 3,
            b,
            &mate.id,
            Pose::default(),
            msg::Act::Team(Act::Talk(mate.id.clone())),
        );
        if has_ask {
            c.put(b + 4, y, "●", tones.warn, Ink::default());
        }
        if !slim {
            c.put(
                nx,
                y,
                &text::cut(&mate.name, (w - nx - 6).max(1) as usize),
                if on { tones.text } else { tones.text2 },
                Ink {
                    bold: true,
                    ..Ink::default()
                },
            );
            if working {
                c.put(
                    w - 4,
                    y,
                    kit::spin(s.now, s.still),
                    tones.accent_text,
                    Ink::default(),
                );
            } else if let Some(at) = threads_for(s, &mate.id)
                .first()
                .and_then(|t| t.updated_at.as_deref())
            {
                let lbl = if s.team.now_unix > 0 {
                    rows::ago(at, s.team.now_unix)
                } else {
                    rows::clock(at)
                };
                c.put(
                    w - 3 - text::len(&lbl) as i32,
                    y,
                    &lbl,
                    tones.muted,
                    Ink::default(),
                );
            }
            let (line, shimmer, is_warn) = roster_second_line(s, mate);
            let max_line = (w - nx - 3).max(1) as usize;
            let shown = text::cut(&line, max_line);
            if shimmer {
                kit::shimmer(c, nx, y + 1, &shown, s.now, s.still);
            } else {
                c.put(
                    nx,
                    y + 1,
                    &shown,
                    if is_warn { tones.warn } else { tones.muted },
                    Ink::default(),
                );
            }
        }
        c.hit(0, y, w, p, msg::Act::Team(Act::Talk(mate.id.clone())));
    }
}

fn draw_user_bubble(page: &mut Canvas<msg::Act>, y: i32, w: i32, content: &str) -> i32 {
    let tones = page.tones;
    let cells = text::marks(content);
    let mut max_w = (w - 12).clamp(10, 62) as usize;
    let line_count = text::wrap(&cells, max_w).len().max(1);
    while max_w > 12 && text::wrap(&cells, max_w - 1).len() == line_count {
        max_w -= 1;
    }
    let tw = if line_count > 1 {
        max_w as i32
    } else {
        text::len(content) as i32
    };
    let bx = (w - tw - 5).max(0);
    let border_col = super::super::tone::mix(tones.bubble, tones.bubble_ink, 0.25);
    kit::soft_border(
        page,
        bx,
        y,
        tw + 4,
        line_count as i32 + 2,
        tones.bubble,
        border_col,
    );
    text::para(
        page,
        bx + 2,
        y + 1,
        max_w as i32,
        content,
        tones.bubble_ink,
        f64::MAX,
        0,
    );
    y + line_count as i32 + 3
}

fn draw_bot_header(
    page: &mut Canvas<msg::Act>,
    s: &mut DeskState,
    y: i32,
    who: &str,
    note: &str,
) -> i32 {
    let tones = page.tones;
    let name = s.data.mate_name(who);
    let looks = s
        .data
        .mate(who)
        .map(|m| m.looks)
        .unwrap_or_else(|| face::looks_for(who));
    s.faces.draw(
        page,
        0,
        y,
        6,
        3,
        &name,
        looks,
        s.now,
        Pose {
            still: s.still,
            ..Pose::default()
        },
    );
    let end = page.put(
        8,
        y,
        &name,
        face::name_color(&looks, &tones),
        Ink {
            bold: true,
            ..Ink::default()
        },
    );
    if !note.is_empty() {
        page.put(end + 2, y, note, tones.muted, Ink::default());
    }
    y + 1
}

/// Draw a single run onto `page`. Returns `(next_y, Option<(ask_id, title_y, btn_y)>)`
/// so `draw()` only sets `shown_card` when BOTH title and buttons are inside the viewport.
fn draw_run(
    page: &mut Canvas<msg::Act>,
    s: &mut DeskState,
    mut y: i32,
    w: i32,
    run: &RunEntry,
) -> (i32, Option<(String, i32, i32)>) {
    let tones = page.tones;
    let who = s.who.clone();
    let who_name = s.data.mate_name(&who);
    let mut non_strict_card: Option<(String, i32, i32)> = None;

    if !run.prompt.is_empty() {
        y = draw_user_bubble(page, y, w, &run.prompt);
    }

    for note in &run.steer_notes {
        y = draw_user_bubble(page, y, w, &note.text);
        if !note.applied {
            page.put(
                8,
                y,
                &format!("{who_name} reads this at the next step"),
                tones.muted,
                Ink::default(),
            );
            y += 1;
        }
    }

    // Delegations.
    for del in &run.delegations {
        let mut dy = draw_bot_header(page, s, y, &del.who, &del.note);
        if del.status == "started" {
            kit::shimmer(page, 8, dy, "Working on it", s.now, s.still);
            dy += 1;
        } else if del.status == "failed" {
            let msg = match del.error_msg {
                Some(ref e) if !e.is_empty() => format!("Could not finish this part. {e}"),
                _ => "Could not finish this part.".to_owned(),
            };
            dy = text::doc(page, 8, dy, (w - 9).max(12), &text::plain(&msg), f64::MAX);
        } else {
            if !del.summary.is_empty() {
                dy = text::doc(
                    page,
                    8,
                    dy,
                    (w - 9).max(12),
                    &text::plain(&del.summary),
                    f64::MAX,
                );
            }
            for f in del.findings.iter().take(5) {
                dy = text::doc(
                    page,
                    8,
                    dy,
                    (w - 9).max(12),
                    &text::plain(&format!("- {f}")),
                    f64::MAX,
                );
            }
        }
        y = dy.max(y + 3) + 1;
    }

    // Main coworker response / live state.
    let is_live = run.is_live();
    let header_y = y;
    let mut after_head = draw_bot_header(page, s, y, &who, "");
    if is_live {
        let status_label = run
            .live_line
            .as_deref()
            .filter(|l| !l.is_empty())
            .unwrap_or("Working on it");
        let name_end = 8 + text::len(&who_name) as i32 + 2;
        let end = kit::shimmer(page, name_end, header_y, status_label, s.now, s.still);
        let elapsed = s.now as u64;
        if run.started_at > 0 && elapsed.saturating_sub(run.started_at) > 5 {
            let secs = elapsed - run.started_at;
            page.put(
                end + 1,
                header_y,
                &format!("{secs}s"),
                tones.muted,
                Ink::default(),
            );
        }
        if !run.plan.is_empty() {
            let pw = w.min(78);
            for st in &run.plan {
                let (glyph, gcol) = match st.status.as_str() {
                    "done" => ("✓", tones.ok),
                    "failed" => ("×", tones.bad),
                    "skipped" | "denied" => ("–", tones.muted),
                    "running" => (kit::spin(s.now, s.still), tones.accent_text),
                    _ => ("○", tones.faint),
                };
                page.put(8, after_head, glyph, gcol, Ink::default());
                let tcol = if st.status == "done" {
                    tones.muted
                } else if st.status == "running" {
                    tones.text
                } else {
                    tones.text2
                };
                page.put(
                    10,
                    after_head,
                    &text::cut(&st.title, (pw - 27).max(6) as usize),
                    tcol,
                    Ink::default(),
                );
                let tag = if matches!(st.tier.as_str(), "confirm" | "strict") {
                    Some(("asks you first".to_owned(), tones.warn))
                } else if let Some(ref ag) = st.agent {
                    if ag != &who {
                        let looks = s
                            .data
                            .mate(ag)
                            .map(|m| m.looks)
                            .unwrap_or_else(|| face::looks_for(ag));
                        Some((s.data.mate_name(ag), face::name_color(&looks, &tones)))
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some((txt, col)) = tag {
                    page.put(
                        pw - text::len(&txt) as i32,
                        after_head,
                        &txt,
                        col,
                        Ink::default(),
                    );
                }
                after_head += 1;
            }
        }
    }

    let answer = run.target_answer();
    if !answer.is_empty() {
        let doc_w = (w - 9).clamp(12, 84);
        let reveal = if is_live && !s.still {
            run.shown_chars as f64
        } else {
            f64::MAX
        };
        if run.status == "failed" {
            let txt = format!("This did not work: {answer}");
            page.put(
                8,
                after_head,
                &text::cut(&txt, doc_w as usize),
                tones.bad,
                Ink::default(),
            );
            after_head += 1;
        } else {
            after_head = text::doc(page, 8, after_head, doc_w, &text::plain(answer), reveal);
        }
    } else if run.status == "failed" {
        page.put(
            8,
            after_head,
            "This did not work.",
            tones.bad,
            Ink::default(),
        );
        after_head += 1;
    }

    if run.status == "cancelled" {
        page.put(
            8,
            after_head,
            "You stopped this.",
            tones.muted,
            Ink::default(),
        );
        after_head += 1;
    } else if run.status == "interrupted" {
        let e = page.put(
            8,
            after_head,
            "This was cut off.",
            tones.warn,
            Ink::default(),
        );
        kit::button(
            page,
            e + 2,
            after_head,
            "Continue",
            "",
            msg::Act::Team(Act::ContinueRun(run.run_id.clone())),
            true,
        );
        after_head += 1;
    } else if run.status == "failed" {
        kit::button(
            page,
            8,
            after_head,
            "Try again",
            "",
            msg::Act::Team(Act::TryAgain(run.prompt.clone())),
            true,
        );
        after_head += 1;
    }

    if let Some(ref note) = run.approval_note {
        let col = if note.starts_with('✓') {
            tones.ok
        } else {
            tones.muted
        };
        page.put(8, after_head, note, col, Ink::default());
        after_head += 1;
    }

    // Artifact chips (max 6, then +n).
    if !run.artifacts.is_empty() && !is_live {
        after_head += 1;
        let mut chips: Vec<(String, msg::Act)> = run
            .artifacts
            .iter()
            .take(6)
            .map(|name| (name.clone(), msg::Act::Team(Act::OpenFiles)))
            .collect();
        if run.artifacts.len() > 6 {
            chips.push((
                format!("+{}", run.artifacts.len() - 6),
                msg::Act::Team(Act::OpenFiles),
            ));
        }
        kit::chips(page, 8, after_head, w, &chips);
        after_head += 1;
    }

    // Folded summary line (zeroes omitted) + Undo link.
    if !is_live {
        let mut parts = Vec::new();
        if !run.plan.is_empty() {
            parts.push(format!("{} steps", run.plan.len()));
        }
        if !run.artifacts.is_empty() {
            let k = run.artifacts.len();
            parts.push(if k == 1 {
                "1 file saved".to_owned()
            } else {
                format!("{k} files saved")
            });
        }
        if let Some(secs) = run.duration_secs.filter(|&d| d > 0) {
            parts.push(format!("{secs}s"));
        }
        if !parts.is_empty() || run.undoable > 0 {
            let expanded = s.team.expanded.contains(&run.run_id);
            let line = parts.join(" · ");
            let mut lx = 8i32;
            if !line.is_empty() {
                page.put(
                    lx,
                    after_head,
                    if expanded { "▾" } else { "▸" },
                    tones.muted,
                    Ink::default(),
                );
                lx = page.put(lx + 2, after_head, &line, tones.muted, Ink::default());
                page.hit(
                    8,
                    after_head,
                    text::len(&line) as i32 + 3,
                    1,
                    msg::Act::Team(Act::ToggleExpand(run.run_id.clone())),
                );
            }
            if run.undoable > 0 {
                let ux = lx + 2;
                page.put(
                    ux,
                    after_head,
                    "Undo",
                    tones.accent_text,
                    Ink {
                        underline: true,
                        ..Ink::default()
                    },
                );
                page.hit(
                    ux,
                    after_head,
                    4,
                    1,
                    msg::Act::Team(Act::UndoRun(run.run_id.clone())),
                );
            }
            after_head += 1;
            if expanded {
                for st in &run.plan {
                    let (glyph, col) = match st.status.as_str() {
                        "done" => ("✓", tones.ok),
                        "failed" => ("×", tones.bad),
                        _ => ("–", tones.muted),
                    };
                    page.put(10, after_head, glyph, col, Ink::default());
                    page.put(
                        12,
                        after_head,
                        &text::cut(&st.title, (w - 14).max(4) as usize),
                        tones.text2,
                        Ink::default(),
                    );
                    after_head += 1;
                }
            }
        }
    }

    // Inline approval card for this run (if present in `data.asks`).
    let matched_ask = s
        .data
        .asks
        .iter()
        .find(|a| {
            run.approval_id.as_deref() == Some(a.id.as_str())
                || (a.run_id.as_deref() == Some(run.run_id.as_str()) && !run.run_id.is_empty())
        })
        .cloned();
    if let Some(ask) = matched_ask {
        let is_strict = ask.kind == AskKind::Email
            || ask
                .card
                .as_ref()
                .is_some_and(|c| c.is_email_send || c.tier == ApprovalTier::Strict);
        let cw = (w - 9).clamp(20, 76);
        let details = if is_strict {
            Vec::new()
        } else {
            super::inbox::detail_lines(&ask, (cw - 5).max(4))
        };
        let extra_h = details.len() as i32;
        let card_h = 6 + extra_h;
        let cy = after_head + 1;
        kit::soft(page, 8, cy, cw, card_h, tones.surface);
        let bar_col = tones.warn;
        page.put(8, cy, "▖", bar_col, Ink::default());
        for j in 1..(card_h - 1) {
            page.put(8, cy + j, "▌", bar_col, Ink::default());
        }
        page.put(8, cy + card_h - 1, "▘", bar_col, Ink::default());

        let title_y = cy + 1;
        page.put(
            11,
            title_y,
            &text::cut(&ask.title, (cw - 5).max(4) as usize),
            tones.text,
            Ink {
                bold: true,
                ..Ink::default()
            },
        );
        page.put(
            11,
            cy + 2,
            &text::cut(&ask.note, (cw - 5).max(4) as usize),
            tones.muted,
            Ink::default(),
        );
        for (i, line) in details.iter().enumerate() {
            page.put(
                11,
                cy + 3 + i as i32,
                &text::cut(line, (cw - 5).max(4) as usize),
                tones.text2,
                Ink::default(),
            );
        }
        let btn_y = cy + 4 + extra_h;
        if is_strict {
            // Strict / email cards NEVER set shown_card in Team.
            let link = "Read it in Inbox";
            page.put(
                11,
                btn_y,
                link,
                tones.accent_text,
                Ink {
                    underline: true,
                    ..Ink::default()
                },
            );
            page.hit(
                11,
                btn_y,
                text::len(link) as i32,
                1,
                msg::Act::Team(Act::OpenAskInbox(ask.id.clone())),
            );
        } else {
            let sending = s.data.sending_ids.contains(&ask.id);
            if sending {
                page.put(11, btn_y, "Sending…", tones.muted, Ink::default());
            } else {
                let nx = kit::button(page, 11, btn_y, "Allow", "ctrl y", msg::Act::Allow, true);
                kit::button(page, nx, btn_y, "Not now", "ctrl n", msg::Act::Deny, false);
            }
            non_strict_card = Some((ask.id, title_y, btn_y));
        }
        after_head = cy + card_h + 1;
    }

    (after_head.max(header_y + 3) + 1, non_strict_card)
}

fn draw_aside(c: &mut Canvas<msg::Act>, s: &mut DeskState, x: i32, w: i32) {
    let h = c.h;
    let tones = s.tones;
    let who = s.who.clone();
    let mate = s.data.mate(&who).cloned();
    c.fill(x, 1, w, h - 2, tones.side);

    chrome::mascot(
        c,
        s,
        x + 3,
        3,
        10,
        5,
        &who,
        Pose::default(),
        msg::Act::Poke(who.clone()),
    );
    let name = s.data.mate_name(&who);
    c.put(
        x + 15,
        4,
        &name,
        tones.text,
        Ink {
            bold: true,
            ..Ink::default()
        },
    );
    let desc =
        chrome::quip(s).unwrap_or_else(|| mate.as_ref().map(|m| m.role.as_str()).unwrap_or(""));
    let (desc_end, _) = text::para(
        c,
        x + 15,
        5,
        (w - 17).max(4),
        desc,
        tones.muted,
        f64::MAX,
        0,
    );

    let mut y = desc_end.max(9) + 1;
    let rule_ch = if c.look.ascii { "-" } else { "─" };
    let draw_section = |c: &mut Canvas<msg::Act>, yy: &mut i32, title: &str| {
        if *yy >= h - 2 {
            return;
        }
        let tw = text::len(title) as i32;
        c.put(
            x + 3,
            *yy,
            title,
            tones.text2,
            Ink {
                bold: true,
                ..Ink::default()
            },
        );
        let rem = (w - 6 - tw - 1).max(0) as usize;
        if rem > 0 {
            c.put(
                x + 4 + tw,
                *yy,
                &rule_ch.repeat(rem),
                tones.line,
                Ink::default(),
            );
        }
        *yy += 1;
    };
    let draw_row = |c: &mut Canvas<msg::Act>, yy: &mut i32, a: &str, b: &str| {
        if *yy >= h - 2 {
            return;
        }
        let bw = text::len(b) as i32;
        c.put(
            x + 3,
            *yy,
            &text::cut(a, (w - 8 - bw).max(4) as usize),
            tones.text2,
            Ink::default(),
        );
        c.put(x + w - 3 - bw, *yy, b, tones.muted, Ink::default());
        *yy += 1;
    };

    if y < h - 2 {
        draw_section(c, &mut y, "Files here");
        let mut count = 0usize;
        if let Some(tid) = current_thread_id(s) {
            if let Some(td) = s.team.threads.get(&tid) {
                for (fname, role) in td.files.iter().take(6) {
                    draw_row(c, &mut y, fname, role);
                    count += 1;
                }
            }
        }
        if count == 0 && y < h - 2 {
            c.put(x + 3, y, "None yet", tones.muted, Ink::default());
            y += 1;
        }
        y += 1;
    }

    if y < h - 2 {
        draw_section(c, &mut y, "Runs on a schedule");
        let mut count = 0usize;
        for r in s.data.routines.iter().filter(|r| r.bot_id == who).take(4) {
            let next = r
                .next_run_at
                .as_deref()
                .map(rows::clock)
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| r.schedule.clone());
            draw_row(c, &mut y, &r.title_sentence, &next);
            count += 1;
        }
        if count == 0 && y < h - 2 {
            c.put(x + 3, y, "None scheduled", tones.muted, Ink::default());
            y += 1;
        }
        y += 1;
    }

    if y < h - 2 {
        draw_section(c, &mut y, "Allowed to");
        if who == "lead" && mate.as_ref().is_none_or(|m| m.ring_tools.is_empty()) {
            draw_row(c, &mut y, "Plan and hand out work", "");
        } else if let Some(ref m) = mate {
            let has = |needle: &str| m.ring_tools.iter().any(|t| t.contains(needle));
            if has("read") || has("kb") || has("search") || has("file_list") {
                draw_row(c, &mut y, "Read documents", "yes");
            }
            if has("write") || has("move") || has("delete") || has("edit") {
                draw_row(c, &mut y, "Change files", "asks");
            }
            if has("email") || has("mail") {
                draw_row(c, &mut y, "Send email", "type /send");
            }
        }
        y += 1;
    }

    if y + 2 < h - 2 {
        if let Some(mem) = s.team.memory.get(&who) {
            draw_section(c, &mut y, "Memory");
            let cap = mem.coworker_cap.max(1);
            let ratio = (mem.coworker_chars as f64 / cap as f64).clamp(0.0, 1.0);
            let looks = mate
                .as_ref()
                .map(|m| m.looks)
                .unwrap_or_else(|| face::looks_for(&who));
            kit::meter(
                c,
                x + 3,
                y,
                (w - 6).max(4),
                ratio,
                face::name_color(&looks, &tones),
                tones.raised,
            );
            y += 1;
            c.put(
                x + 3,
                y,
                &format!("{} of {} characters", mem.coworker_chars, mem.coworker_cap),
                tones.muted,
                Ink::default(),
            );
        }
    }
}

fn estimate_run_height(run: &RunEntry, col_w: i32, has_ask: bool) -> i32 {
    let doc_w = (col_w - 9).clamp(12, 84) as usize;
    let lines_for = |t: &str| -> i32 {
        let mut total = 0i32;
        for raw in t.split('\n') {
            let w = text::len(raw);
            total += w.div_ceil(doc_w).max(1) as i32;
        }
        total
    };
    let mut est = 8i32;
    if !run.prompt.is_empty() {
        est += lines_for(&run.prompt) + 3;
    }
    for n in &run.steer_notes {
        est += lines_for(&n.text) + 4;
    }
    for d in &run.delegations {
        est += 4 + lines_for(&d.summary) + d.findings.len() as i32 * 2;
    }
    est += run.plan.len() as i32 * 2;
    let ans = run.target_answer();
    if !ans.is_empty() {
        est += lines_for(ans) * 2 + 4;
    }
    if has_ask || run.approval_id.is_some() || run.status == "waiting_approval" {
        est += 18;
    }
    est
}

pub fn draw(c: &mut Canvas<msg::Act>, s: &mut DeskState) {
    let w = c.w;
    let h = c.h;
    let tones = s.tones;
    let lw = if !s.side || w < 72 {
        0
    } else if w < 104 {
        9
    } else {
        30
    };
    let show_docked_aside = s.details && w >= 130;
    let rw = if show_docked_aside { 34 } else { 0 };
    let area_w = (w - lw - rw - 6).max(16);
    let col_w = area_w.min(100);
    let col_x = lw + 3 + (area_w - col_w) / 2;

    let tab_bar = if c.look.ascii { "=" } else { "━" };
    if lw > 0 {
        draw_roster(c, s, lw);
        super::pane::rule(c, 0, super::pane::HEAD, lw);
        super::pane::divider(c, lw);
    }
    if show_docked_aside {
        super::pane::divider(c, w - rw - 1);
    }

    // Subtle hairline beneath thread tabs across the center stage.
    let stage_x = if lw > 0 { lw + 1 } else { 0 };
    let stage_end = if show_docked_aside { w - rw - 1 } else { w };
    let stage_w = (stage_end - stage_x).max(0);
    if stage_w > 0 {
        super::pane::rule(c, stage_x, super::pane::HEAD, stage_w);
    }
    if show_docked_aside {
        super::pane::joint(c, w - rw - 1, super::pane::HEAD, "┤");
    }

    // Thread tabs (newest 3 threads + `+`).
    let who = s.who.clone();
    let sel_tid = current_thread_id(s);
    let my_threads = threads_for(s, &who);
    let looks = s
        .data
        .mate(&who)
        .map(|m| m.looks)
        .unwrap_or_else(|| face::looks_for(&who));
    let accent = face::name_color(&looks, &tones);
    let mut tx = col_x;
    for t in my_threads.iter().take(3) {
        let on = sel_tid.as_deref() == Some(t.thread_id.as_str());
        let label = text::cut(&rows::strip_leading_mention(&t.title, &s.data.crew), 24);
        let title = if label.is_empty() {
            "Thread".to_owned()
        } else {
            label
        };
        let nw = text::len(&title) as i32;
        if tx + nw > col_x + col_w - 3 {
            break;
        }
        c.put(
            tx,
            2,
            &title,
            if on { tones.text } else { tones.muted },
            Ink {
                bold: on,
                ..Ink::default()
            },
        );
        if on {
            c.put(
                tx,
                3,
                &tab_bar.repeat(nw.max(0) as usize),
                accent,
                Ink::default(),
            );
        }
        c.hit(
            tx,
            2,
            nw + 2,
            2,
            msg::Act::Team(Act::PickThread(Some(t.thread_id.clone()))),
        );
        tx += nw + 3;
    }
    let plus_on = sel_tid.is_none();
    c.put(
        tx,
        2,
        "+",
        if plus_on { tones.text } else { tones.muted },
        Ink {
            bold: plus_on,
            ..Ink::default()
        },
    );
    if plus_on {
        c.put(tx, 3, tab_bar, accent, Ink::default());
    }
    c.hit(tx - 1, 2, 3, 2, msg::Act::Team(Act::PickThread(None)));

    let has_live = sel_tid
        .as_deref()
        .and_then(|tid| s.team.threads.get(tid))
        .is_some_and(|td| td.runs.iter().any(RunEntry::is_steerable));
    let who_name = s.data.mate_name(&who);
    let hint = if has_live {
        "Add something, or change direction…".to_owned()
    } else {
        format!("Message {who_name}…  @ brings in someone else")
    };
    let ct = chrome::composer(c, s, col_x, h - 2, col_w, Some(&who), &hint);

    let top = 4i32;
    let vh = (ct - top - 1).max(1);
    let mut runs_snapshot: Vec<RunEntry> = sel_tid
        .as_deref()
        .and_then(|tid| s.team.threads.get(tid))
        .map(|td| td.runs.clone())
        .unwrap_or_default();
    if sel_tid.is_none() {
        for (i, (_, prompt)) in s
            .team
            .pending_starts
            .iter()
            .filter(|(pw, _)| pw == &who)
            .enumerate()
        {
            runs_snapshot.push(RunEntry {
                run_id: String::new(),
                turn_index: i as u64,
                prompt: prompt.clone(),
                status: "running".to_owned(),
                summary: String::new(),
                live_line: None,
                started_at: s.now as u64,
                draft_buf: String::new(),
                shown_chars: 0,
                plan: Vec::new(),
                delegations: Vec::new(),
                artifacts: Vec::new(),
                duration_secs: None,
                undoable: 0,
                details_loaded: false,
                approval_note: None,
                approval_id: None,
                steer_notes: Vec::new(),
                last_seq: None,
            });
        }
    }

    if runs_snapshot.is_empty() {
        let fh = (vh - 9).clamp(3, 9);
        let fw = fh * 2;
        let fy = top + ((vh - fh - 7) / 2).max(0);
        chrome::mascot(
            c,
            s,
            col_x + (col_w - fw) / 2,
            fy,
            fw,
            fh,
            &who,
            Pose {
                look: if !s.text.is_empty() {
                    Some((0.0, 1.0))
                } else {
                    None
                },
                ..Pose::default()
            },
            msg::Act::Poke(who.clone()),
        );
        let ready = format!("{who_name} is ready.");
        c.put(
            col_x + (col_w - text::len(&ready) as i32) / 2,
            fy + fh + 1,
            &ready,
            tones.text,
            Ink {
                bold: true,
                ..Ink::default()
            },
        );
        let role = s
            .data
            .mate(&who)
            .map(|m| m.role.clone())
            .unwrap_or_default();
        if !role.is_empty() {
            let cut_role = text::cut(&role, col_w.max(4) as usize);
            c.put(
                col_x + (col_w - text::len(&cut_role) as i32) / 2,
                fy + fh + 2,
                &cut_role,
                tones.muted,
                Ink::default(),
            );
        }
        let tpl = s
            .data
            .mate(&who)
            .map(|m| m.role_template.as_str())
            .unwrap_or("");
        for (i, st) in starters_for(tpl).iter().enumerate() {
            let sy = fy + fh + 4 + i as i32;
            if sy >= ct {
                break;
            }
            let shown = text::cut(st, col_w.max(4) as usize);
            let qx = col_x + (col_w - text::len(&shown) as i32) / 2;
            c.put(qx, sy, &shown, tones.text2, Ink::default());
            c.hit(
                qx,
                sy,
                text::len(&shown) as i32,
                1,
                msg::Act::Team(Act::FillStarter((*st).to_owned())),
            );
        }
    } else {
        // Compute dynamic height from wrapped content so long replies and 200+ run threads never clip.
        let est_h: i32 = runs_snapshot
            .iter()
            .map(|r| {
                let has_ask = s.data.asks.iter().any(|a| {
                    r.approval_id.as_deref() == Some(a.id.as_str())
                        || (!r.run_id.is_empty() && a.run_id.as_deref() == Some(r.run_id.as_str()))
                });
                estimate_run_height(r, col_w, has_ask)
            })
            .sum();
        let page_h = est_h.max(vh + 16).min(16_000);
        let mut page = Canvas::new(col_w, page_h, tones.canvas, tones, s.look);
        let mut y = 0i32;
        let mut card_candidates: Vec<(String, i32, i32)> = Vec::new();
        for run in &runs_snapshot {
            let (ny, card_pos) = draw_run(&mut page, s, y, col_w, run);
            y = ny;
            if let Some(pos) = card_pos {
                card_candidates.push(pos);
            }
            if y >= page_h {
                break;
            }
        }
        let max_scroll = (y - vh).max(0);
        s.scroll = s.scroll.clamp(0, max_scroll);
        let sy = max_scroll - s.scroll;
        let blit_h = vh.min(y).max(0);
        c.blit(&page, sy, col_x, top, blit_h);
        kit::scrollbar(c, col_x + col_w + 1, top, vh, y, sy, msg::Act::ScrollTo);

        // Set shown_card ONLY if BOTH the title row and the button row are visible!
        for (ask_id, title_y, btn_y) in card_candidates.into_iter().rev() {
            if title_y >= sy && btn_y >= sy && title_y < sy + blit_h && btn_y < sy + blit_h {
                s.shown_card = Some(ask_id);
                break;
            }
        }

        if s.scroll > 2 {
            let lbl = " ↓ latest ";
            let lx = col_x + (col_w - text::len(lbl) as i32) / 2;
            c.put(
                lx,
                ct - 1,
                lbl,
                tones.text,
                Ink {
                    bg: Some(tones.hover),
                    ..Ink::default()
                },
            );
            c.hit(lx, ct - 1, text::len(lbl) as i32, 1, msg::Act::ScrollEnd);
        }
    }

    if show_docked_aside {
        draw_aside(c, s, w - rw, rw);
    } else if s.team.narrow_details && w >= 40 {
        let ow = 34.min(w - 4);
        super::pane::divider(c, w - ow - 1);
        draw_aside(c, s, w - ow, ow);
    }

    let showing_ask = s.shown_card.is_some();
    if showing_ask {
        chrome::hints(
            c,
            &[
                ("ctrl y", "allow"),
                ("ctrl n", "not now"),
                ("ctrl ↑↓", "switch coworker"),
                ("ctrl k", "anything"),
            ],
        );
    } else {
        chrome::hints(
            c,
            &[
                ("@", "bring someone in"),
                ("/", "commands"),
                ("ctrl ↑↓", "switch coworker"),
                ("↑↓", "scroll"),
                ("F2", "details"),
                ("ctrl k", "anything"),
            ],
        );
    }
}

pub fn enter(s: &mut DeskState) -> Vec<msg::Fx> {
    s.team.refresh_clock();
    let mut fx = Vec::new();
    let who = s.who.clone();
    fx.push(msg::Fx::Team(Fx::LoadMemory {
        bot_id: who.clone(),
    }));
    if !s.team.selected_thread.contains_key(&who) {
        let my_threads = threads_for(s, &who);
        let picked = my_threads.first().and_then(|t| {
            let updated = t.updated_at.as_deref().and_then(rows::parse_rfc3339_unix)?;
            if s.team.now_unix.saturating_sub(updated) <= DAY_SECS {
                Some(t.thread_id.clone())
            } else {
                None
            }
        });
        s.team.selected_thread.insert(who, picked);
    }
    if let Some(tid) = current_thread_id(s) {
        fx.push(msg::Fx::Team(Fx::LoadThread {
            thread_id: tid.clone(),
        }));
        fx.push(msg::Fx::Team(Fx::LoadThreadFiles { thread_id: tid }));
    }
    fx
}

/// Pure per-frame reveal animation for live runs in the active Team thread.
/// Safe to call on every frame tick without issuing network requests.
pub fn tick_reveal(s: &mut DeskState) {
    let dt = if s.team.last_draw_now > 0.0 {
        (s.now - s.team.last_draw_now).max(0.0)
    } else {
        0.04
    };
    s.team.last_draw_now = s.now;
    if dt <= 0.0 && !s.still {
        return;
    }
    if let Some(tid) = current_thread_id(s) {
        if let Some(td) = s.team.threads.get_mut(&tid) {
            for r in &mut td.runs {
                if r.is_live() {
                    r.advance_reveal(dt.max(0.04), s.still);
                }
            }
        }
    }
}

pub fn poll(s: &mut DeskState) -> Vec<msg::Fx> {
    s.team.refresh_clock();
    if s.now != s.team.last_draw_now {
        tick_reveal(s);
    }
    Vec::new()
}

pub fn key(s: &mut DeskState, k: &Key) -> Option<Vec<msg::Fx>> {
    if matches!(k, Key::F(2)) && s.size.0 < 130 {
        s.team.narrow_details = !s.team.narrow_details;
        return Some(Vec::new());
    }
    if matches!(k, Key::Esc) && s.team.narrow_details && s.size.0 < 130 {
        s.team.narrow_details = false;
        return Some(Vec::new());
    }
    if !s.text.is_empty() {
        return None;
    }
    match k {
        Key::Up => {
            s.scroll = s.scroll.saturating_add(3);
            Some(Vec::new())
        }
        Key::Down => {
            s.scroll = s.scroll.saturating_sub(3);
            Some(Vec::new())
        }
        Key::PgUp => {
            s.scroll = s.scroll.saturating_add(12);
            Some(Vec::new())
        }
        Key::PgDn => {
            s.scroll = s.scroll.saturating_sub(12);
            Some(Vec::new())
        }
        Key::Home => {
            s.scroll = i32::MAX / 2;
            Some(Vec::new())
        }
        Key::End => {
            s.scroll = 0;
            Some(Vec::new())
        }
        Key::Left | Key::Right => {
            let my = threads_for(s, &s.who);
            let mut choices: Vec<Option<String>> =
                my.into_iter().take(3).map(|t| Some(t.thread_id)).collect();
            choices.push(None);
            let cur = current_thread_id(s);
            let idx = choices.iter().position(|c| c == &cur).unwrap_or(0) as isize;
            let delta = if matches!(k, Key::Left) { -1 } else { 1 };
            let next = choices[(idx + delta).rem_euclid(choices.len() as isize) as usize].clone();
            Some(act(s, Act::PickThread(next)))
        }
        _ => None,
    }
}

pub fn act(s: &mut DeskState, a: Act) -> Vec<msg::Fx> {
    match a {
        Act::Talk(who) => s.talk(&who),
        Act::PickThread(tid) => {
            let who = s.who.clone();
            s.team.selected_thread.insert(who, tid.clone());
            s.scroll = 0;
            if let Some(id) = tid {
                vec![
                    msg::Fx::Team(Fx::LoadThread {
                        thread_id: id.clone(),
                    }),
                    msg::Fx::Team(Fx::LoadThreadFiles { thread_id: id }),
                ]
            } else {
                Vec::new()
            }
        }
        Act::FillStarter(text) => {
            s.set_text(text);
            Vec::new()
        }
        Act::ToggleExpand(run_id) => {
            if !s.team.expanded.remove(&run_id) {
                s.team.expanded.insert(run_id);
            }
            Vec::new()
        }
        Act::TryAgain(prompt) => submit(s, prompt),
        Act::ContinueRun(run_id) => {
            if let Some(tid) = current_thread_id(s) {
                vec![msg::Fx::Team(Fx::ResumeRun {
                    thread_id: tid,
                    run_id,
                })]
            } else {
                Vec::new()
            }
        }
        Act::UndoRun(run_id) => vec![msg::Fx::Team(Fx::UndoRun { run_id })],
        Act::OpenFiles => s.go(Room::Library, Some(1), None),
        Act::OpenAskInbox(id) => {
            let mut fx = s.go(Room::Inbox, Some(0), None);
            super::inbox::reveal(s, &id);
            s.open = true;
            fx.extend(super::inbox::poll(s));
            fx
        }
    }
}

pub fn wheel(s: &mut DeskState, d: i32) -> Vec<msg::Fx> {
    s.scroll = (s.scroll - d * 3).max(0);
    Vec::new()
}

pub fn submit(s: &mut DeskState, raw_text: String) -> Vec<msg::Fx> {
    let trimmed = raw_text.trim().to_owned();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed == "/new" {
        return act(s, Act::PickThread(None));
    }

    // Check leading `@id` or `@name` coworker handoff.
    // Avoid hijacking group-coordination prompts directed at Ring (`lead`).
    let lower_trimmed = trimmed.to_ascii_lowercase();
    let has_group_intent = lower_trimmed.contains("each other")
        || lower_trimmed.contains("among yourself")
        || lower_trimmed.contains("among yourselves")
        || lower_trimmed.contains("together");
    let keep_with_lead = s.who == "lead" && has_group_intent;

    let mut target_who = s.who.clone();
    let mut message = trimmed.clone();
    let mut handoff = false;
    if !keep_with_lead {
        if let Some(after) = trimmed.strip_prefix('@') {
            let tok_end = after.find(char::is_whitespace).unwrap_or(after.len());
            let tok = &after[..tok_end];
            if let Some(m) = s
                .data
                .crew
                .iter()
                .find(|m| m.id.eq_ignore_ascii_case(tok) || m.name.eq_ignore_ascii_case(tok))
            {
                target_who = m.id.clone();
                let rest = after[tok_end..].trim();
                message = if rest.is_empty() {
                    trimmed.clone()
                } else {
                    rest.to_owned()
                };
                handoff = target_who != s.who;
            }
        }
    }

    let mut fx = Vec::new();
    let sel_tid = if handoff {
        s.who = target_who.clone();
        fx.extend(enter(s));
        current_thread_id(s)
    } else {
        current_thread_id(s)
    };

    // Steering check: same coworker, live steerable run, no other `@` handoff.
    if !handoff {
        if let Some(ref tid) = sel_tid {
            if let Some(live_run) = s
                .team
                .threads
                .get(tid)
                .and_then(|td| td.runs.iter().rev().find(|r| r.is_steerable()))
                .map(|r| r.run_id.clone())
            {
                let name = s.data.mate_name(&target_who);
                if message.chars().count() > MAX_STEER_CHARS {
                    s.set_text(raw_text);
                    s.say(
                        format!(
                            "Keep it under {MAX_STEER_CHARS} characters while {name} is working."
                        ),
                        Tone::Warn,
                    );
                    return Vec::new();
                }
                if let Some(run) = active_thread_run_mut(s, tid, &live_run) {
                    run.steer_notes.push(SteerNote {
                        text: message.clone(),
                        applied: false,
                    });
                }
                return vec![msg::Fx::Team(Fx::SteerRun {
                    thread_id: tid.clone(),
                    run_id: live_run,
                    note: message,
                })];
            }
        }
    }

    // Optimistic new run.
    let req = start_run_request(s, &target_who, sel_tid.clone(), &message);
    s.team
        .pending_starts
        .push((target_who.clone(), message.clone()));
    if let Some(ref tid) = sel_tid {
        let entry = s
            .team
            .threads
            .entry(tid.clone())
            .or_insert_with(|| ThreadData {
                thread_id: tid.clone(),
                ..ThreadData::default()
            });
        entry.runs.push(RunEntry {
            run_id: String::new(),
            turn_index: entry.runs.len() as u64,
            prompt: message.clone(),
            status: "running".to_owned(),
            summary: String::new(),
            live_line: None,
            started_at: s.now as u64,
            draft_buf: String::new(),
            shown_chars: 0,
            plan: Vec::new(),
            delegations: Vec::new(),
            artifacts: Vec::new(),
            duration_secs: None,
            undoable: 0,
            details_loaded: false,
            approval_note: None,
            approval_id: None,
            steer_notes: Vec::new(),
            last_seq: None,
        });
    }
    s.scroll = 0;
    fx.push(msg::Fx::Team(Fx::StartRun {
        who: target_who,
        thread_id: sel_tid,
        prompt: message,
        req,
    }));
    fx
}

pub fn apply(s: &mut DeskState, m: Msg) -> Vec<msg::Fx> {
    let mut fx = Vec::new();
    match m {
        Msg::ThreadLoaded { thread_id, value } => {
            let mut runs = parse_thread_runs(&value, &s.data.crew);
            let active_run_id = value
                .get("active_run_id")
                .or_else(|| value.pointer("/thread/active_run_id"))
                .and_then(Value::as_str)
                .map(clean_one)
                .filter(|id| !id.is_empty());

            // Preserve existing steer notes, live/streamed fields, and optimistic in-flight runs.
            if let Some(existing) = s.team.threads.get(&thread_id) {
                for r in &mut runs {
                    if let Some(old) = existing.runs.iter().find(|o| o.run_id == r.run_id) {
                        r.steer_notes = old.steer_notes.clone();
                        if r.approval_note.is_none() {
                            r.approval_note = old.approval_note.clone();
                        }
                        if r.live_line.is_none() {
                            r.live_line = old.live_line.clone();
                        }
                        if r.started_at == 0 && old.started_at > 0 {
                            r.started_at = old.started_at;
                        }
                        r.last_seq = match (r.last_seq, old.last_seq) {
                            (Some(a), Some(b)) => Some(a.max(b)),
                            (a, b) => a.or(b),
                        };
                        if !old.draft_buf.is_empty()
                            && (r.draft_buf.is_empty() || old.draft_buf.len() > r.draft_buf.len())
                        {
                            r.draft_buf = old.draft_buf.clone();
                            r.shown_chars = old.shown_chars.min(r.draft_buf.chars().count());
                        }
                    }
                }
                for old in &existing.runs {
                    if old.run_id.is_empty() {
                        runs.push(old.clone());
                    }
                }
            }

            // Load details for the newest 5 runs.
            let start_idx = runs.len().saturating_sub(5);
            for r in runs[start_idx..].iter() {
                if !r.run_id.is_empty() && !r.details_loaded {
                    fx.push(msg::Fx::Team(Fx::LoadRun {
                        thread_id: thread_id.clone(),
                        run_id: r.run_id.clone(),
                    }));
                }
            }

            let td = s
                .team
                .threads
                .entry(thread_id.clone())
                .or_insert_with(|| ThreadData {
                    thread_id: thread_id.clone(),
                    ..ThreadData::default()
                });
            td.runs = runs;
            td.loading = false;

            if let Some(rid) = active_run_id {
                if let Some(wfx) = ensure_watcher(s, &thread_id, &rid) {
                    fx.push(wfx);
                }
            }
        }
        Msg::RunLoaded {
            thread_id,
            run_id,
            value,
        } => {
            let mut parsed = parse_run_entry(&value, &s.data.crew);
            if let Some(run) = active_thread_run_mut(s, &thread_id, &run_id) {
                let notes = run.steer_notes.clone();
                let approval_note = run.approval_note.clone();
                let prev_prompt = run.prompt.clone();
                let prev_summary = run.summary.clone();
                let prev_draft = run.draft_buf.clone();
                let prev_shown_chars = run.shown_chars;
                let prev_live_line = run.live_line.clone();
                let prev_started_at = run.started_at;
                let prev_approval_id = run.approval_id.clone();
                let prev_last_seq = run.last_seq;
                if parsed.run_id.is_empty() {
                    parsed.run_id = run_id.clone();
                }
                if parsed.prompt.is_empty() && !prev_prompt.is_empty() {
                    parsed.prompt = prev_prompt;
                }
                if parsed.summary.is_empty() && !prev_summary.is_empty() {
                    parsed.summary = prev_summary;
                }
                if parsed.draft_buf.is_empty() && !prev_draft.is_empty() {
                    parsed.draft_buf = prev_draft;
                    parsed.shown_chars = parsed.draft_buf.chars().count();
                } else if parsed.is_live() && prev_draft.len() > parsed.draft_buf.len() {
                    parsed.draft_buf = prev_draft;
                    parsed.shown_chars = prev_shown_chars.min(parsed.draft_buf.chars().count());
                }
                if parsed.is_live() {
                    if parsed.live_line.is_none() {
                        parsed.live_line = prev_live_line;
                    }
                    if parsed.started_at == 0 && prev_started_at > 0 {
                        parsed.started_at = prev_started_at;
                    }
                    if parsed.approval_id.is_none() {
                        parsed.approval_id = prev_approval_id;
                    }
                }
                parsed.last_seq = match (parsed.last_seq, prev_last_seq) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
                *run = parsed;
                run.steer_notes = notes;
                if run.approval_note.is_none() {
                    run.approval_note = approval_note;
                }
            }
        }
        Msg::ThreadFilesLoaded { thread_id, files } => {
            let parsed: Vec<(String, String)> = files
                .into_iter()
                .filter_map(|v| {
                    let name = v
                        .get("name")
                        .and_then(Value::as_str)
                        .map(clean_one)
                        .filter(|n| !n.is_empty())?;
                    let role = if v.get("role").and_then(Value::as_str) == Some("produced") {
                        "made"
                    } else {
                        "read"
                    };
                    Some((name, role.to_owned()))
                })
                .collect();
            let td = s
                .team
                .threads
                .entry(thread_id.clone())
                .or_insert_with(|| ThreadData {
                    thread_id,
                    ..ThreadData::default()
                });
            td.files = parsed;
        }
        Msg::MemoryLoaded { bot_id, stats } => {
            if let Some(st) = stats {
                s.team.memory.insert(bot_id, st);
            }
        }
        Msg::StartOk {
            who,
            prompt,
            thread_id,
            run_id,
        } => {
            s.team
                .pending_starts
                .retain(|(w, p)| !(w == &who && p == &prompt));
            let tid = thread_id.unwrap_or_else(|| format!("thread_{run_id}"));
            s.team
                .selected_thread
                .insert(who.clone(), Some(tid.clone()));
            if !s.data.threads.iter().any(|t| t.thread_id == tid) {
                s.data.threads.push(ThreadRow {
                    thread_id: tid.clone(),
                    title: prompt.clone(),
                    active_run_id: Some(run_id.clone()),
                    waiting_approval: false,
                    run_count: 1,
                    updated_at: Some(rows::now_rfc3339()),
                    pinned: false,
                    archived: false,
                    who: who.clone(),
                });
            }
            fx.push(msg::Fx::Core(CoreFx::RefreshSlow));
            let td = s
                .team
                .threads
                .entry(tid.clone())
                .or_insert_with(|| ThreadData {
                    thread_id: tid.clone(),
                    ..ThreadData::default()
                });
            if let Some(opt) = td
                .runs
                .iter_mut()
                .find(|r| r.run_id.is_empty() && r.prompt == prompt)
            {
                opt.run_id = run_id.clone();
            } else if !td.runs.iter().any(|r| r.run_id == run_id) {
                td.runs.push(RunEntry {
                    run_id: run_id.clone(),
                    turn_index: td.runs.len() as u64,
                    prompt,
                    status: "running".to_owned(),
                    summary: String::new(),
                    live_line: None,
                    started_at: s.now as u64,
                    draft_buf: String::new(),
                    shown_chars: 0,
                    plan: Vec::new(),
                    delegations: Vec::new(),
                    artifacts: Vec::new(),
                    duration_secs: None,
                    undoable: 0,
                    details_loaded: false,
                    approval_note: None,
                    approval_id: None,
                    steer_notes: Vec::new(),
                    last_seq: None,
                });
            }
            if let Some(wfx) = ensure_watcher(s, &tid, &run_id) {
                fx.push(wfx);
            }
        }
        Msg::StartFailed { who, prompt, error } => {
            s.team
                .pending_starts
                .retain(|(w, p)| !(w == &who && p == &prompt));
            if let Some(tid) = s.team.selected_thread.get(&who).cloned().flatten() {
                if let Some(td) = s.team.threads.get_mut(&tid) {
                    td.runs
                        .retain(|r| !(r.run_id.is_empty() && r.prompt == prompt));
                }
            }
            s.set_text(prompt);
            s.say(error, Tone::Warn);
        }
        Msg::SteerFailed {
            thread_id,
            run_id,
            note,
            error,
        } => {
            if let Some(run) = active_thread_run_mut(s, &thread_id, &run_id) {
                run.steer_notes.retain(|sn| sn.text != note || sn.applied);
            }
            s.say(error, Tone::Warn);
        }
        Msg::StreamUpdate {
            thread_id,
            run_id,
            update,
        } => match update {
            SupervisedUpdate::Event(ev) => {
                let crew = s.data.crew.clone();
                let now = s.now;
                let (efx, toast, finished_unapplied) =
                    if let Some(run) = active_thread_run_mut(s, &thread_id, &run_id) {
                        if let Some(seq) = ev.seq.filter(|&n| n > 0) {
                            if run.last_seq.is_some_and(|prev| seq <= prev) {
                                return fx;
                            }
                            run.last_seq = Some(seq);
                        }
                        let (efx, toast) = apply_ring_event(run, &ev.event, &ev.data, now, &crew);
                        let unapplied = if matches!(ev.event.as_str(), "done" | "error") {
                            let pending: Vec<String> = run
                                .steer_notes
                                .iter()
                                .filter(|sn| !sn.applied)
                                .map(|sn| sn.text.clone())
                                .collect();
                            for sn in &mut run.steer_notes {
                                sn.applied = true;
                            }
                            Some(pending)
                        } else {
                            None
                        };
                        (efx, toast, unapplied)
                    } else {
                        (Vec::new(), None, None)
                    };
                fx.extend(efx);
                if let Some(t) = toast {
                    s.say(t, Tone::Info);
                }
                if let Some(pending) = finished_unapplied {
                    stop_watcher(s, &run_id);
                    fx.push(msg::Fx::Team(Fx::LoadRun {
                        thread_id: thread_id.clone(),
                        run_id: run_id.clone(),
                    }));
                    let who = s
                        .data
                        .threads
                        .iter()
                        .find(|t| t.thread_id == thread_id)
                        .map(|t| thread_owner(t, &s.data.crew))
                        .unwrap_or_else(|| s.who.clone());
                    let name = s.data.mate_name(&who);
                    for note in pending {
                        s.say(
                            format!("{name} was already finishing, so this is next."),
                            Tone::Info,
                        );
                        let req = start_run_request(s, &who, Some(thread_id.clone()), &note);
                        fx.push(msg::Fx::Team(Fx::StartRun {
                            who: who.clone(),
                            thread_id: Some(thread_id.clone()),
                            prompt: note,
                            req,
                        }));
                    }
                }
            }
            SupervisedUpdate::Gap { .. }
            | SupervisedUpdate::Snapshot(_)
            | SupervisedUpdate::InstanceReset { .. } => {
                fx.push(msg::Fx::Team(Fx::LoadRun { thread_id, run_id }));
            }
            SupervisedUpdate::Reconnecting { .. } => {}
            SupervisedUpdate::Closed => {
                stop_watcher(s, &run_id);
            }
            SupervisedUpdate::Error { message, .. } => {
                stop_watcher(s, &run_id);
                if let Some(run) = active_thread_run_mut(s, &thread_id, &run_id) {
                    run.status = "failed".to_owned();
                    run.summary = clean_one(&message);
                }
            }
        },
        Msg::StreamEnded { run_id, .. } => {
            stop_watcher(s, &run_id);
        }
        Msg::UndoFinished { tone, message } => {
            s.say(message, tone);
        }
    }
    fx
}

pub fn ask(s: &DeskState) -> Option<String> {
    let tid = current_thread_id(s)?;
    let td = s.team.threads.get(&tid)?;
    for run in td.runs.iter().rev() {
        if let Some(a) = s.data.asks.iter().find(|a| {
            run.approval_id.as_deref() == Some(a.id.as_str())
                || (a.run_id.as_deref() == Some(run.run_id.as_str()) && !run.run_id.is_empty())
        }) {
            return Some(a.id.clone());
        }
    }
    None
}

/// For strict/email cards, open Inbox Queue on that draft without setting `shown_card`.
/// For non-strict cards, scroll to the bottom of the conversation.
pub fn reveal(s: &mut DeskState, id: &str) {
    let is_strict = s.data.ask_by_id(id).is_some_and(|a| {
        a.kind == AskKind::Email
            || a.card
                .as_ref()
                .is_some_and(|c| c.is_email_send || c.tier == ApprovalTier::Strict)
    });
    if is_strict {
        let _ = s.go(Room::Inbox, Some(0), None);
        super::inbox::reveal(s, id);
        s.open = true;
    } else {
        s.scroll = 0;
    }
}

pub fn can_type(_s: &DeskState) -> bool {
    true
}

pub fn place(s: &DeskState) -> String {
    format!("team {}", s.who)
}

pub async fn run(fx: Fx, ctx: Ctx) {
    match fx {
        Fx::LoadThread { thread_id } => {
            let Ok(_p) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            match ctx.client.ring_get_thread(&thread_id).await {
                Ok(value) => {
                    let _ = ctx
                        .tx
                        .send(msg::Msg::Team(Msg::ThreadLoaded { thread_id, value }));
                }
                Err(err) => {
                    let _ = ctx.tx.send(msg::Msg::Toast(
                        Tone::Warn,
                        format!("Could not open thread: {err}"),
                    ));
                }
            }
        }
        Fx::LoadRun { thread_id, run_id } => {
            let Ok(_p) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            match ctx.client.ring_get_run(&run_id).await {
                Ok(value) => {
                    let _ = ctx.tx.send(msg::Msg::Team(Msg::RunLoaded {
                        thread_id,
                        run_id,
                        value,
                    }));
                }
                Err(err) => {
                    let _ = ctx.tx.send(msg::Msg::Toast(
                        Tone::Warn,
                        format!("Could not load reply: {err}"),
                    ));
                }
            }
        }
        Fx::LoadThreadFiles { thread_id } => {
            let Ok(_p) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            match ctx.client.ring_thread_files(&thread_id).await {
                Ok(files) => {
                    let _ = ctx
                        .tx
                        .send(msg::Msg::Team(Msg::ThreadFilesLoaded { thread_id, files }));
                }
                Err(err) => {
                    let _ = ctx.tx.send(msg::Msg::Toast(
                        Tone::Warn,
                        format!("Could not load thread files: {err}"),
                    ));
                }
            }
        }
        Fx::LoadMemory { bot_id } => {
            let Ok(_p) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            let stats = ctx
                .client
                .get_memory_v2(Some(&bot_id))
                .await
                .ok()
                .and_then(|v| {
                    let st = v.get("stats")?;
                    let coworker_chars = st.get("coworker_chars")?.as_u64()? as usize;
                    let coworker_cap = st.get("coworker_cap")?.as_u64()? as usize;
                    Some(MemoryStats {
                        coworker_chars,
                        coworker_cap,
                    })
                });
            let _ = ctx
                .tx
                .send(msg::Msg::Team(Msg::MemoryLoaded { bot_id, stats }));
        }
        Fx::StartRun {
            who,
            thread_id,
            prompt,
            req,
        } => {
            let Ok(_p) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            match ctx.client.ring_start_run(&req).await {
                Ok(resp) => {
                    let _ = ctx.tx.send(msg::Msg::Team(Msg::StartOk {
                        who,
                        prompt,
                        thread_id: resp.thread_id.or(thread_id),
                        run_id: resp.run_id,
                    }));
                }
                Err(err) => {
                    let _ = ctx.tx.send(msg::Msg::Team(Msg::StartFailed {
                        who,
                        prompt,
                        error: format!("Could not start that: {err}"),
                    }));
                }
            }
        }
        Fx::SteerRun {
            thread_id,
            run_id,
            note,
        } => {
            let Ok(_p) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            if let Err(err) = ctx
                .client
                .ring_steer_run(&run_id, "note", Some(&note))
                .await
            {
                let _ = ctx.tx.send(msg::Msg::Team(Msg::SteerFailed {
                    thread_id,
                    run_id,
                    note,
                    error: format!("Could not send note: {err}"),
                }));
            }
        }
        Fx::ResumeRun { thread_id, run_id } => {
            let Ok(_p) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            match ctx.client.ring_resume_run(&run_id).await {
                Ok(value) => {
                    let _ = ctx.tx.send(msg::Msg::Team(Msg::RunLoaded {
                        thread_id,
                        run_id,
                        value,
                    }));
                }
                Err(err) => {
                    let _ = ctx.tx.send(msg::Msg::Toast(
                        Tone::Warn,
                        format!("Could not continue: {err}"),
                    ));
                }
            }
        }
        Fx::UndoRun { run_id } => {
            let Ok(_p) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            match ctx.client.ring_list_undo().await {
                Ok(mut list) => {
                    list.sort_by(|a, b| b.created_at.cmp(&a.created_at));
                    let Some(entry) = list.into_iter().find(|j| j.run_id == run_id) else {
                        let _ = ctx.tx.send(msg::Msg::Team(Msg::UndoFinished {
                            tone: Tone::Info,
                            message: "There is nothing to undo.".to_owned(),
                        }));
                        return;
                    };
                    match ctx.client.ring_undo(&entry.journal_id).await {
                        Ok(res) if res.failed.is_empty() => {
                            let _ = ctx.tx.send(msg::Msg::Team(Msg::UndoFinished {
                                tone: Tone::Ok,
                                message: format!("Undone. {} changes went back.", res.undone),
                            }));
                        }
                        Ok(res) => {
                            let _ = ctx.tx.send(msg::Msg::Team(Msg::UndoFinished {
                                tone: Tone::Warn,
                                message: format!(
                                    "{} changes could not be undone. Look in System, Activity.",
                                    res.failed.len()
                                ),
                            }));
                        }
                        Err(err) => {
                            let _ = ctx.tx.send(msg::Msg::Team(Msg::UndoFinished {
                                tone: Tone::Warn,
                                message: format!("Undo failed: {err}"),
                            }));
                        }
                    }
                }
                Err(err) => {
                    let _ = ctx.tx.send(msg::Msg::Team(Msg::UndoFinished {
                        tone: Tone::Warn,
                        message: format!("Undo failed: {err}"),
                    }));
                }
            }
        }
        Fx::WatchRun {
            thread_id,
            run_id,
            after,
            cancel,
        } => {
            // Event streams do not take a permit from `ctx.gate`.
            let (stx, mut srx) = mpsc::unbounded_channel();
            let tx_fwd = ctx.tx.clone();
            let tid = thread_id.clone();
            let rid = run_id.clone();
            let fwd = tokio::spawn(async move {
                while let Some(update) = srx.recv().await {
                    if tx_fwd
                        .send(msg::Msg::Team(Msg::StreamUpdate {
                            thread_id: tid.clone(),
                            run_id: rid.clone(),
                            update,
                        }))
                        .is_err()
                    {
                        break;
                    }
                }
            });
            let _ = ctx
                .client
                .ring_stream_events_supervised(
                    &run_id,
                    after,
                    ReconnectPolicy {
                        initial_delay: Duration::from_millis(250),
                        max_delay: Duration::from_secs(5),
                        multiplier: 2,
                        max_attempts: None,
                    },
                    cancel,
                    stx,
                )
                .await;
            let _ = fwd.await;
            let _ = ctx
                .tx
                .send(msg::Msg::Team(Msg::StreamEnded { thread_id, run_id }));
        }
    }
}
