//! System room (Order 07): Overview (trust diagram, VRAM, audit chain, 24h activity heatmap),
//! Models (resident/load), Activity (newest-first masked JSON), and Settings (locked overrides).

use super::super::canvas::{Canvas, Ink};
use super::super::chrome;
use super::super::kit;
use super::super::msg::{self, CoreFx, Key, Room, Tone};
use super::super::net::Ctx;
use super::super::rows::{clock_with_offset, local_offset_secs, now_unix_secs, parse_rfc3339_unix};
use super::super::state::DeskState;
use super::super::text;
use super::super::tone::mix;
use super::pane;
use crate::cli_output::{sanitize_multiline_text, sanitize_terminal_text};
use serde_json::Value;
use sovereign_safety::{AuditVerifyReport, AuditVerifyStatus};
use sovereign_types::{AuditEvent, NetStatus};

const AUDIT_TAIL_WINDOW: u64 = 2000;
const ACTIVITY_ROWS: [&str; 6] = ["Runs", "Tools", "Approvals", "Memory", "Vault", "Code"];
const SECRET_KEYS: [&str; 4] = ["token", "secret", "password", "key"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustTone {
    Ok,
    Warn,
    Bad,
    Muted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingOverride {
    pub key: &'static str,
    pub source: String,
}

#[derive(Debug, Clone, Default)]
pub struct State {
    pub audit_checked: bool,
    pub audit_report: Option<AuditVerifyReport>,
    pub audit_events: Vec<AuditEvent>,
    pub activity_selected: usize,
    pub activity_filter_active: bool,
    pub activity_filter: String,
    pub model_selected: usize,
    pub confirm_load_model: Option<String>,
    pub setting_selected: Option<usize>,
    pub setting_overrides: Vec<SettingOverride>,
    pub face_pref: crate::terminal_prefs::FacePref,
    pub motion_mode: crate::terminal_prefs::MotionMode,
    pub density_compact: bool,
    pub prefs_dir: Option<String>,
    pub detail_scroll: i32,
    pub now_unix: i64,
    pub offset_secs: i32,
}

impl State {
    pub fn refresh_clock(&mut self) {
        let now = now_unix_secs();
        self.now_unix = now;
        self.offset_secs = local_offset_secs(now);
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    SelectModel(usize),
    SelectActivity(usize),
    SelectSetting(usize),
    CheckAudit,
}

#[derive(Debug, Clone)]
pub enum Fx {
    VerifyAndFetchAudit,
    LoadModel(String),
    RefreshModels,
    SavePref(&'static str, String),
}

#[derive(Debug, Clone)]
pub enum Msg {
    Audit {
        report: Result<AuditVerifyReport, String>,
        events: Vec<AuditEvent>,
    },
    ModelLoaded {
        model_id: String,
        result: Result<(), String>,
    },
}

/// Trust heading sentence and tone for Overview.
/// `"Nothing has left this machine."` is returned ONLY for `NetStatus::Clean`.
pub fn overview_trust_heading(net: Option<&NetStatus>) -> (&'static str, TrustTone) {
    match net {
        Some(NetStatus::Clean) => ("Nothing has left this machine.", TrustTone::Ok),
        Some(NetStatus::LanScoped(_)) => ("Only your own network is connected.", TrustTone::Warn),
        Some(NetStatus::Violation(_)) => ("Something connected to the outside.", TrustTone::Bad),
        Some(NetStatus::MonitorError(_)) => ("The network check is not running.", TrustTone::Warn),
        None => ("The network check is not running.", TrustTone::Muted),
    }
}

/// Compute `since` cursor for the trailing audit window. Never returns `Some(0)` (never fetches whole log).
pub fn audit_since(checked_events: u64) -> Option<u64> {
    if checked_events == 0 {
        return None;
    }
    Some(checked_events.saturating_sub(AUDIT_TAIL_WINDOW).max(1))
}

/// Read event name from `event.kind`, falling back to `event.type`.
pub fn audit_event_kind(ev: &AuditEvent) -> String {
    ev.event
        .get("kind")
        .or_else(|| ev.event.get("type"))
        .and_then(Value::as_str)
        .map(sanitize_terminal_text)
        .unwrap_or_else(|| "event".to_owned())
}

fn kind_to_sentence(kind: &str) -> String {
    let spaced = kind.replace('_', " ");
    let mut chars = spaced.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_ascii_uppercase(), chars.as_str()),
        None => "Event".to_owned(),
    }
}

fn activity_bucket(kind: &str) -> Option<usize> {
    let lower = kind.to_ascii_lowercase();
    if lower.starts_with("ring_run_") {
        Some(0)
    } else if lower.starts_with("ring_step_") || lower.starts_with("agent_tool_") {
        Some(1)
    } else if lower.contains("approval") || lower == "ring_policy_denied" {
        Some(2)
    } else if lower.starts_with("ring_memory_") {
        Some(3)
    } else if lower.starts_with("kb_")
        || lower.starts_with("vault_")
        || lower.starts_with("discovery_")
    {
        Some(4)
    } else if lower.starts_with("code_") {
        Some(5)
    } else {
        None
    }
}

/// Recursively mask values of JSON object keys containing `token`, `secret`, `password`, or `key`.
pub fn mask_secrets_json(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, val) in map {
                let lower = k.to_ascii_lowercase();
                if SECRET_KEYS.iter().any(|s| lower.contains(s)) {
                    out.insert(k.clone(), Value::String("hidden".to_owned()));
                } else {
                    out.insert(k.clone(), mask_secrets_json(val));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(mask_secrets_json).collect()),
        other => other.clone(),
    }
}

pub fn format_activity_detail(ev: &AuditEvent) -> String {
    let masked = mask_secrets_json(&ev.event);
    let pretty = serde_json::to_string_pretty(&masked).unwrap_or_else(|_| "{}".to_owned());
    sanitize_multiline_text(&pretty)
}

fn setting_override<'a>(s: &'a DeskState, key: &str) -> Option<&'a str> {
    s.system
        .setting_overrides
        .iter()
        .find(|o| o.key == key)
        .map(|o| o.source.as_str())
}

pub fn enter(s: &mut DeskState) -> Vec<msg::Fx> {
    s.system.refresh_clock();
    if !s.system.audit_checked {
        vec![msg::Fx::System(Fx::VerifyAndFetchAudit)]
    } else {
        Vec::new()
    }
}

pub fn poll(s: &mut DeskState) -> Vec<msg::Fx> {
    s.system.refresh_clock();
    Vec::new()
}

fn filtered_activity(s: &DeskState) -> Vec<&AuditEvent> {
    let needle = s.system.activity_filter.trim().to_ascii_lowercase();
    s.system
        .audit_events
        .iter()
        .rev()
        .filter(|ev| {
            needle.is_empty()
                || audit_event_kind(ev).to_ascii_lowercase().contains(&needle)
                || ev.seq.to_string().contains(&needle)
        })
        .collect()
}

pub fn key(s: &mut DeskState, k: &Key) -> Option<Vec<msg::Fx>> {
    let tab = s.tab[Room::System.idx()];

    if tab == 2 && s.system.activity_filter_active {
        match k {
            Key::Esc => {
                s.system.activity_filter_active = false;
                s.system.activity_filter.clear();
            }
            Key::Enter => {
                s.system.activity_filter_active = false;
            }
            Key::Backspace => {
                s.system.activity_filter.pop();
            }
            Key::Char(ch) if *ch >= ' ' => {
                s.system.activity_filter.push(*ch);
            }
            _ => {}
        }
        return Some(Vec::new());
    }

    match (tab, k) {
        (0, Key::Enter) => Some(vec![msg::Fx::System(Fx::VerifyAndFetchAudit)]),
        (1, Key::Up) => {
            s.system.confirm_load_model = None;
            s.system.model_selected = s.system.model_selected.saturating_sub(1);
            Some(Vec::new())
        }
        (1, Key::Down) => {
            s.system.confirm_load_model = None;
            let max = s.data.models.len().saturating_sub(1);
            s.system.model_selected = (s.system.model_selected + 1).min(max);
            Some(Vec::new())
        }
        (1, Key::Esc) if s.system.confirm_load_model.is_some() => {
            s.system.confirm_load_model = None;
            Some(Vec::new())
        }
        (1, Key::Enter) => {
            if s.data.runs.iter().any(|r| r.is_live()) {
                s.say(
                    "Wait until the work is done, then load another model.",
                    Tone::Warn,
                );
                return Some(Vec::new());
            }
            let Some(m) = s.data.models.get(s.system.model_selected) else {
                return Some(Vec::new());
            };
            let id = m.id.clone();
            if s.system.confirm_load_model.as_deref() == Some(id.as_str()) {
                s.system.confirm_load_model = None;
                return Some(vec![msg::Fx::System(Fx::LoadModel(id))]);
            }
            let resident = s.data.status.model_resident.as_deref().unwrap_or("none");
            s.system.confirm_load_model = Some(id.clone());
            s.say(
                format!("Load {id}? It replaces {resident}. enter yes, esc no"),
                Tone::Info,
            );
            Some(Vec::new())
        }
        (2, Key::Char('/')) => {
            s.system.activity_filter_active = true;
            Some(Vec::new())
        }
        (2, Key::Up) => {
            s.system.activity_selected = s.system.activity_selected.saturating_sub(1);
            s.system.detail_scroll = 0;
            Some(Vec::new())
        }
        (2, Key::Down) => {
            let max = filtered_activity(s).len().saturating_sub(1);
            s.system.activity_selected = (s.system.activity_selected + 1).min(max);
            s.system.detail_scroll = 0;
            Some(Vec::new())
        }
        (3, Key::Up) => {
            s.system.setting_selected = Some(match s.system.setting_selected {
                None => 0,
                Some(i) => i.saturating_sub(1),
            });
            Some(Vec::new())
        }
        (3, Key::Down) => {
            s.system.setting_selected = Some(match s.system.setting_selected {
                None => 0,
                Some(i) => (i + 1).min(4),
            });
            Some(Vec::new())
        }
        (3, Key::Esc) if s.system.setting_selected.is_some() => {
            s.system.setting_selected = None;
            Some(Vec::new())
        }
        (3, Key::Left | Key::Right) => {
            let Some(row) = s.system.setting_selected else {
                // No setting row selected: let input.rs switch tabs!
                return None;
            };
            let forward = *k == Key::Right;
            Some(change_setting(s, row, forward))
        }
        _ => None,
    }
}

pub fn change_setting(s: &mut DeskState, row: usize, forward: bool) -> Vec<msg::Fx> {
    let key_name = match row {
        0 => "theme",
        1 => "faces",
        2 => "motion",
        3 => "density",
        4 => "mouse",
        _ => return Vec::new(),
    };
    if let Some(src) = setting_override(s, key_name) {
        s.say(format!("set by {src}"), Tone::Warn);
        return Vec::new();
    }
    match row {
        0 => {
            let next = if forward {
                s.theme.next()
            } else {
                s.theme.next().next()
            };
            s.set_theme(next);
            let val = match next {
                crate::tui::shell::theme::ThemeId::Dark => "obsidian",
                crate::tui::shell::theme::ThemeId::Light => "light",
                crate::tui::shell::theme::ThemeId::HighContrast => "high_contrast",
            };
            vec![msg::Fx::System(Fx::SavePref("theme", val.to_owned()))]
        }
        1 => {
            use super::super::face::{default_faces, FaceSet};
            use crate::terminal_prefs::FacePref;
            let next = match (s.system.face_pref, forward) {
                (FacePref::Auto, true) => FacePref::Smooth,
                (FacePref::Smooth, true) => FacePref::Simple,
                (FacePref::Simple, true) => FacePref::Initials,
                (FacePref::Initials, true) => FacePref::Auto,
                (FacePref::Auto, false) => FacePref::Initials,
                (FacePref::Smooth, false) => FacePref::Auto,
                (FacePref::Simple, false) => FacePref::Smooth,
                (FacePref::Initials, false) => FacePref::Simple,
            };
            s.system.face_pref = next;
            let resolved = match next {
                FacePref::Auto => default_faces(&|k| std::env::var(k).ok()),
                FacePref::Smooth => FaceSet::Smooth,
                FacePref::Simple => FaceSet::Simple,
                FacePref::Initials => FaceSet::Initials,
            };
            s.set_face_set(resolved);
            let val = match next {
                FacePref::Auto => "auto",
                FacePref::Smooth => "smooth",
                FacePref::Simple => "simple",
                FacePref::Initials => "initials",
            };
            vec![msg::Fx::System(Fx::SavePref("faces", val.to_owned()))]
        }
        2 => {
            use crate::terminal_prefs::MotionMode;
            let next = match (s.system.motion_mode, forward) {
                (MotionMode::Auto, true) => MotionMode::Full,
                (MotionMode::Full, true) => MotionMode::Reduced,
                (MotionMode::Reduced, true) => MotionMode::Auto,
                (MotionMode::Auto, false) => MotionMode::Reduced,
                (MotionMode::Full, false) => MotionMode::Auto,
                (MotionMode::Reduced, false) => MotionMode::Full,
            };
            s.system.motion_mode = next;
            s.still = matches!(next, MotionMode::Reduced);
            let val = match next {
                MotionMode::Auto => "auto",
                MotionMode::Full => "full",
                MotionMode::Reduced => "reduced",
            };
            vec![msg::Fx::System(Fx::SavePref("motion", val.to_owned()))]
        }
        3 => {
            s.system.density_compact = !s.system.density_compact;
            let val = if s.system.density_compact {
                "compact"
            } else {
                "comfortable"
            };
            vec![msg::Fx::System(Fx::SavePref("density", val.to_owned()))]
        }
        4 => {
            s.mouse = !s.mouse;
            let val = if s.mouse { "true" } else { "false" };
            vec![msg::Fx::System(Fx::SavePref("mouse", val.to_owned()))]
        }
        _ => Vec::new(),
    }
}

pub fn act(s: &mut DeskState, a: Act) -> Vec<msg::Fx> {
    match a {
        Act::SelectModel(i) => {
            s.system.model_selected = i;
            Vec::new()
        }
        Act::SelectActivity(i) => {
            s.system.activity_selected = i;
            s.system.detail_scroll = 0;
            Vec::new()
        }
        Act::SelectSetting(i) => {
            s.system.setting_selected = Some(i.min(4));
            Vec::new()
        }
        Act::CheckAudit => vec![msg::Fx::System(Fx::VerifyAndFetchAudit)],
    }
}

pub fn wheel(s: &mut DeskState, d: i32) -> Vec<msg::Fx> {
    s.system.detail_scroll = (s.system.detail_scroll + d * 3).max(0);
    Vec::new()
}

pub fn submit(_s: &mut DeskState, _text: String) -> Vec<msg::Fx> {
    Vec::new()
}

pub fn apply(s: &mut DeskState, m: Msg) -> Vec<msg::Fx> {
    s.system.refresh_clock();
    match m {
        Msg::Audit { report, events } => {
            s.system.audit_checked = true;
            s.system.audit_events = events;
            match report {
                Ok(rep) => {
                    s.data.status.audit_ok = rep.ok;
                    s.data.status.audit_tampered = !rep.ok;
                    s.system.audit_report = Some(rep);
                }
                Err(err) => {
                    s.say(sanitize_terminal_text(&err), Tone::Warn);
                }
            }
            Vec::new()
        }
        Msg::ModelLoaded { model_id, result } => match result {
            Ok(()) => {
                s.say(format!("Loaded {model_id}."), Tone::Ok);
                vec![
                    msg::Fx::Core(CoreFx::Refresh),
                    msg::Fx::Core(CoreFx::RefreshSlow),
                ]
            }
            Err(err) => {
                s.say(sanitize_terminal_text(&err), Tone::Warn);
                Vec::new()
            }
        },
    }
}

pub fn ask(_s: &DeskState) -> Option<String> {
    None
}

pub fn reveal(_s: &mut DeskState, _id: &str) {}

pub fn can_type(_s: &DeskState) -> bool {
    false
}

pub fn place(s: &DeskState) -> String {
    let tab = Room::System
        .tabs()
        .get(s.tab[Room::System.idx()])
        .copied()
        .unwrap_or("Overview");
    format!("system {tab}")
}

pub fn draw(c: &mut Canvas<msg::Act>, s: &mut DeskState) {
    let tab = s.tab[Room::System.idx()];
    let tab_items: Vec<(&str, msg::Act)> = Room::System
        .tabs()
        .iter()
        .enumerate()
        .map(|(i, n)| (*n, msg::Act::Tab(Room::System, i)))
        .collect();
    match tab {
        0 => {
            pane::frame(c, 0);
            kit::tabs(c, 3, 2, &tab_items, 0, c.tones.accent);
            draw_overview(c, s);
        }
        1 => draw_models(c, s, &tab_items),
        2 => draw_activity(c, s, &tab_items),
        3 => draw_settings(c, s, &tab_items),
        _ => {}
    }
}

fn draw_overview(c: &mut Canvas<msg::Act>, s: &DeskState) {
    let w_total = c.w;
    let h = c.h;
    let tones = c.tones;
    let w = (w_total - 8).clamp(20, 132);
    let x = ((w_total - w) / 2).max(2);
    let mut y = match h {
        40.. => 6,
        30.. => 5,
        _ => 4,
    };

    let (heading, htone) = overview_trust_heading(s.data.net.as_ref());
    let hcol = match htone {
        TrustTone::Ok => tones.text,
        TrustTone::Warn => tones.warn,
        TrustTone::Bad => tones.bad,
        TrustTone::Muted => tones.muted,
    };
    let hx = c.put(
        x,
        y,
        &text::cut(heading, w as usize),
        hcol,
        Ink {
            bold: true,
            ..Ink::default()
        },
    );
    if let Some(ok_at) = s.data.ok_at {
        let secs = (s.now - ok_at).max(0.0).floor() as u64;
        let checked = format!("checked {secs} seconds ago");
        if hx + 2 + text::len(&checked) as i32 <= x + w {
            c.put(hx + 2, y, &checked, tones.muted, Ink::default());
        }
    }
    y += 1;

    if let Some(NetStatus::Violation(obs)) = s.data.net.as_ref() {
        for entry in obs.iter().take(5) {
            if y >= h - 3 {
                break;
            }
            let line = format!(
                "{} -> {}",
                sanitize_terminal_text(&entry.local_addr),
                sanitize_terminal_text(&entry.remote_addr)
            );
            c.put(
                x + 2,
                y,
                &text::cut(&line, (w - 2).max(1) as usize),
                tones.bad,
                Ink::default(),
            );
            y += 1;
        }
    }
    y += 1;

    // Diagram: You -> Daemon -> Models -> Sandbox, then the edge of this machine.
    // The edge marker needs 14 columns: a gap, the line, a gap, and "internet".
    const LINK: i32 = 3;
    const EDGE: i32 = 14;
    let bw = (w - EDGE - 3 * LINK) / 4;
    if bw >= 12 && y + 5 < h - 2 {
        let full = bw >= 21;
        let parts = [
            (
                "You",
                if full {
                    "terminal, desktop"
                } else {
                    "terminal"
                },
                tones.text2,
            ),
            (
                "Daemon",
                if full { "loopback only" } else { "loopback" },
                tones.accent_text,
            ),
            (
                "Models",
                if full { "on the GPU" } else { "GPU" },
                tones.accent_text,
            ),
            ("Sandbox", "isolated", tones.accent_text),
        ];
        let any_live = s.data.runs.iter().any(|r| r.is_live());
        let tip = if c.look.ascii { ">" } else { "▶" };
        for (i, (a, b, col)) in parts.iter().enumerate() {
            let bx = x + i as i32 * (bw + LINK);
            kit::soft(c, bx, y, bw, 4, tones.surface);
            c.put(
                bx + 2,
                y + 1,
                a,
                *col,
                Ink {
                    bold: true,
                    bg: Some(tones.surface),
                    ..Ink::default()
                },
            );
            c.put(
                bx + 2,
                y + 2,
                b,
                tones.muted,
                Ink {
                    bg: Some(tones.surface),
                    ..Ink::default()
                },
            );
            if i < 3 {
                let p = if any_live {
                    ((s.now * 3.0 + i as f64).floor() as usize) % 3
                } else {
                    99
                };
                for (k, g) in ["─", "─", tip].into_iter().enumerate() {
                    c.put(
                        bx + bw + k as i32,
                        y + 1,
                        g,
                        if k == p {
                            tones.accent_text
                        } else {
                            tones.faint
                        },
                        Ink::default(),
                    );
                }
            }
        }
        let ext_count = match s.data.net.as_ref() {
            Some(NetStatus::Violation(v)) => v.len(),
            Some(NetStatus::LanScoped(v)) => v.len(),
            _ => 0,
        };
        let edge_x = x + 4 * bw + 3 * LINK + 3;
        for j in 0..4 {
            c.put(edge_x, y + j, "┊", tones.muted, Ink::default());
        }
        c.put(
            edge_x + 3,
            y + 1,
            &format!("{ext_count} out"),
            if ext_count == 0 { tones.ok } else { tones.bad },
            Ink {
                bold: true,
                ..Ink::default()
            },
        );
        c.put(edge_x + 3, y + 2, "internet", tones.muted, Ink::default());
        y += 5;
    }

    let half = if w >= 90 { w / 2 - 3 } else { w };

    // Video memory (only if daemon reported both).
    if let (Some(used), Some(total)) = (s.data.status.vram_used_mb, s.data.status.vram_total_mb) {
        if total > 0 && y + 3 < h - 2 {
            c.put(
                x,
                y,
                "Video memory",
                tones.text,
                Ink {
                    bold: true,
                    ..Ink::default()
                },
            );
            let rr = format!(
                "{:.1} of {:.1} GB",
                used as f64 / 1024.0,
                total as f64 / 1024.0
            );
            c.put(
                x + half - text::len(&rr) as i32,
                y,
                &rr,
                tones.muted,
                Ink::default(),
            );
            y += 1;
            let frac = (used as f64 / total as f64).clamp(0.0, 1.0);
            let used_w = ((frac * half as f64) + 0.5).floor() as i32;
            if pane::plain(c) {
                kit::meter(c, x, y, half, frac, tones.bubble, tones.raised);
            } else {
                c.fill(x, y, used_w, 1, tones.bubble);
            }
            if let Some(ref model) = s.data.status.model_resident {
                if used_w > 4 && !pane::plain(c) {
                    c.put(
                        x + 1,
                        y,
                        &text::cut(model, (used_w - 2) as usize),
                        tones.bubble_ink,
                        Ink {
                            bg: Some(tones.bubble),
                            ..Ink::default()
                        },
                    );
                }
            }
            if !pane::plain(c) {
                c.fill(x + used_w, y, (half - used_w).max(0), 1, tones.raised);
            }
            y += 2;
        }
    }

    // Activity heatmap from trailing events.
    if y + 4 < h - 2 {
        let now_unix = s.system.now_unix;
        let oldest_hours = s
            .system
            .audit_events
            .first()
            .and_then(|e| parse_rfc3339_unix(&e.ts))
            .map(|ts| ((now_unix - ts).max(0) / 3600) as u64)
            .unwrap_or(24);
        let title = if oldest_hours < 24 && !s.system.audit_events.is_empty() {
            format!("Activity, last {} hours", oldest_hours.max(1))
        } else {
            "Activity, last 24 hours".to_owned()
        };
        let mut grid = [[0u32; 24]; 6];
        for ev in &s.system.audit_events {
            let kind = audit_event_kind(ev);
            let Some(bucket) = activity_bucket(&kind) else {
                continue;
            };
            if let Some(ts) = parse_rfc3339_unix(&ev.ts) {
                let age_h = (now_unix - ts) / 3600;
                if (0..24).contains(&age_h) {
                    grid[bucket][(23 - age_h) as usize] += 1;
                }
            }
        }
        let y0 = y;
        pane::section(c, x, y, half, &title, None);
        y += 1;
        let sz = ((half - 11).min(48) / 24).max(1);
        for (ri, rname) in ACTIVITY_ROWS.iter().enumerate() {
            if y >= h - 3 {
                break;
            }
            c.put(x, y, rname, tones.muted, Ink::default());
            let max_c = grid[ri].iter().copied().max().unwrap_or(1).max(1);
            for (hi, &count) in grid[ri].iter().enumerate() {
                let (glyph, col) = if count == 0 {
                    (if c.look.ascii { "." } else { "·" }, tones.faint)
                } else {
                    let v = count as f64 / max_c as f64;
                    let ch = if c.look.ascii {
                        "#"
                    } else if v > 0.66 {
                        "■"
                    } else {
                        "▪"
                    };
                    (ch, mix(tones.raised, tones.accent_text, 0.25 + v * 0.75))
                };
                c.put(x + 11 + hi as i32 * sz, y, glyph, col, Ink::default());
            }
            y += 1;
        }

        if y < h - 3 {
            c.put(x + 11, y, "24 h ago", tones.muted, Ink::default());
            let lx = x + 11 + 10 * sz;
            if lx + 8 < x + 9 + 23 * sz {
                let (dot, mid, full) = if c.look.ascii {
                    (".", "#", "#")
                } else {
                    ("·", "▪", "■")
                };
                c.put(lx, y, dot, tones.faint, Ink::default());
                c.put(
                    lx + 2,
                    y,
                    mid,
                    mix(tones.raised, tones.accent_text, 0.55),
                    Ink::default(),
                );
                c.put(lx + 4, y, full, tones.accent_text, Ink::default());
            }
            c.put(x + 9 + 23 * sz, y, "now", tones.muted, Ink::default());
            y += 1;
        }

        let (status_s, status_col) = match s.system.audit_report.as_ref() {
            Some(rep) => match rep.status {
                AuditVerifyStatus::Verified if rep.ok => {
                    (format!("intact, {} records", rep.checked_events), tones.ok)
                }
                AuditVerifyStatus::Tampered => (
                    format!("broken: {}", rep.error.as_deref().unwrap_or("tampered")),
                    tones.bad,
                ),
                AuditVerifyStatus::KeyMissing => (
                    "cannot be checked, the key is missing".to_owned(),
                    tones.warn,
                ),
                AuditVerifyStatus::IoError => ("cannot be read".to_owned(), tones.warn),
                _ => ("cannot be checked".to_owned(), tones.warn),
            },
            None => ("not checked yet".to_owned(), tones.muted),
        };

        // Audit chain on right half (or compact single-line status when narrow).
        if half < w {
            let ax = x + half + 6;
            let aw = (w - half - 6).max(10);
            let mut z = y0;
            c.put(
                ax,
                z,
                "Audit chain",
                tones.text,
                Ink {
                    bold: true,
                    ..Ink::default()
                },
            );
            c.put(
                ax + 13,
                z,
                &text::cut(&status_s, (aw - 13).max(1) as usize),
                status_col,
                Ink::default(),
            );
            z += 2;
            for ev in s.system.audit_events.iter().rev().take(5) {
                if z >= h - 3 {
                    break;
                }
                let sent = kind_to_sentence(&audit_event_kind(ev));
                let hash8: String = ev.hash.chars().take(8).collect();
                let seq_s = ev.seq.to_string();
                let seq_w = text::len(&seq_s) as i32;
                let seq_x = (ax + aw - seq_w).max(ax + 14);
                let hash_x = (seq_x - 10).max(ax + 3);
                let sent_w = (hash_x - (ax + 4)).max(1) as usize;
                c.put(ax, z, "◆", tones.accent_text, Ink::default());
                c.put(
                    ax + 3,
                    z,
                    &text::cut(&sent, sent_w),
                    tones.text2,
                    Ink::default(),
                );
                c.put(hash_x, z, &hash8, tones.muted, Ink::default());
                c.put(seq_x, z, &seq_s, tones.muted, Ink::default());
                z += 1;
            }
        } else if y + 1 < h - 2 {
            y += 1;
            let compact = format!("Audit chain: {status_s}");
            c.put(
                x,
                y,
                &text::cut(&compact, w.max(1) as usize),
                status_col,
                Ink::default(),
            );
            y += 1;
        }
    }

    y += 1;
    if y + 2 < h - 2 && !s.data.runs.is_empty() {
        pane::section(c, x, y, half, "Runs today", Some(s.data.runs.len()));
        y += 1;
        for run in s.data.runs.iter().take(4) {
            if y >= h - 2 {
                break;
            }
            let (mark, col) = if run.is_live() {
                (kit::spin(s.now, s.still), tones.accent_text)
            } else if run.status == "completed" {
                ("✓", tones.ok)
            } else {
                ("●", tones.warn)
            };
            c.put(x, y, mark, col, Ink::default());
            c.put(
                x + 3,
                y,
                &text::cut(&run.prompt, (w - 16).max(1) as usize),
                tones.text2,
                Ink::default(),
            );
            y += 1;
        }
    }

    chrome::hints(
        c,
        &[
            ("← →", "section"),
            ("enter", "check the chain"),
            ("ctrl r", "refresh"),
            ("ctrl k", "anything"),
        ],
    );
}

fn draw_models(c: &mut Canvas<msg::Act>, s: &DeskState, tab_items: &[(&str, msg::Act)]) {
    let w = c.w;
    let h = c.h;
    let tones = c.tones;
    let lw = if w < 84 {
        w
    } else {
        50.min((w as f64 * 0.36).floor() as i32)
    };
    c.fill(
        0,
        1,
        lw,
        h - 2,
        if lw < w { tones.side } else { tones.canvas },
    );
    pane::frame(c, lw);
    kit::tabs(c, 3, 2, tab_items, 1, tones.accent);
    let y = 5;
    if s.data.models.is_empty() {
        c.put(3, y, "No models configured.", tones.muted, Ink::default());
        if lw < w {
            pane::empty(
                c,
                lw + 4,
                5,
                w - lw - 8,
                h - 7,
                "No model to show",
                "Models this machine can run show up here.",
                &[("ctrl r", "look again")],
            );
        }
        chrome::hints(c, &[("ctrl r", "refresh"), ("ctrl k", "anything")]);
        return;
    }
    let row_h = if s.system.density_compact { 2 } else { 3 };
    let list_top = y;
    let list_bot = h - 2;
    let view_h = (list_bot - list_top).max(1);
    let total_h = s.data.models.len() as i32 * row_h;
    let sel_y = s.system.model_selected as i32 * row_h;
    let scroll = if sel_y + 2 > view_h {
        (sel_y + 2 - view_h).max(0)
    } else {
        0
    };
    for (i, m) in s.data.models.iter().enumerate() {
        let ry = list_top + i as i32 * row_h - scroll;
        if ry < list_top || ry + 1 >= list_bot {
            continue;
        }
        let on = i == s.system.model_selected;
        if on {
            kit::row_bg(c, 1, ry, lw - 2, 2, tones.raised);
        }
        let bg = if on {
            tones.raised
        } else if lw < w {
            tones.side
        } else {
            tones.canvas
        };
        let size = m
            .size_bytes
            .map(|b| format!("{:.1} GB", b as f64 / 1_073_741_824.0))
            .unwrap_or_else(|| "-".to_owned());
        c.put(
            4,
            ry,
            &text::cut(&m.id, (lw - 16).max(1) as usize),
            if on { tones.text } else { tones.text2 },
            Ink {
                bold: on,
                bg: Some(bg),
                ..Ink::default()
            },
        );
        c.put(
            lw - 3 - text::len(&size) as i32,
            ry,
            &size,
            tones.muted,
            Ink {
                bg: Some(bg),
                ..Ink::default()
            },
        );
        let (sub, scol) = if m.resident {
            ("loaded".to_owned(), tones.ok)
        } else if let Some(ref reason) = m.missing_reason {
            (format!("missing: {reason}"), tones.warn)
        } else if !m.available {
            ("unavailable".to_owned(), tones.warn)
        } else {
            ("ready".to_owned(), tones.muted)
        };
        c.put(
            4,
            ry + 1,
            &text::cut(&sub, (lw - 8).max(1) as usize),
            scol,
            Ink {
                bg: Some(bg),
                ..Ink::default()
            },
        );
        c.hit(0, ry, lw, 2, msg::Act::System(Act::SelectModel(i)));
    }
    if total_h > view_h {
        kit::scrollbar(c, (lw - 1).max(0), list_top, view_h, total_h, scroll, |_| {
            msg::Act::Nothing
        });
    }
    if lw < w {
        if let Some(m) = s.data.models.get(s.system.model_selected) {
            let dw = w - lw - 8;
            pane::title(c, lw + 4, dw, "Model");
            let state = if m.resident {
                "loaded".to_owned()
            } else if let Some(ref reason) = m.missing_reason {
                format!("missing: {reason}")
            } else if m.available {
                "ready, not loaded".to_owned()
            } else {
                "unavailable".to_owned()
            };
            let mut doc = format!("# {}\n\n= State|{state}", m.id);
            if let Some(b) = m.size_bytes {
                doc.push_str(&format!("\n= Size|{:.1} GB", b as f64 / 1_073_741_824.0));
            }
            text::doc(c, lw + 4, 5, dw, &doc, f64::INFINITY);
        }
    }
    chrome::hints(
        c,
        &[
            ("↑↓", "move"),
            ("enter", "load model"),
            ("ctrl k", "anything"),
        ],
    );
}

fn draw_activity(c: &mut Canvas<msg::Act>, s: &DeskState, tab_items: &[(&str, msg::Act)]) {
    let w = c.w;
    let h = c.h;
    let tones = c.tones;
    let lw = if w < 84 {
        w
    } else {
        50.min((w as f64 * 0.4).floor() as i32)
    };
    c.fill(
        0,
        1,
        lw,
        h - 2,
        if lw < w { tones.side } else { tones.canvas },
    );
    pane::frame(c, lw);
    kit::tabs(c, 3, 2, tab_items, 2, tones.accent);
    let offset = s.system.offset_secs;

    let mut y = 5;
    if s.system.activity_filter_active || !s.system.activity_filter.is_empty() {
        c.put(
            3,
            y,
            &format!("/ {}", s.system.activity_filter),
            tones.accent_text,
            Ink::default(),
        );
        y += 2;
    }
    let list = filtered_activity(s);
    if list.is_empty() {
        c.put(
            3,
            y,
            "No audit records loaded.",
            tones.muted,
            Ink::default(),
        );
        if lw < w {
            pane::empty(
                c,
                lw + 4,
                5,
                w - lw - 8,
                h - 7,
                "No record open",
                "Records of what MAOS did open here.",
                &[("ctrl r", "load records")],
            );
        }
        chrome::hints(
            c,
            &[
                ("/", "filter"),
                ("ctrl r", "refresh"),
                ("ctrl k", "anything"),
            ],
        );
        return;
    }
    let row_h = if s.system.density_compact { 2 } else { 3 };
    let list_top = y;
    let list_bot = h - 2;
    let view_h = (list_bot - list_top).max(1);
    let total_h = list.len() as i32 * row_h;
    let sel_y = s.system.activity_selected as i32 * row_h;
    let scroll = if sel_y + 2 > view_h {
        (sel_y + 2 - view_h).max(0)
    } else {
        0
    };
    for (i, ev) in list.iter().enumerate() {
        let ry = list_top + i as i32 * row_h - scroll;
        if ry < list_top || ry + 1 >= list_bot {
            continue;
        }
        let on = i == s.system.activity_selected;
        if on {
            kit::row_bg(c, 1, ry, lw - 2, 2, tones.raised);
        }
        let bg = if on {
            tones.raised
        } else if lw < w {
            tones.side
        } else {
            tones.canvas
        };
        let sent = kind_to_sentence(&audit_event_kind(ev));
        let tm = clock_with_offset(&ev.ts, offset);
        c.put(
            4,
            ry,
            &text::cut(&sent, (lw - 12).max(1) as usize),
            if on { tones.text } else { tones.text2 },
            Ink {
                bold: on,
                bg: Some(bg),
                ..Ink::default()
            },
        );
        c.put(
            lw - 3 - text::len(&tm) as i32,
            ry,
            &tm,
            tones.muted,
            Ink {
                bg: Some(bg),
                ..Ink::default()
            },
        );
        let hash8: String = ev.hash.chars().take(8).collect();
        let meta = format!("#{} · {hash8}", ev.seq);
        c.put(
            4,
            ry + 1,
            &meta,
            tones.muted,
            Ink {
                bg: Some(bg),
                ..Ink::default()
            },
        );
        c.hit(0, ry, lw, 2, msg::Act::System(Act::SelectActivity(i)));
    }
    if total_h > view_h {
        kit::scrollbar(c, (lw - 1).max(0), list_top, view_h, total_h, scroll, |_| {
            msg::Act::Nothing
        });
    }

    if lw < w {
        if let Some(ev) = list.get(s.system.activity_selected) {
            let detail = format_activity_detail(ev);
            let dx = lw + 4;
            let dw = (w - lw - 8).max(8);
            let dh = (h - 7).max(1);
            pane::title(c, dx, dw, "Record");
            let page_h = estimate_doc_height(&detail, dw, dh + 20);
            let mut page =
                Canvas::<msg::Act>::new(dw, page_h, tones.canvas, tones, c.look);
            let end = text::doc(&mut page, 0, 0, dw, &detail, f64::INFINITY);
            let sy = s.system.detail_scroll.clamp(0, (end - dh).max(0));
            c.blit(&page, sy, dx, 5, dh.min(end.max(1)));
            if end > dh {
                kit::scrollbar(c, (dx + dw).min(c.w - 1), 5, dh, end, sy, |_| {
                    msg::Act::Nothing
                });
            }
        }
    }
    chrome::hints(
        c,
        &[("↑↓", "move"), ("/", "filter"), ("ctrl k", "anything")],
    );
}

fn draw_settings(c: &mut Canvas<msg::Act>, s: &DeskState, tab_items: &[(&str, msg::Act)]) {
    let tones = c.tones;
    pane::frame(c, 0);
    kit::tabs(c, 3, 2, tab_items, 3, tones.accent);
    let rows: [(&str, &str, String); 5] = [
        ("theme", "Theme", s.theme.label().to_owned()),
        (
            "faces",
            "Coworker faces",
            match s.system.face_pref {
                crate::terminal_prefs::FacePref::Auto => "Automatic",
                crate::terminal_prefs::FacePref::Smooth => "Smooth",
                crate::terminal_prefs::FacePref::Simple => "Simple",
                crate::terminal_prefs::FacePref::Initials => "Initials",
            }
            .to_owned(),
        ),
        (
            "motion",
            "Motion",
            match s.system.motion_mode {
                crate::terminal_prefs::MotionMode::Auto => "Automatic",
                crate::terminal_prefs::MotionMode::Full => "Full",
                crate::terminal_prefs::MotionMode::Reduced => "Reduced",
            }
            .to_owned(),
        ),
        (
            "density",
            "Density",
            if s.system.density_compact {
                "Compact"
            } else {
                "Comfortable"
            }
            .to_owned(),
        ),
        (
            "mouse",
            "Mouse",
            if s.mouse { "On" } else { "Off" }.to_owned(),
        ),
    ];

    let mut y = 5;
    for (i, (key_name, label, val)) in rows.iter().enumerate() {
        let on = s.system.setting_selected == Some(i);
        if on {
            kit::row_bg(c, 2, y, (c.w - 4).min(60), 1, tones.raised);
        }
        let bg = if on { tones.raised } else { tones.canvas };
        c.put(
            4,
            y,
            label,
            if on { tones.text } else { tones.text2 },
            Ink {
                bold: on,
                bg: Some(bg),
                ..Ink::default()
            },
        );
        let shown = if let Some(src) = setting_override(s, key_name) {
            format!("set by {src}")
        } else if on {
            format!("‹ {val} ›")
        } else {
            val.clone()
        };
        let col = if setting_override(s, key_name).is_some() {
            tones.warn
        } else {
            tones.accent_text
        };
        c.put(
            26,
            y,
            &shown,
            col,
            Ink {
                bold: on,
                bg: Some(bg),
                ..Ink::default()
            },
        );
        c.hit(
            2,
            y,
            (c.w - 4).min(60),
            1,
            msg::Act::System(Act::SelectSetting(i)),
        );
        y += if s.system.density_compact { 1 } else { 2 };
    }

    y += 1;
    let addr = s.data.base_url.as_deref().unwrap_or("-");
    let ver = s.data.status.version.as_deref().unwrap_or("-");
    let prefs = s.system.prefs_dir.as_deref().unwrap_or("-");
    pane::section(c, 4, y, (c.w - 8).min(56), "About", None);
    let val_w = (c.w - 30).max(1) as usize;
    for (label, val) in [
        ("Daemon address", addr),
        ("Version", ver),
        ("Preferences folder", prefs),
    ] {
        y += 1;
        c.put(4, y, label, tones.muted, Ink::default());
        c.put(26, y, &text::cut(val, val_w), tones.text2, Ink::default());
    }
    chrome::hints(
        c,
        &[
            ("↑↓", "row"),
            ("← →", "change"),
            ("tab", "next room"),
            ("ctrl k", "anything"),
        ],
    );
}

pub async fn run(fx: Fx, ctx: Ctx) {
    let _permit = ctx.gate.clone().acquire_owned().await.ok();
    match fx {
        Fx::VerifyAndFetchAudit => {
            let report = ctx.client.verify_audit().await.map_err(|e| e.message);
            let events = match report
                .as_ref()
                .ok()
                .and_then(|r| audit_since(r.checked_events))
            {
                Some(since) => ctx.client.fetch_audit(since).await.unwrap_or_default(),
                None => Vec::new(),
            };
            let _ = ctx.tx.send(msg::Msg::System(Msg::Audit { report, events }));
        }
        Fx::LoadModel(model_id) => {
            let res = ctx
                .client
                .load_model(&model_id)
                .await
                .map(|_| ())
                .map_err(|e| e.message);
            let _ = ctx.tx.send(msg::Msg::System(Msg::ModelLoaded {
                model_id,
                result: res,
            }));
        }
        Fx::RefreshModels => {
            let _ = ctx.tx.send(msg::Msg::Core(msg::CoreMsg::AuditChecked {
                ok: true,
                events: 0,
                err: None,
            }));
        }
        Fx::SavePref(key, val) => {
            if let Err(err) = crate::terminal_prefs::TerminalPrefs::update_field_atomic(
                &ctx.prefs_path,
                key,
                &val,
            ) {
                let _ = ctx.tx.send(msg::Msg::Toast(
                    Tone::Warn,
                    format!("Could not save {key}: {err}"),
                ));
            }
        }
    }
}
