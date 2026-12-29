//! Library room (Order 07): Vault (notes, backlinks, graph, search), Files, Evidence, and Memory.

use super::super::canvas::{Canvas, Ink, Rgb};
use super::super::chrome;
use super::super::kit;
use super::super::msg::{self, Key, Room, Tone};
use super::super::net::Ctx;
use super::super::state::DeskState;
use super::super::text;
use super::pane;
use crate::cli_output::{sanitize_multiline_text, sanitize_terminal_text};
use crate::daemon_client::vault::{
    VaultBacklinkRow, VaultGraphResponse, VaultNoteResponse, VaultSearchHit, VaultTreeScope,
};
use serde_json::Value;
use sovereign_types::KbHit;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

const BLOCKED_EXTENSIONS: &[&str] = &[
    "exe", "com", "bat", "cmd", "ps1", "vbs", "js", "msi", "scr", "lnk", "url", "reg", "hta", "sh",
];
const MAX_GRAPH_NODES: usize = 60;
const GRAPH_ITERS: usize = 200;
const DOUBLE_PRESS_SECS: f64 = 3.0;
const VAULT_EMPTY: &str = "No notes yet. MAOS writes one for each day it works with your files.";
const EVIDENCE_PROMPT: &str = "What do you want to prove?";
const EVIDENCE_EMPTY: &str = "Nothing in your files about this.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultItem {
    pub path: String,
    pub scope: String,
    pub title: String,
    pub date: Option<String>,
    pub anomaly_count: u64,
    pub tags: Vec<String>,
    pub snippet: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultGroup {
    pub header: String,
    pub scope: String,
    pub items: Vec<VaultItem>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GraphNode {
    pub id: String,
    pub label: String,
    pub scope: String,
    pub degree: usize,
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GraphLayout {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<(usize, usize)>,
    pub total_nodes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryEntry {
    pub id: i64,
    pub target: String, // strictly "about_me" or "coworker"
    pub kind: String,
    pub value: String,
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct State {
    // Vault
    pub vault_loaded: bool,
    pub vault_groups: Vec<VaultGroup>,
    pub vault_search_hits: Vec<VaultSearchHit>,
    pub vault_selected: usize,
    pub vault_note: Option<VaultNoteResponse>,
    pub vault_backlinks: Vec<VaultBacklinkRow>,
    pub vault_graph: Option<GraphLayout>,
    pub graph_selected: usize,
    pub filter_active: bool,
    pub filter_text: String,
    // Files
    pub files_selected: usize,
    pub artifact_preview: Option<(String, String, bool)>, // (artifact_id, text, truncated)
    // Evidence
    pub evidence_query: String,
    pub evidence_hits: Vec<KbHit>,
    pub evidence_searched: bool,
    pub evidence_selected: usize,
    // Memory
    pub memory_loaded: bool,
    pub memory_coworker: Option<String>,
    pub about_me: Vec<MemoryEntry>,
    pub coworker_memory: Vec<MemoryEntry>,
    pub coworker_chars: usize,
    pub coworker_cap: usize,
    pub memory_selected: usize,
    pub forget_armed: Option<(i64, String, f64)>, // (id, target, armed_at)
    pub detail_scroll: i32,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    SelectRow(usize),
    OpenNote(String),
    ToggleGraph,
    OpenFile(usize),
    SaveFile(usize),
    ForgetMemory(i64, String),
}

#[derive(Debug, Clone)]
pub enum Fx {
    LoadVaultTree,
    LoadVaultNote(String),
    LoadVaultGraph,
    SearchVault(String),
    LoadArtifactPreview(String),
    SaveArtifact { id: String, fallback_name: String },
    OpenLocalFile(String),
    SearchKb(String),
    LoadMemory { coworker_id: Option<String> },
    DeleteMemory { id: i64, target: String },
}

#[derive(Debug, Clone)]
pub enum Msg {
    VaultTree(Result<Vec<VaultTreeScope>, String>),
    VaultNote {
        note: Result<Box<VaultNoteResponse>, String>,
        backlinks: Vec<VaultBacklinkRow>,
    },
    VaultGraph(Result<VaultGraphResponse, String>),
    VaultSearch(Result<Vec<VaultSearchHit>, String>),
    ArtifactPreview {
        id: String,
        text: String,
        truncated: bool,
    },
    FileSaved(String),
    KbResults(Result<Vec<KbHit>, String>),
    Memory {
        coworker_id: Option<String>,
        value: Result<Value, String>,
    },
    MemoryDeleted {
        id: i64,
        target: String,
        result: Result<(), String>,
    },
}

/// Strictly validate memory deletion target (`"about_me"` or `"coworker"` only).
pub fn validate_memory_target(target: &str) -> Result<&'static str, &'static str> {
    match target.trim() {
        "about_me" => Ok("about_me"),
        "coworker" => Ok("coworker"),
        _ => Err("invalid memory target"),
    }
}

/// Return true if `path` has a blocked executable/script extension.
pub fn is_blocked_program(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let lower = ext.to_ascii_lowercase();
    BLOCKED_EXTENSIONS.contains(&lower.as_str())
}

/// Build an OS file-opener `Command` directly with separate arguments (never through a shell).
/// Refuses executable/script extensions.
pub fn build_open_command(path: &Path) -> Result<Command, &'static str> {
    if is_blocked_program(path) {
        return Err("Programs are not opened from here.");
    }
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("rundll32");
        cmd.arg("url.dll,FileProtocolHandler").arg(path);
        Ok(cmd)
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("open");
        cmd.arg(path);
        Ok(cmd)
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let mut cmd = Command::new("xdg-open");
        cmd.arg(path);
        Ok(cmd)
    }
}

/// Compute a non-overwriting path in `dir`, appending ` (2)`, ` (3)`, etc. before the extension.
pub fn unique_download_path(dir: &Path, filename: &str) -> PathBuf {
    let safe_name = sanitize_terminal_text(filename);
    let base_name = Path::new(&safe_name)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or("download");
    let first = dir.join(base_name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match base_name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (base_name, String::new()),
    };
    let mut n = 2usize;
    loop {
        let candidate = dir.join(format!("{stem} ({n}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
        n += 1;
    }
}

/// Parse the real `/api/memory` v2 response (`about_me`, `coworker_memory.{always,relevant}`, `stats`).
pub fn parse_memory_v2(val: &Value) -> (Vec<MemoryEntry>, Vec<MemoryEntry>, usize, usize) {
    let parse_row = |v: &Value, target: &str| -> Option<MemoryEntry> {
        let id = v.get("id").and_then(Value::as_i64)?;
        let value = v
            .get("value")
            .and_then(Value::as_str)
            .map(sanitize_terminal_text)
            .unwrap_or_default();
        let kind = v
            .get("kind")
            .or_else(|| v.get("category"))
            .and_then(Value::as_str)
            .map(sanitize_terminal_text)
            .unwrap_or_default();
        let expires_at = v
            .get("expires_at")
            .and_then(Value::as_str)
            .map(sanitize_terminal_text)
            .filter(|s| !s.is_empty());
        Some(MemoryEntry {
            id,
            target: target.to_owned(),
            kind,
            value,
            expires_at,
        })
    };

    let about_me = val
        .get("about_me")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| parse_row(v, "about_me"))
                .collect()
        })
        .unwrap_or_default();

    let mut coworker = Vec::new();
    if let Some(cm) = val.get("coworker_memory") {
        for group_key in ["always", "relevant"] {
            if let Some(arr) = cm.get(group_key).and_then(Value::as_array) {
                for v in arr {
                    if let Some(entry) = parse_row(v, "coworker") {
                        coworker.push(entry);
                    }
                }
            }
        }
    }

    let stats = val.get("stats");
    let chars = stats
        .and_then(|s| s.get("coworker_chars"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let cap = stats
        .and_then(|s| s.get("coworker_cap"))
        .and_then(Value::as_u64)
        .unwrap_or(2400) as usize;

    (about_me, coworker, chars, cap)
}

/// Deterministic force-directed graph layout (no RNG):
/// - Caps at 60 nodes by `degree` desc (ties by `id` asc)
/// - Starts on a circle in `id` order
/// - Runs 200 iterations: repel `0.02 / d²`, pull edges `(d - 0.18) * 0.1`, center pull `0.01`, clamp `[0, 1]`
pub fn layout_graph(resp: &VaultGraphResponse) -> GraphLayout {
    let total_nodes = resp.nodes.len();
    if total_nodes == 0 {
        return GraphLayout {
            nodes: Vec::new(),
            edges: Vec::new(),
            total_nodes: 0,
        };
    }

    let mut parsed_nodes: Vec<GraphNode> = resp
        .nodes
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let id = v
                .get("id")
                .or_else(|| v.get("path"))
                .and_then(Value::as_str)
                .map(sanitize_terminal_text)
                .unwrap_or_else(|| format!("n{i}"));
            let label = v
                .get("title")
                .or_else(|| v.get("label"))
                .and_then(Value::as_str)
                .map(sanitize_terminal_text)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| note_title_from_path(&id));
            let scope = v
                .get("scope")
                .and_then(Value::as_str)
                .map(sanitize_terminal_text)
                .unwrap_or_else(|| "_company".to_owned());
            let degree = v.get("degree").and_then(Value::as_u64).unwrap_or(0) as usize;
            GraphNode {
                id,
                label,
                scope,
                degree,
                x: 0.5,
                y: 0.5,
            }
        })
        .collect();

    parsed_nodes.sort_by(|a, b| b.degree.cmp(&a.degree).then_with(|| a.id.cmp(&b.id)));
    parsed_nodes.truncate(MAX_GRAPH_NODES);
    parsed_nodes.sort_by(|a, b| a.id.cmp(&b.id));

    let n = parsed_nodes.len();
    let idx_map: HashMap<String, usize> = parsed_nodes
        .iter()
        .enumerate()
        .map(|(i, node)| (node.id.clone(), i))
        .collect();

    let mut edges = Vec::new();
    for ev in &resp.edges {
        let a_id = ev
            .get("source")
            .or_else(|| ev.get("from"))
            .and_then(Value::as_str);
        let b_id = ev
            .get("target")
            .or_else(|| ev.get("to"))
            .and_then(Value::as_str);
        if let (Some(a_s), Some(b_s)) = (a_id, b_id) {
            if let (Some(&ai), Some(&bi)) = (idx_map.get(a_s), idx_map.get(b_s)) {
                if ai != bi {
                    edges.push((ai, bi));
                }
            }
        }
    }

    // Place on circle in id order.
    for (i, node) in parsed_nodes.iter_mut().enumerate() {
        let angle = std::f64::consts::TAU * (i as f64) / (n.max(1) as f64);
        node.x = 0.5 + 0.35 * angle.cos();
        node.y = 0.5 + 0.35 * angle.sin();
    }

    if n > 1 {
        let mut dx = vec![0.0f64; n];
        let mut dy = vec![0.0f64; n];
        for _ in 0..GRAPH_ITERS {
            dx.fill(0.0);
            dy.fill(0.0);
            for i in 0..n {
                for j in (i + 1)..n {
                    let rx = parsed_nodes[i].x - parsed_nodes[j].x;
                    let ry = parsed_nodes[i].y - parsed_nodes[j].y;
                    let dist_sq = (rx * rx + ry * ry).max(0.0001);
                    let dist = dist_sq.sqrt();
                    let force = (0.02 / dist_sq).min(0.2);
                    let fx = force * rx / dist;
                    let fy = force * ry / dist;
                    dx[i] += fx;
                    dy[i] += fy;
                    dx[j] -= fx;
                    dy[j] -= fy;
                }
            }
            for &(ai, bi) in &edges {
                let rx = parsed_nodes[bi].x - parsed_nodes[ai].x;
                let ry = parsed_nodes[bi].y - parsed_nodes[ai].y;
                let dist = (rx * rx + ry * ry).sqrt().max(0.001);
                let pull = (dist - 0.18) * 0.1;
                let fx = pull * rx / dist;
                let fy = pull * ry / dist;
                dx[ai] += fx;
                dy[ai] += fy;
                dx[bi] -= fx;
                dy[bi] -= fy;
            }
            for i in 0..n {
                dx[i] += (0.5 - parsed_nodes[i].x) * 0.01;
                dy[i] += (0.5 - parsed_nodes[i].y) * 0.01;
                parsed_nodes[i].x = (parsed_nodes[i].x + dx[i].clamp(-0.08, 0.08)).clamp(0.0, 1.0);
                parsed_nodes[i].y = (parsed_nodes[i].y + dy[i].clamp(-0.08, 0.08)).clamp(0.0, 1.0);
            }
        }
    }

    GraphLayout {
        nodes: parsed_nodes,
        edges,
        total_nodes,
    }
}

fn scope_header(scope: &str) -> String {
    if scope == "_company" {
        return "Company".to_owned();
    }
    let mut chars = scope.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_ascii_uppercase(), chars.as_str()),
        None => "General".to_owned(),
    }
}

fn note_title_from_path(path: &str) -> String {
    let base = path.replace('\\', "/");
    let file = base.rsplit('/').next().unwrap_or(&base);
    file.strip_suffix(".md").unwrap_or(file).to_owned()
}

fn strip_frontmatter(md: &str) -> &str {
    let Some(after_open) = md
        .strip_prefix("---\n")
        .or_else(|| md.strip_prefix("---\r\n"))
    else {
        return md;
    };
    if let Some(end) = after_open.find("\n---") {
        let rest = &after_open[end + 4..];
        return rest.trim_start_matches(['\r', '\n']);
    }
    md
}

fn format_date_short(date: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let parts: Vec<&str> = date.split('-').collect();
    if parts.len() == 3 {
        if let (Ok(m), Ok(d)) = (parts[1].parse::<usize>(), parts[2].parse::<u32>()) {
            if let Some(name) = MONTHS.get(m.saturating_sub(1)) {
                return format!("{d} {name}");
            }
        }
    }
    date.to_owned()
}

pub fn enter(s: &mut DeskState) -> Vec<msg::Fx> {
    let tab = s.tab[Room::Library.idx()];
    match tab {
        0 => {
            if !s.library.vault_loaded {
                vec![msg::Fx::Library(Fx::LoadVaultTree)]
            } else if s.data.vault_graph_open && s.library.vault_graph.is_none() {
                vec![msg::Fx::Library(Fx::LoadVaultGraph)]
            } else {
                Vec::new()
            }
        }
        3 => {
            let cid = s.data.crew.first().map(|m| m.id.clone());
            vec![msg::Fx::Library(Fx::LoadMemory { coworker_id: cid })]
        }
        _ => Vec::new(),
    }
}

pub fn poll(_s: &mut DeskState) -> Vec<msg::Fx> {
    Vec::new()
}

fn vault_flat(s: &DeskState) -> Vec<&VaultItem> {
    let needle = s.library.filter_text.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    for g in &s.library.vault_groups {
        for it in &g.items {
            if needle.is_empty()
                || it.title.to_ascii_lowercase().contains(&needle)
                || it.path.to_ascii_lowercase().contains(&needle)
            {
                out.push(it);
            }
        }
    }
    out
}

fn memory_flat(s: &DeskState) -> Vec<&MemoryEntry> {
    let mut out = Vec::with_capacity(s.library.about_me.len() + s.library.coworker_memory.len());
    out.extend(s.library.about_me.iter());
    out.extend(s.library.coworker_memory.iter());
    out
}

pub fn key(s: &mut DeskState, k: &Key) -> Option<Vec<msg::Fx>> {
    let tab = s.tab[Room::Library.idx()];

    // Vault filter mode.
    if tab == 0 && s.library.filter_active {
        match k {
            Key::Esc => {
                s.library.filter_active = false;
                s.library.filter_text.clear();
                s.library.vault_search_hits.clear();
            }
            Key::Enter => {
                s.library.filter_active = false;
                let q = s.library.filter_text.trim().to_owned();
                if !q.is_empty() {
                    return Some(vec![msg::Fx::Library(Fx::SearchVault(q))]);
                }
            }
            Key::Backspace => {
                s.library.filter_text.pop();
            }
            Key::Char(ch) if *ch >= ' ' => {
                s.library.filter_text.push(*ch);
            }
            _ => {}
        }
        return Some(Vec::new());
    }

    match k {
        Key::Up => {
            s.library.forget_armed = None;
            s.library.detail_scroll = 0;
            match tab {
                0 if s.data.vault_graph_open => {
                    s.library.graph_selected = s.library.graph_selected.saturating_sub(1);
                }
                0 => {
                    s.library.vault_selected = s.library.vault_selected.saturating_sub(1);
                    return Some(load_selected_vault_note(s));
                }
                1 => {
                    s.library.files_selected = s.library.files_selected.saturating_sub(1);
                    return Some(load_selected_artifact_preview(s));
                }
                2 => {
                    s.library.evidence_selected = s.library.evidence_selected.saturating_sub(1);
                }
                3 => {
                    s.library.memory_selected = s.library.memory_selected.saturating_sub(1);
                }
                _ => {}
            }
            Some(Vec::new())
        }
        Key::Down => {
            s.library.forget_armed = None;
            s.library.detail_scroll = 0;
            match tab {
                0 if s.data.vault_graph_open => {
                    let max = s
                        .library
                        .vault_graph
                        .as_ref()
                        .map(|g| g.nodes.len().saturating_sub(1))
                        .unwrap_or(0);
                    s.library.graph_selected = (s.library.graph_selected + 1).min(max);
                }
                0 => {
                    let max = vault_flat(s).len().saturating_sub(1);
                    s.library.vault_selected = (s.library.vault_selected + 1).min(max);
                    return Some(load_selected_vault_note(s));
                }
                1 => {
                    let max = s.data.files.len().saturating_sub(1);
                    s.library.files_selected = (s.library.files_selected + 1).min(max);
                    return Some(load_selected_artifact_preview(s));
                }
                2 => {
                    let max = s.library.evidence_hits.len().saturating_sub(1);
                    s.library.evidence_selected = (s.library.evidence_selected + 1).min(max);
                }
                3 => {
                    let max = memory_flat(s).len().saturating_sub(1);
                    s.library.memory_selected = (s.library.memory_selected + 1).min(max);
                }
                _ => {}
            }
            Some(Vec::new())
        }
        Key::Char('/') if tab == 0 && s.text.is_empty() => {
            s.library.filter_active = true;
            Some(Vec::new())
        }
        Key::Enter if tab == 0 && s.data.vault_graph_open => {
            if let Some(ref g) = s.library.vault_graph {
                if let Some(node) = g.nodes.get(s.library.graph_selected) {
                    let path = node.id.clone();
                    s.data.vault_graph_open = false;
                    return Some(vec![msg::Fx::Library(Fx::LoadVaultNote(path))]);
                }
            }
            Some(Vec::new())
        }
        Key::Enter if tab == 0 && s.text.is_empty() => {
            s.open = true;
            Some(load_selected_vault_note(s))
        }
        Key::Char('o') if tab == 1 && s.text.is_empty() => {
            if !s.data.local {
                s.say("Files can only be opened on this computer.", Tone::Warn);
                return Some(Vec::new());
            }
            if let Some(file) = s.data.files.get(s.library.files_selected) {
                let p = Path::new(&file.vpath);
                if is_blocked_program(p) {
                    s.say("Programs are not opened from here.", Tone::Warn);
                    return Some(Vec::new());
                }
                return Some(vec![msg::Fx::Library(Fx::OpenLocalFile(
                    file.vpath.clone(),
                ))]);
            }
            Some(Vec::new())
        }
        Key::Char('s') if tab == 1 && s.text.is_empty() => {
            if let Some(file) = s.data.files.get(s.library.files_selected) {
                if let Some(ref aid) = file.artifact_id {
                    return Some(vec![msg::Fx::Library(Fx::SaveArtifact {
                        id: aid.clone(),
                        fallback_name: file.name.clone(),
                    })]);
                }
            }
            Some(Vec::new())
        }
        Key::Char('d') if tab == 3 && s.text.is_empty() => {
            let Some(entry) = memory_flat(s)
                .get(s.library.memory_selected)
                .copied()
                .cloned()
            else {
                return Some(Vec::new());
            };
            let Ok(target) = validate_memory_target(&entry.target) else {
                s.say("Cannot forget this memory entry.", Tone::Warn);
                return Some(Vec::new());
            };
            if let Some((armed_id, ref armed_target, at)) = s.library.forget_armed {
                if armed_id == entry.id && armed_target == target && s.now - at <= DOUBLE_PRESS_SECS
                {
                    s.library.forget_armed = None;
                    return Some(vec![msg::Fx::Library(Fx::DeleteMemory {
                        id: entry.id,
                        target: target.to_owned(),
                    })]);
                }
            }
            s.library.forget_armed = Some((entry.id, target.to_owned(), s.now));
            s.say("Press d again to forget this.", Tone::Warn);
            Some(Vec::new())
        }
        Key::PgUp => {
            s.library.detail_scroll = s.library.detail_scroll.saturating_sub(10);
            Some(Vec::new())
        }
        Key::PgDn => {
            s.library.detail_scroll = s.library.detail_scroll.saturating_add(10);
            Some(Vec::new())
        }
        _ => None,
    }
}

fn load_selected_vault_note(s: &DeskState) -> Vec<msg::Fx> {
    if let Some(item) = vault_flat(s).get(s.library.vault_selected).copied() {
        vec![msg::Fx::Library(Fx::LoadVaultNote(item.path.clone()))]
    } else {
        Vec::new()
    }
}

fn load_selected_artifact_preview(s: &DeskState) -> Vec<msg::Fx> {
    if let Some(file) = s.data.files.get(s.library.files_selected) {
        if let Some(ref aid) = file.artifact_id {
            return vec![msg::Fx::Library(Fx::LoadArtifactPreview(aid.clone()))];
        }
    }
    Vec::new()
}

pub fn act(s: &mut DeskState, a: Act) -> Vec<msg::Fx> {
    match a {
        Act::SelectRow(idx) => {
            s.library.forget_armed = None;
            s.library.detail_scroll = 0;
            let tab = s.tab[Room::Library.idx()];
            match tab {
                0 => {
                    s.library.vault_selected = idx;
                    s.open = true;
                    load_selected_vault_note(s)
                }
                1 => {
                    s.library.files_selected = idx;
                    s.open = true;
                    load_selected_artifact_preview(s)
                }
                2 => {
                    s.library.evidence_selected = idx;
                    s.open = true;
                    Vec::new()
                }
                3 => {
                    s.library.memory_selected = idx;
                    s.open = true;
                    Vec::new()
                }
                _ => Vec::new(),
            }
        }
        Act::OpenNote(path) => {
            s.data.vault_graph_open = false;
            vec![msg::Fx::Library(Fx::LoadVaultNote(path))]
        }
        Act::ToggleGraph => {
            s.data.vault_graph_open = !s.data.vault_graph_open;
            if s.data.vault_graph_open && s.library.vault_graph.is_none() {
                vec![msg::Fx::Library(Fx::LoadVaultGraph)]
            } else {
                Vec::new()
            }
        }
        Act::OpenFile(idx) => {
            if let Some(file) = s.data.files.get(idx) {
                if !s.data.local {
                    s.say("Files can only be opened on this computer.", Tone::Warn);
                    return Vec::new();
                }
                if is_blocked_program(Path::new(&file.vpath)) {
                    s.say("Programs are not opened from here.", Tone::Warn);
                    return Vec::new();
                }
                return vec![msg::Fx::Library(Fx::OpenLocalFile(file.vpath.clone()))];
            }
            Vec::new()
        }
        Act::SaveFile(idx) => {
            if let Some(file) = s.data.files.get(idx) {
                if let Some(ref aid) = file.artifact_id {
                    return vec![msg::Fx::Library(Fx::SaveArtifact {
                        id: aid.clone(),
                        fallback_name: file.name.clone(),
                    })];
                }
            }
            Vec::new()
        }
        Act::ForgetMemory(id, target) => {
            if let Ok(valid) = validate_memory_target(&target) {
                return vec![msg::Fx::Library(Fx::DeleteMemory {
                    id,
                    target: valid.to_owned(),
                })];
            }
            Vec::new()
        }
    }
}

pub fn wheel(s: &mut DeskState, d: i32) -> Vec<msg::Fx> {
    s.library.detail_scroll = (s.library.detail_scroll + d * 3).max(0);
    Vec::new()
}

pub fn submit(s: &mut DeskState, text_in: String) -> Vec<msg::Fx> {
    let trimmed = text_in.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let tab = s.tab[Room::Library.idx()];
    if tab == 2 {
        s.library.evidence_query = sanitize_terminal_text(trimmed);
        s.library.evidence_searched = true;
        s.library.evidence_selected = 0;
        return vec![msg::Fx::Library(Fx::SearchKb(trimmed.to_owned()))];
    }
    if tab == 0 {
        let who = if s.data.crew.iter().any(|m| m.id == "librarian") {
            "librarian"
        } else {
            "lead"
        };
        let prompt = if let Some(ref note) = s.library.vault_note {
            let title = note
                .title
                .as_deref()
                .filter(|t| !t.trim().is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| note_title_from_path(&note.path));
            format!("About the note “{title}” ({}): {trimmed}", note.path)
        } else {
            trimmed.to_owned()
        };
        return super::start_message(s, who, prompt);
    }
    Vec::new()
}

pub fn apply(s: &mut DeskState, m: Msg) -> Vec<msg::Fx> {
    match m {
        Msg::VaultTree(Ok(scopes)) => {
            s.library.vault_loaded = true;
            s.library.error = None;
            let mut groups = Vec::with_capacity(scopes.len());
            for sc in scopes {
                let mut items: Vec<VaultItem> = sc
                    .nodes
                    .iter()
                    .filter_map(|v| {
                        let path = v
                            .get("path")
                            .and_then(Value::as_str)
                            .map(sanitize_terminal_text)?;
                        let title = v
                            .get("title")
                            .and_then(Value::as_str)
                            .map(sanitize_terminal_text)
                            .filter(|t| !t.is_empty())
                            .unwrap_or_else(|| note_title_from_path(&path));
                        let date = v
                            .get("date")
                            .and_then(Value::as_str)
                            .map(sanitize_terminal_text)
                            .filter(|d| !d.is_empty());
                        let anomaly_count =
                            v.get("anomaly_count").and_then(Value::as_u64).unwrap_or(0);
                        let tags = v
                            .get("tags")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(sanitize_terminal_text)
                                    .collect()
                            })
                            .unwrap_or_default();
                        Some(VaultItem {
                            path,
                            scope: sc.scope.clone(),
                            title,
                            date,
                            anomaly_count,
                            tags,
                            snippet: None,
                        })
                    })
                    .collect();
                items.sort_by(|a, b| match (&a.date, &b.date) {
                    (Some(da), Some(db)) => db.cmp(da),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => a
                        .title
                        .to_ascii_lowercase()
                        .cmp(&b.title.to_ascii_lowercase()),
                });
                groups.push(VaultGroup {
                    header: scope_header(&sc.scope),
                    scope: sc.scope,
                    items,
                });
            }
            s.library.vault_groups = groups;
            if s.library.vault_note.is_none() {
                return load_selected_vault_note(s);
            }
            Vec::new()
        }
        Msg::VaultTree(Err(err)) => {
            s.library.vault_loaded = true;
            s.library.error = Some(sanitize_terminal_text(&err));
            Vec::new()
        }
        Msg::VaultNote { note, backlinks } => {
            match note {
                Ok(n) => {
                    s.library.vault_note = Some(*n);
                    s.library.vault_backlinks = backlinks;
                }
                Err(err) => {
                    s.library.error = Some(sanitize_terminal_text(&err));
                }
            }
            Vec::new()
        }
        Msg::VaultGraph(Ok(resp)) => {
            s.library.vault_graph = Some(layout_graph(&resp));
            s.library.graph_selected = 0;
            Vec::new()
        }
        Msg::VaultGraph(Err(err)) => {
            s.say(sanitize_terminal_text(&err), Tone::Warn);
            Vec::new()
        }
        Msg::VaultSearch(Ok(hits)) => {
            s.library.vault_search_hits = hits;
            Vec::new()
        }
        Msg::VaultSearch(Err(err)) => {
            s.say(sanitize_terminal_text(&err), Tone::Warn);
            Vec::new()
        }
        Msg::ArtifactPreview {
            id,
            text,
            truncated,
        } => {
            s.library.artifact_preview = Some((id, sanitize_multiline_text(&text), truncated));
            Vec::new()
        }
        Msg::FileSaved(path) => {
            s.say(
                format!("Saved to {}", sanitize_terminal_text(&path)),
                Tone::Ok,
            );
            Vec::new()
        }
        Msg::KbResults(Ok(hits)) => {
            s.library.evidence_hits = hits;
            s.library.evidence_selected = 0;
            Vec::new()
        }
        Msg::KbResults(Err(err)) => {
            s.say(sanitize_terminal_text(&err), Tone::Warn);
            Vec::new()
        }
        Msg::Memory { coworker_id, value } => {
            s.library.memory_loaded = true;
            s.library.memory_coworker = coworker_id;
            match value {
                Ok(val) => {
                    let (about, coworker, chars, cap) = parse_memory_v2(&val);
                    s.library.about_me = about;
                    s.library.coworker_memory = coworker;
                    s.library.coworker_chars = chars;
                    s.library.coworker_cap = cap;
                }
                Err(err) => {
                    s.library.error = Some(sanitize_terminal_text(&err));
                }
            }
            Vec::new()
        }
        Msg::MemoryDeleted { id, target, result } => {
            match result {
                Ok(()) => {
                    if target == "about_me" {
                        s.library.about_me.retain(|e| e.id != id);
                    } else if target == "coworker" {
                        s.library.coworker_memory.retain(|e| e.id != id);
                    }
                    s.say("Forgotten.", Tone::Ok);
                }
                Err(err) => s.say(sanitize_terminal_text(&err), Tone::Warn),
            }
            Vec::new()
        }
    }
}

pub fn ask(_s: &DeskState) -> Option<String> {
    None
}

pub fn reveal(_s: &mut DeskState, _id: &str) {}

pub fn can_type(s: &DeskState) -> bool {
    let narrow = s.size.0 < 84;
    let tab = s.tab[Room::Library.idx()];
    (tab == 0 || tab == 2) && (!narrow || s.open || tab == 2)
}

pub fn place(s: &DeskState) -> String {
    let tab = Room::Library
        .tabs()
        .get(s.tab[Room::Library.idx()])
        .copied()
        .unwrap_or("Vault");
    format!("library {tab}")
}

/// Own split-pane renderer for Library (never shared with `inbox.rs`).
pub fn draw(c: &mut Canvas<msg::Act>, s: &mut DeskState) {
    let w = c.w;
    let h = c.h;
    let tones = s.tones;
    let tab = s.tab[Room::Library.idx()];
    let one = w < 84;
    let lw = if !one {
        50.min((w as f64 * 0.36).floor() as i32)
    } else if s.open {
        0
    } else {
        w
    };

    if lw > 0 {
        let list_bg = if lw < w { tones.side } else { tones.canvas };
        c.fill(0, 1, lw, h - 2, list_bg);
        pane::frame(c, lw);
        let tab_items: Vec<(&str, msg::Act)> = Room::Library
            .tabs()
            .iter()
            .enumerate()
            .map(|(i, n)| (*n, msg::Act::Tab(Room::Library, i)))
            .collect();
        kit::tabs(c, 3, 2, &tab_items, tab, tones.accent);
        match tab {
            0 => draw_vault_list(c, s, lw, h, list_bg),
            1 => draw_files_list(c, s, lw, h, list_bg),
            2 => draw_evidence_list(c, s, lw, h, list_bg),
            3 => draw_memory_list(c, s, lw, h, list_bg),
            _ => {}
        }
    } else {
        pane::frame(c, 0);
    }

    if lw >= w {
        chrome::hints(
            c,
            &[
                ("↑↓", "move"),
                ("← →", "section"),
                ("enter", "open"),
                ("ctrl k", "anything"),
            ],
        );
        return;
    }

    // The rail describes the open note, so it stays away until there is one.
    let rw = if tab == 0 && w >= 126 && s.library.vault_note.is_some() {
        32
    } else {
        0
    };
    let dx = lw + 4;
    let dw = (w - lw - rw - 8).clamp(10, 100);
    let heading = match tab {
        0 if s.data.vault_graph_open => "Graph",
        0 => "Note",
        1 => "File",
        2 => "Passage",
        _ => "Memory",
    };
    pane::title(c, dx, dw, heading);

    match tab {
        0 => {
            if s.data.vault_graph_open {
                draw_vault_graph(c, s, lw + 1, 3, w - lw - rw - 1, h - 5);
            } else {
                let bottom = chrome::composer(
                    c,
                    s,
                    dx,
                    h - 2,
                    dw,
                    Some(if s.data.crew.iter().any(|m| m.id == "librarian") {
                        "librarian"
                    } else {
                        "lead"
                    }),
                    "Ask a coworker about this note…",
                ) - 1;
                draw_vault_detail(c, s, dx, 5, dw, bottom - 5);
            }
            if rw > 0 {
                draw_vault_right(c, s, w - rw, rw, h);
            }
            chrome::hints(
                c,
                &[
                    ("↑↓", "move"),
                    ("/", "search"),
                    (
                        "ctrl g",
                        if s.data.vault_graph_open {
                            "note"
                        } else {
                            "graph"
                        },
                    ),
                    ("ctrl k", "anything"),
                ],
            );
        }
        1 => {
            draw_files_detail(c, s, dx, 5, dw, h - 7);
            chrome::hints(
                c,
                &[("o", "open"), ("s", "save copy"), ("ctrl k", "anything")],
            );
        }
        2 => {
            let bottom = chrome::composer(c, s, dx, h - 2, dw, None, EVIDENCE_PROMPT) - 1;
            draw_evidence_detail(c, s, dx, 5, dw, bottom - 5);
            chrome::hints(
                c,
                &[("enter", "search"), ("↑↓", "move"), ("ctrl k", "anything")],
            );
        }
        3 => {
            draw_memory_detail(c, s, dx, 5, dw, h - 7);
            chrome::hints(
                c,
                &[("d", "forget"), ("↑↓", "move"), ("ctrl k", "anything")],
            );
        }
        _ => {}
    }
}

fn compute_list_scroll(sel_span: Option<(i32, i32)>, view_h: i32) -> i32 {
    let Some((sy, sh)) = sel_span else {
        return 0;
    };
    if sy + sh > view_h {
        (sy + sh - view_h).max(0)
    } else {
        0
    }
}

fn estimate_doc_height(text_s: &str, width: i32, min_h: i32) -> i32 {
    let w = width.max(1) as usize;
    let mut lines = 0i32;
    for raw in text_s.split('\n') {
        lines += text::len(raw).div_ceil(w).max(1) as i32;
    }
    (lines * 2 + 16).max(min_h).min(4000)
}

fn draw_vault_list(c: &mut Canvas<msg::Act>, s: &DeskState, lw: i32, h: i32, bg: Rgb) {
    let tones = c.tones;
    let mut y = 5;
    if s.library.filter_active || !s.library.filter_text.is_empty() {
        let label = format!("/ {}", s.library.filter_text);
        c.put(
            3,
            y,
            &text::cut(&label, (lw - 5).max(1) as usize),
            tones.accent_text,
            Ink {
                bg: Some(bg),
                ..Ink::default()
            },
        );
        y += 2;
    }

    if !s.library.vault_search_hits.is_empty() {
        let n = s.library.vault_search_hits.len();
        pane::section(c, 3, y, lw - 6, "Found", Some(n));
        y += 2;
        for hit in &s.library.vault_search_hits {
            if y + 2 >= h - 2 {
                break;
            }
            let title = if hit.title.is_empty() {
                note_title_from_path(&hit.path)
            } else {
                sanitize_terminal_text(&hit.title)
            };
            c.put(
                3,
                y,
                &text::cut(&title, (lw - 6).max(1) as usize),
                tones.text2,
                Ink {
                    bg: Some(bg),
                    ..Ink::default()
                },
            );
            c.put(
                3,
                y + 1,
                &text::cut(
                    &sanitize_terminal_text(&hit.snippet),
                    (lw - 6).max(1) as usize,
                ),
                tones.muted,
                Ink {
                    bg: Some(bg),
                    ..Ink::default()
                },
            );
            c.hit(
                0,
                y,
                lw,
                2,
                msg::Act::Library(Act::OpenNote(hit.path.clone())),
            );
            y += 3;
        }
    }

    if s.library.vault_groups.is_empty() && s.library.vault_search_hits.is_empty() {
        let (ny, _) = text::para(
            c,
            3,
            y,
            (lw - 6).max(4),
            VAULT_EMPTY,
            tones.muted,
            f64::INFINITY,
            0,
        );
        let _ = ny;
        return;
    }

    let needle = s.library.filter_text.trim().to_ascii_lowercase();
    let list_top = y;
    let list_bot = h - 2;
    let view_h = (list_bot - list_top).max(1);
    enum VaultRow<'a> {
        Section(&'a str, usize),
        Item(usize, &'a VaultItem),
    }
    let mut rows: Vec<(i32, VaultRow<'_>)> = Vec::new();
    let mut vy = 0i32;
    let mut flat_idx = 0usize;
    let mut sel_span: Option<(i32, i32)> = None;
    for group in &s.library.vault_groups {
        rows.push((vy, VaultRow::Section(&group.header, group.items.len())));
        vy += 2;
        for item in &group.items {
            if !needle.is_empty()
                && !item.title.to_ascii_lowercase().contains(&needle)
                && !item.path.to_ascii_lowercase().contains(&needle)
            {
                continue;
            }
            if flat_idx == s.library.vault_selected {
                sel_span = Some((vy, 2));
            }
            rows.push((vy, VaultRow::Item(flat_idx, item)));
            flat_idx += 1;
            vy += 3;
        }
        vy += 1;
    }
    let total_h = vy;
    let scroll = compute_list_scroll(sel_span, view_h);
    for (rvy, row) in rows {
        let sy = list_top + rvy - scroll;
        if sy < list_top || sy >= list_bot {
            continue;
        }
        match row {
            VaultRow::Section(header, count) => {
                pane::section(c, 3, sy, lw - 6, header, Some(count));
            }
            VaultRow::Item(idx, item) => {
                if sy + 1 >= list_bot {
                    continue;
                }
                let on = idx == s.library.vault_selected;
                if on {
                    kit::row_bg(c, 1, sy, lw - 2, 2, tones.raised);
                }
                let right = item
                    .date
                    .as_deref()
                    .map(format_date_short)
                    .unwrap_or_default();
                let rw = text::len(&right) as i32;
                c.put(
                    4,
                    sy,
                    &text::cut(&item.title, (lw - 8 - rw).max(1) as usize),
                    if on { tones.text } else { tones.text2 },
                    Ink {
                        bold: on,
                        bg: Some(if on { tones.raised } else { bg }),
                        ..Ink::default()
                    },
                );
                if !right.is_empty() {
                    c.put(
                        lw - 3 - rw,
                        sy,
                        &right,
                        tones.muted,
                        Ink {
                            bg: Some(if on { tones.raised } else { bg }),
                            ..Ink::default()
                        },
                    );
                }
                let (sub, scol) = if item.anomaly_count > 0 {
                    (format!("{} items to check", item.anomaly_count), tones.warn)
                } else {
                    (
                        item.tags
                            .iter()
                            .take(3)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(" · "),
                        tones.muted,
                    )
                };
                c.put(
                    4,
                    sy + 1,
                    &text::cut(&sub, (lw - 8).max(1) as usize),
                    scol,
                    Ink {
                        bg: Some(if on { tones.raised } else { bg }),
                        ..Ink::default()
                    },
                );
                c.hit(0, sy, lw, 2, msg::Act::Library(Act::SelectRow(idx)));
            }
        }
    }
    if total_h > view_h {
        kit::scrollbar(c, (lw - 1).max(0), list_top, view_h, total_h, scroll, |_| {
            msg::Act::Nothing
        });
    }
}

fn draw_vault_detail(c: &mut Canvas<msg::Act>, s: &DeskState, x: i32, y: i32, w: i32, h: i32) {
    if h <= 0 {
        return;
    }
    let Some(ref note) = s.library.vault_note else {
        pane::empty(
            c,
            x,
            y,
            w,
            h,
            "No note open",
            "Notes open here, with what they link to beside them.",
            &[("/", "search notes"), ("ctrl g", "see how notes connect")],
        );
        return;
    };
    let clean_body = sanitize_multiline_text(strip_frontmatter(&note.content_md));
    let page_h = estimate_doc_height(&clean_body, w, h + 40);
    let mut page = Canvas::<msg::Act>::new(w, page_h, c.tones.canvas, c.tones, c.look);
    let end = text::doc(&mut page, 0, 0, w, &clean_body, f64::INFINITY);
    let sy = s.library.detail_scroll.clamp(0, (end - h).max(0));
    c.blit(&page, sy, x, y, h.min(end.max(1)));
    if end > h {
        kit::scrollbar(c, (x + w).min(c.w - 1), y, h, end, sy, |_| {
            msg::Act::Nothing
        });
    }
}

fn draw_vault_right(c: &mut Canvas<msg::Act>, s: &DeskState, rx: i32, rw: i32, h: i32) {
    let tones = c.tones;
    c.fill(rx, 1, rw, h - 2, tones.side);
    pane::rule(c, rx, pane::HEAD, rw);
    pane::divider(c, rx);
    pane::title(c, rx + 3, rw - 6, "About this note");
    let Some(ref note) = s.library.vault_note else {
        return;
    };
    let mut ry = 5;
    pane::section(c, rx + 3, ry, rw - 6, "Linked from", None);
    ry += 1;
    if s.library.vault_backlinks.is_empty() {
        c.put(
            rx + 3,
            ry,
            "No backlinks yet",
            tones.muted,
            Ink {
                bg: Some(tones.side),
                ..Ink::default()
            },
        );
        ry += 1;
    }
    for bl in s.library.vault_backlinks.iter().take(4) {
        let label = if bl.title.is_empty() {
            note_title_from_path(&bl.source_path)
        } else {
            sanitize_terminal_text(&bl.title)
        };
        c.put(
            rx + 3,
            ry,
            &text::cut(&label, (rw - 6).max(1) as usize),
            tones.text2,
            Ink {
                bg: Some(tones.side),
                ..Ink::default()
            },
        );
        c.hit(
            rx + 3,
            ry,
            rw - 6,
            1,
            msg::Act::Library(Act::OpenNote(bl.source_path.clone())),
        );
        ry += 1;
    }
    if s.library.vault_backlinks.len() > 4 {
        c.put(
            rx + 3,
            ry,
            &format!("+{} more", s.library.vault_backlinks.len() - 4),
            tones.muted,
            Ink {
                bg: Some(tones.side),
                ..Ink::default()
            },
        );
        ry += 1;
    }
    ry += 1;
    pane::section(c, rx + 3, ry, rw - 6, "Links to", None);
    ry += 1;
    if note.links.is_empty() {
        c.put(
            rx + 3,
            ry,
            "No outgoing links",
            tones.muted,
            Ink {
                bg: Some(tones.side),
                ..Ink::default()
            },
        );
        ry += 1;
    }
    let resolved: HashMap<String, String> = note
        .resolved_links
        .iter()
        .filter_map(|v| {
            let link = v
                .get("link")
                .or_else(|| v.get("target"))
                .and_then(Value::as_str)?;
            let path = v.get("path").and_then(Value::as_str)?;
            Some((link.to_owned(), path.to_owned()))
        })
        .collect();
    for lnk in note.links.iter().take(6) {
        let clean = sanitize_terminal_text(lnk);
        if let Some(target_path) = resolved.get(lnk) {
            c.put(
                rx + 3,
                ry,
                &text::cut(&clean, (rw - 6).max(1) as usize),
                tones.accent_text,
                Ink {
                    underline: true,
                    bg: Some(tones.side),
                    ..Ink::default()
                },
            );
            c.hit(
                rx + 3,
                ry,
                rw - 6,
                1,
                msg::Act::Library(Act::OpenNote(target_path.clone())),
            );
        } else {
            c.put(
                rx + 3,
                ry,
                &text::cut(&clean, (rw - 6).max(1) as usize),
                tones.muted,
                Ink {
                    bg: Some(tones.side),
                    ..Ink::default()
                },
            );
        }
        ry += 1;
    }
    if note.links.len() > 6 {
        c.put(
            rx + 3,
            ry,
            &format!("+{} more", note.links.len() - 6),
            tones.muted,
            Ink {
                bg: Some(tones.side),
                ..Ink::default()
            },
        );
        ry += 1;
    }
    ry += 1;
    pane::section(c, rx + 3, ry, rw - 6, "Tags", None);
    ry += 1;
    if note.tags.is_empty() {
        c.put(
            rx + 3,
            ry,
            "Untagged",
            tones.muted,
            Ink {
                bg: Some(tones.side),
                ..Ink::default()
            },
        );
        ry += 1;
    } else {
        let tag_chips: Vec<(String, msg::Act)> = note
            .tags
            .iter()
            .take(5)
            .map(|t| (sanitize_terminal_text(t), msg::Act::Nothing))
            .collect();
        kit::chips(c, rx + 3, ry, rx + rw - 2, &tag_chips);
        ry += 1;
        if note.tags.len() > 5 {
            c.put(
                rx + 3,
                ry,
                &format!("+{} more", note.tags.len() - 5),
                tones.muted,
                Ink {
                    bg: Some(tones.side),
                    ..Ink::default()
                },
            );
            ry += 1;
        }
    }
    ry += 1;
    pane::section(c, rx + 3, ry, rw - 6, "Who can see this", None);
    ry += 1;
    c.put(
        rx + 3,
        ry,
        &scope_header(&note.scope),
        tones.text2,
        Ink {
            bg: Some(tones.side),
            ..Ink::default()
        },
    );
}

fn draw_vault_graph(c: &mut Canvas<msg::Act>, s: &DeskState, x: i32, y: i32, w: i32, h: i32) {
    let tones = c.tones;
    let Some(ref graph) = s.library.vault_graph else {
        pane::empty(c, x, y + 1, w, h - 2, "Loading graph…", "", &[]);
        return;
    };
    if graph.nodes.is_empty() {
        pane::empty(
            c,
            x,
            y + 1,
            w,
            h - 2,
            "Nothing to connect yet",
            "Notes show up here as dots, joined by their links.",
            &[],
        );
        return;
    }
    let gw = (w - 4).max(10);
    let gh = (h - 2).max(6);
    let segs: Vec<(f64, f64, f64, f64)> = graph
        .edges
        .iter()
        .filter_map(|&(a, b)| {
            let na = graph.nodes.get(a)?;
            let nb = graph.nodes.get(b)?;
            Some((
                na.x * (gw - 2) as f64,
                na.y * (gh - 2) as f64,
                nb.x * (gw - 2) as f64,
                nb.y * (gh - 2) as f64,
            ))
        })
        .collect();
    kit::braille(c, x + 2, y + 1, gw, gh, &segs);

    // Top 12 by degree + selected node get non-overlapping labels.
    let mut ranked: Vec<usize> = (0..graph.nodes.len()).collect();
    ranked.sort_by(|&a, &b| graph.nodes[b].degree.cmp(&graph.nodes[a].degree));
    let mut label_set: HashSet<usize> = ranked.into_iter().take(12).collect();
    label_set.insert(s.library.graph_selected.min(graph.nodes.len() - 1));
    let mut placed: Vec<(i32, i32, i32)> = Vec::new();

    for (i, node) in graph.nodes.iter().enumerate() {
        let nx = x + 2 + ((node.x * (gw - 2) as f64) + 0.5).floor() as i32;
        let ny = y + 1 + ((node.y * (gh - 2) as f64) + 0.5).floor() as i32;
        let col = if node.scope == "_company" || node.scope.eq_ignore_ascii_case("company") {
            tones.accent_text
        } else {
            tones.info
        };
        let selected = i == s.library.graph_selected;
        c.put(
            nx,
            ny,
            if selected { "◉" } else { "●" },
            col,
            Ink {
                bold: selected,
                ..Ink::default()
            },
        );
        c.hit(nx, ny, 1, 1, msg::Act::Library(Act::OpenNote(node.id.clone())));
        if label_set.contains(&i) {
            let lbl = text::cut(&node.label, 20);
            let lw = text::len(&lbl) as i32;
            let lx = (nx + 2).min(x + w - lw - 1).max(x + 1);
            let overlaps = placed
                .iter()
                .any(|&(px, py, pw)| py == ny && lx < px + pw + 1 && lx + lw + 1 > px);
            if !overlaps {
                c.put(
                    lx,
                    ny,
                    &lbl,
                    if selected { tones.text } else { tones.text2 },
                    Ink {
                        bold: selected,
                        ..Ink::default()
                    },
                );
                c.hit(lx, ny, lw, 1, msg::Act::Library(Act::OpenNote(node.id.clone())));
                placed.push((lx, ny, lw));
            }
        }
    }

    if graph.total_nodes > MAX_GRAPH_NODES {
        let note = format!(
            "Showing the {MAX_GRAPH_NODES} most linked notes of {}.",
            graph.total_nodes
        );
        c.put(x + 2, y + h - 1, &note, tones.muted, Ink::default());
    } else if h >= 8 {
        let mut lx = x + 2;
        lx = c.put(lx, y + h - 1, "●", tones.accent_text, Ink::default()) + 1;
        lx = c.put(lx, y + h - 1, "company", tones.muted, Ink::default()) + 3;
        lx = c.put(lx, y + h - 1, "●", tones.info, Ink::default()) + 1;
        c.put(lx, y + h - 1, "workspace", tones.muted, Ink::default());
    }
}

fn draw_files_list(c: &mut Canvas<msg::Act>, s: &DeskState, lw: i32, h: i32, bg: Rgb) {
    let tones = c.tones;
    let y = 5;
    if s.data.files.is_empty() {
        c.put(
            3,
            y,
            "No files yet.",
            tones.muted,
            Ink {
                bg: Some(bg),
                ..Ink::default()
            },
        );
        return;
    }
    let list_top = y;
    let list_bot = h - 2;
    let view_h = (list_bot - list_top).max(1);
    enum FileListRow<'a> {
        Section(&'a str, usize),
        File(usize, &'a super::super::rows::FileRow),
    }
    let mut rows: Vec<(i32, FileListRow<'_>)> = Vec::new();
    let mut vy = 0i32;
    let mut sel_span: Option<(i32, i32)> = None;
    for (group_name, want_produced) in [("Made here", true), ("Read here", false)] {
        let group: Vec<(usize, &_)> = s
            .data
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| (f.role == "produced") == want_produced)
            .collect();
        if group.is_empty() {
            continue;
        }
        rows.push((vy, FileListRow::Section(group_name, group.len())));
        vy += 2;
        for (idx, file) in group {
            if idx == s.library.files_selected {
                sel_span = Some((vy, 1));
            }
            rows.push((vy, FileListRow::File(idx, file)));
            vy += 1;
        }
        vy += 1;
    }
    let total_h = vy;
    let scroll = compute_list_scroll(sel_span, view_h);
    for (rvy, row) in rows {
        let sy = list_top + rvy - scroll;
        if sy < list_top || sy >= list_bot {
            continue;
        }
        match row {
            FileListRow::Section(group_name, count) => {
                pane::section(c, 3, sy, lw - 6, group_name, Some(count));
            }
            FileListRow::File(idx, file) => {
                let on = idx == s.library.files_selected;
                if on {
                    kit::row_bg(c, 1, sy, lw - 2, 1, tones.raised);
                }
                let rw = text::len(&file.kind) as i32;
                c.put(
                    4,
                    sy,
                    &text::cut(&file.name, (lw - 8 - rw).max(1) as usize),
                    if on { tones.text } else { tones.text2 },
                    Ink {
                        bold: on,
                        bg: Some(if on { tones.raised } else { bg }),
                        ..Ink::default()
                    },
                );
                c.put(
                    lw - 3 - rw,
                    sy,
                    &file.kind,
                    tones.muted,
                    Ink {
                        bg: Some(if on { tones.raised } else { bg }),
                        ..Ink::default()
                    },
                );
                c.hit(0, sy, lw, 1, msg::Act::Library(Act::SelectRow(idx)));
            }
        }
    }
    if total_h > view_h {
        kit::scrollbar(c, (lw - 1).max(0), list_top, view_h, total_h, scroll, |_| {
            msg::Act::Nothing
        });
    }
}

fn draw_files_detail(c: &mut Canvas<msg::Act>, s: &DeskState, x: i32, y: i32, w: i32, h: i32) {
    let tones = c.tones;
    let Some(file) = s.data.files.get(s.library.files_selected) else {
        pane::empty(
            c,
            x,
            y,
            w,
            h,
            "No file open",
            "Pick a file on the left to look inside it.",
            &[],
        );
        return;
    };
    let mut row = y;
    c.put(
        x,
        row,
        &text::cut(&file.name, w as usize),
        tones.text,
        Ink {
            bold: true,
            ..Ink::default()
        },
    );
    row += 1;
    c.put(
        x,
        row,
        &format!("{}  ·  {}", file.kind, file.role),
        tones.muted,
        Ink::default(),
    );
    row += 2;
    let bx = kit::button(
        c,
        x,
        row,
        "Open",
        "o",
        msg::Act::Library(Act::OpenFile(s.library.files_selected)),
        true,
    );
    if file.artifact_id.is_some() {
        kit::button(
            c,
            bx,
            row,
            "Save copy",
            "s",
            msg::Act::Library(Act::SaveFile(s.library.files_selected)),
            false,
        );
    }
    row += 2;
    if let Some((ref aid, ref preview, truncated)) = s.library.artifact_preview {
        if file.artifact_id.as_deref() == Some(aid.as_str()) {
            let max_h = (h - (row - y)).max(0);
            if max_h > 0 {
                let page_h = estimate_doc_height(preview, w, max_h + 20);
                let mut page =
                    Canvas::<msg::Act>::new(w, page_h, tones.canvas, tones, c.look);
                let end = text::doc(&mut page, 0, 0, w, preview, f64::INFINITY);
                let sy = s.library.detail_scroll.clamp(0, (end - max_h).max(0));
                c.blit(&page, sy, x, row, max_h.min(end.max(1)));
                if end > max_h {
                    kit::scrollbar(c, (x + w).min(c.w - 1), row, max_h, end, sy, |_| {
                        msg::Act::Nothing
                    });
                }
                if truncated && row + max_h - 1 < c.h - 1 {
                    c.put(
                        x,
                        row + max_h - 1,
                        "This is the start of the file.",
                        tones.muted,
                        Ink::default(),
                    );
                }
            }
        }
    }
}

fn draw_evidence_list(c: &mut Canvas<msg::Act>, s: &DeskState, lw: i32, h: i32, bg: Rgb) {
    let tones = c.tones;
    let y = 5;
    if !s.library.evidence_searched {
        let _ = text::para(
            c,
            3,
            y,
            (lw - 6).max(4),
            "Passages from your files show up here after you ask.",
            tones.muted,
            f64::INFINITY,
            0,
        );
        return;
    }
    if s.library.evidence_hits.is_empty() {
        c.put(
            3,
            y,
            EVIDENCE_EMPTY,
            tones.muted,
            Ink {
                bg: Some(bg),
                ..Ink::default()
            },
        );
        return;
    }
    let list_top = y;
    let list_bot = h - 2;
    let view_h = (list_bot - list_top).max(1);
    let total_h = s.library.evidence_hits.len() as i32 * 3;
    let sel_span = (!s.library.evidence_hits.is_empty())
        .then_some((s.library.evidence_selected as i32 * 3, 2));
    let scroll = compute_list_scroll(sel_span, view_h);
    for (idx, hit) in s.library.evidence_hits.iter().enumerate() {
        let sy = list_top + idx as i32 * 3 - scroll;
        if sy < list_top || sy + 1 >= list_bot {
            continue;
        }
        let on = idx == s.library.evidence_selected;
        if on {
            kit::row_bg(c, 1, sy, lw - 2, 2, tones.raised);
        }
        let name = sanitize_terminal_text(
            Path::new(&hit.source_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&hit.source_path),
        );
        let page_lbl = hit.page.map(|p| format!("p. {p}")).unwrap_or_default();
        let pw = text::len(&page_lbl) as i32;
        c.put(
            4,
            sy,
            &text::cut(&name, (lw - 8 - pw).max(1) as usize),
            if on { tones.text } else { tones.text2 },
            Ink {
                bold: on,
                bg: Some(if on { tones.raised } else { bg }),
                ..Ink::default()
            },
        );
        if !page_lbl.is_empty() {
            c.put(
                lw - 3 - pw,
                sy,
                &page_lbl,
                tones.muted,
                Ink {
                    bg: Some(if on { tones.raised } else { bg }),
                    ..Ink::default()
                },
            );
        }
        let first_line = sanitize_terminal_text(hit.text.lines().next().unwrap_or(""));
        let (sub, col) = if hit.requires_review {
            ("Check this one by eye".to_owned(), tones.warn)
        } else {
            (first_line, tones.muted)
        };
        c.put(
            4,
            sy + 1,
            &text::cut(&sub, (lw - 8).max(1) as usize),
            col,
            Ink {
                bg: Some(if on { tones.raised } else { bg }),
                ..Ink::default()
            },
        );
        c.hit(0, sy, lw, 2, msg::Act::Library(Act::SelectRow(idx)));
    }
    if total_h > view_h {
        kit::scrollbar(c, (lw - 1).max(0), list_top, view_h, total_h, scroll, |_| {
            msg::Act::Nothing
        });
    }
}

fn draw_evidence_detail(c: &mut Canvas<msg::Act>, s: &DeskState, x: i32, y: i32, w: i32, h: i32) {
    let tones = c.tones;
    let Some(hit) = s.library.evidence_hits.get(s.library.evidence_selected) else {
        let (head, body) = if s.library.evidence_searched {
            (
                "No passage found",
                "Try other words, or a shorter question.",
            )
        } else {
            (
                EVIDENCE_PROMPT,
                "Ask below. The passages that back it up show on the left.",
            )
        };
        pane::empty(c, x, y, w, h, head, body, &[("enter", "search")]);
        return;
    };
    let mut row = y;
    c.put(
        x,
        row,
        &text::cut(&sanitize_terminal_text(&hit.source_path), w as usize),
        tones.text,
        Ink {
            bold: true,
            ..Ink::default()
        },
    );
    row += 1;
    if let Some(p) = hit.page {
        c.put(x, row, &format!("p. {p}"), tones.muted, Ink::default());
        row += 1;
    }
    if hit.requires_review {
        c.put(x, row, "Check this one by eye", tones.warn, Ink::default());
        row += 1;
    }
    row += 1;
    let max_h = (h - (row - y)).max(0);
    if max_h > 0 {
        let clean = sanitize_multiline_text(&hit.text);
        let page_h = estimate_doc_height(&clean, w, max_h + 20);
        let mut page = Canvas::<msg::Act>::new(w, page_h, tones.canvas, tones, c.look);
        let end = text::doc(&mut page, 0, 0, w, &clean, f64::INFINITY);
        let sy = s.library.detail_scroll.clamp(0, (end - max_h).max(0));
        c.blit(&page, sy, x, row, max_h.min(end.max(1)));
        if end > max_h {
            kit::scrollbar(c, (x + w).min(c.w - 1), row, max_h, end, sy, |_| {
                msg::Act::Nothing
            });
        }
    }
}

fn draw_memory_list(c: &mut Canvas<msg::Act>, s: &DeskState, lw: i32, h: i32, bg: Rgb) {
    let tones = c.tones;
    let mut y = 5;
    let cap = s.library.coworker_cap.max(1);
    let ratio = (s.library.coworker_chars as f64 / cap as f64).clamp(0.0, 1.0);
    kit::meter(c, 3, y, (lw - 6).max(4), ratio, tones.accent, tones.faint);
    c.put(
        3,
        y + 1,
        &format!(
            "{} of {} characters",
            s.library.coworker_chars, s.library.coworker_cap
        ),
        tones.muted,
        Ink {
            bg: Some(bg),
            ..Ink::default()
        },
    );
    y += 3;

    let cw_name = s
        .library
        .memory_coworker
        .as_deref()
        .map(|id| s.data.mate_name(id))
        .unwrap_or_else(|| "Coworker".to_owned());
    let coworker_header = format!("{cw_name} remembers");
    let list_top = y;
    let list_bot = h - 2;
    let view_h = (list_bot - list_top).max(1);
    enum MemRow<'a> {
        Section(&'a str, usize),
        Empty,
        Entry(usize, &'a MemoryEntry),
    }
    let mut rows: Vec<(i32, MemRow<'_>)> = Vec::new();
    let mut vy = 0i32;
    let mut flat_idx = 0usize;
    let mut sel_span: Option<(i32, i32)> = None;
    for (header, entries) in [
        ("About you", &s.library.about_me),
        (coworker_header.as_str(), &s.library.coworker_memory),
    ] {
        rows.push((vy, MemRow::Section(header, entries.len())));
        vy += 2;
        if entries.is_empty() {
            rows.push((vy, MemRow::Empty));
            vy += 2;
            continue;
        }
        for entry in entries {
            if flat_idx == s.library.memory_selected {
                sel_span = Some((vy, 2));
            }
            rows.push((vy, MemRow::Entry(flat_idx, entry)));
            flat_idx += 1;
            vy += 3;
        }
    }
    let total_h = vy;
    let scroll = compute_list_scroll(sel_span, view_h);
    for (rvy, row) in rows {
        let sy = list_top + rvy - scroll;
        if sy < list_top || sy >= list_bot {
            continue;
        }
        match row {
            MemRow::Section(header, count) => {
                pane::section(c, 3, sy, lw - 6, header, Some(count));
            }
            MemRow::Empty => {
                c.put(
                    4,
                    sy,
                    "Nothing saved here yet.",
                    tones.muted,
                    Ink {
                        bg: Some(bg),
                        ..Ink::default()
                    },
                );
            }
            MemRow::Entry(idx, entry) => {
                if sy + 1 >= list_bot {
                    continue;
                }
                let on = idx == s.library.memory_selected;
                if on {
                    kit::row_bg(c, 1, sy, lw - 2, 2, tones.raised);
                }
                c.put(
                    4,
                    sy,
                    &text::cut(&entry.value, (lw - 8).max(1) as usize),
                    if on { tones.text } else { tones.text2 },
                    Ink {
                        bold: on,
                        bg: Some(if on { tones.raised } else { bg }),
                        ..Ink::default()
                    },
                );
                let sub = match entry.expires_at.as_deref() {
                    Some(exp) => format!("{} · until {}", entry.kind, format_date_short(exp)),
                    None => entry.kind.clone(),
                };
                c.put(
                    4,
                    sy + 1,
                    &text::cut(&sub, (lw - 8).max(1) as usize),
                    tones.muted,
                    Ink {
                        bg: Some(if on { tones.raised } else { bg }),
                        ..Ink::default()
                    },
                );
                c.hit(0, sy, lw, 2, msg::Act::Library(Act::SelectRow(idx)));
            }
        }
    }
    if total_h > view_h {
        kit::scrollbar(c, (lw - 1).max(0), list_top, view_h, total_h, scroll, |_| {
            msg::Act::Nothing
        });
    }
}

fn draw_memory_detail(c: &mut Canvas<msg::Act>, s: &DeskState, x: i32, y: i32, w: i32, h: i32) {
    let tones = c.tones;
    let Some(entry) = memory_flat(s).get(s.library.memory_selected).copied() else {
        pane::empty(
            c,
            x,
            y,
            w,
            h,
            "No memory open",
            "Pick one on the left to read it or forget it.",
            &[],
        );
        return;
    };
    let (ny, _) = text::para(
        c,
        x,
        y,
        w.max(4),
        &entry.value,
        tones.text,
        f64::INFINITY,
        0,
    );
    let mut row = ny + 1;
    c.put(
        x,
        row,
        &format!("Group: {}", entry.target),
        tones.muted,
        Ink::default(),
    );
    row += 1;
    c.put(
        x,
        row,
        &format!("Kind: {}", entry.kind),
        tones.muted,
        Ink::default(),
    );
    row += 1;
    if let Some(ref exp) = entry.expires_at {
        c.put(
            x,
            row,
            &format!("Until: {}", format_date_short(exp)),
            tones.muted,
            Ink::default(),
        );
        row += 1;
    }
    row += 1;
    kit::button(
        c,
        x,
        row,
        "Forget",
        "d",
        msg::Act::Library(Act::ForgetMemory(entry.id, entry.target.clone())),
        false,
    );
}

pub async fn run(fx: Fx, ctx: Ctx) {
    let _permit = ctx.gate.clone().acquire_owned().await.ok();
    match fx {
        Fx::LoadVaultTree => {
            let res = ctx.client.get_vault_tree(None).await.map_err(|e| e.message);
            let _ = ctx.tx.send(msg::Msg::Library(Msg::VaultTree(res)));
        }
        Fx::LoadVaultNote(path) => {
            let note = ctx
                .client
                .get_vault_note(&path)
                .await
                .map(Box::new)
                .map_err(|e| e.message);
            let backlinks = ctx
                .client
                .get_vault_backlinks(&path)
                .await
                .unwrap_or_default();
            let _ = ctx
                .tx
                .send(msg::Msg::Library(Msg::VaultNote { note, backlinks }));
        }
        Fx::LoadVaultGraph => {
            let res = ctx
                .client
                .get_vault_graph(None)
                .await
                .map_err(|e| e.message);
            let _ = ctx.tx.send(msg::Msg::Library(Msg::VaultGraph(res)));
        }
        Fx::SearchVault(q) => {
            let res = ctx
                .client
                .search_vault(&q, None, 30)
                .await
                .map_err(|e| e.message);
            let _ = ctx.tx.send(msg::Msg::Library(Msg::VaultSearch(res)));
        }
        Fx::LoadArtifactPreview(id) => {
            if let Ok(prev) = ctx.client.fetch_artifact_preview(&id, 4000).await {
                let _ = ctx.tx.send(msg::Msg::Library(Msg::ArtifactPreview {
                    id,
                    text: prev.text,
                    truncated: prev.truncated,
                }));
            }
        }
        Fx::SaveArtifact { id, fallback_name } => match ctx.client.download_artifact(&id).await {
            Ok(art) => {
                let dl_dir = std::env::var_os("HOME")
                    .map(|h| PathBuf::from(h).join("Downloads"))
                    .unwrap_or_else(|| PathBuf::from("."));
                let _ = std::fs::create_dir_all(&dl_dir);
                let name = if art.filename.is_empty() {
                    fallback_name
                } else {
                    art.filename
                };
                let dest = unique_download_path(&dl_dir, &name);
                match std::fs::write(&dest, &art.bytes) {
                    Ok(()) => {
                        let _ = ctx.tx.send(msg::Msg::Library(Msg::FileSaved(
                            dest.display().to_string(),
                        )));
                    }
                    Err(e) => {
                        let _ = ctx
                            .tx
                            .send(msg::Msg::Toast(Tone::Warn, format!("Save failed: {e}")));
                    }
                }
            }
            Err(e) => {
                let _ = ctx.tx.send(msg::Msg::Toast(
                    Tone::Warn,
                    sanitize_terminal_text(&e.message),
                ));
            }
        },
        Fx::OpenLocalFile(path) => {
            let p = Path::new(&path);
            if !p.exists() {
                let _ = ctx.tx.send(msg::Msg::Toast(
                    Tone::Warn,
                    "That file does not exist here.".to_owned(),
                ));
                return;
            }
            match build_open_command(p) {
                Ok(mut cmd) => {
                    if let Err(e) = cmd.spawn() {
                        let _ = ctx.tx.send(msg::Msg::Toast(
                            Tone::Warn,
                            format!("Could not open file: {e}"),
                        ));
                    }
                }
                Err(msg_s) => {
                    let _ = ctx.tx.send(msg::Msg::Toast(Tone::Warn, msg_s.to_owned()));
                }
            }
        }
        Fx::SearchKb(query) => {
            let res = ctx
                .client
                .search_kb(&query, 30, None)
                .await
                .map_err(|e| e.message);
            let _ = ctx.tx.send(msg::Msg::Library(Msg::KbResults(res)));
        }
        Fx::LoadMemory { coworker_id } => {
            let res = ctx
                .client
                .get_memory_v2(coworker_id.as_deref())
                .await
                .map_err(|e| e.message);
            let _ = ctx.tx.send(msg::Msg::Library(Msg::Memory {
                coworker_id,
                value: res,
            }));
        }
        Fx::DeleteMemory { id, target } => {
            let Ok(valid) = validate_memory_target(&target) else {
                let _ = ctx.tx.send(msg::Msg::Library(Msg::MemoryDeleted {
                    id,
                    target,
                    result: Err("invalid memory target".to_owned()),
                }));
                return;
            };
            let res = ctx
                .client
                .delete_memory_v2(id, valid)
                .await
                .map(|_| ())
                .map_err(|e| e.message);
            let _ = ctx.tx.send(msg::Msg::Library(Msg::MemoryDeleted {
                id,
                target: valid.to_owned(),
                result: res,
            }));
        }
    }
}
