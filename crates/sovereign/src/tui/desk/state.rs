//! Core state (`DeskState`, `Shared`, `Conn`, `Life`) and pure state helpers for the MAOS desk TUI.

use super::canvas::{Canvas, Look};
use super::dive;
use super::face::{FaceSet, Faces, Mood};
use super::msg::{Act, Draft, Msg, Overlay, Popup, Room, Toast, Tone};
use super::rooms;
use super::rows::{
    build_asks, default_crew, Ask, FileRow, InboxRow, Mate, ModelRow, RoutineRow, RunRow, ThreadRow,
};
use super::tone::{for_theme, Tones};
use crate::cli_output::sanitize_terminal_text;
use crate::tui::shell::state::StatusSnapshot;
use crate::tui::shell::theme::{ColorMode, ThemeId};
use sovereign_types::{ApprovalRequest, NetStatus};
use std::collections::{HashMap, HashSet};

pub const NAP_SECS: f64 = 45.0;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Conn {
    #[default]
    Loading,
    Connected,
    Reconnecting,
    Down(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Poke {
    pub id: String,
    pub t: f64,
    pub n: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gaze {
    pub x: i32,
    pub y: i32,
    pub t: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Life {
    pub poke: Option<Poke>,
    pub gaze: Option<Gaze>,
    pub woke: f64,
    pub woke0: f64,
    pub size: HashMap<String, f64>,
    pub esc_at: f64,
    pub ctrl_c_at: f64,
    pub health_fails: u8,
    pub ask_alert: Option<(String, String, f64)>, // (ask_id, name, at)
    pub seen_ask_ids: HashSet<String>,
    pub fade_until: f64,
}

impl Life {
    pub fn new() -> Self {
        Self {
            poke: None,
            gaze: None,
            woke: 0.0,
            woke0: -9.0,
            size: HashMap::new(),
            esc_at: -9.0,
            ctrl_c_at: -9.0,
            health_fails: 0,
            ask_alert: None,
            seen_ask_ids: HashSet::new(),
            fade_until: 0.0,
        }
    }
}

pub struct Shared {
    pub conn: Conn,
    pub loaded: bool,
    pub ok_at: Option<f64>,
    pub ring_on: bool,
    pub local: bool,
    pub dive_enabled: bool,
    pub status: StatusSnapshot,
    pub net: Option<NetStatus>,
    pub crew: Vec<Mate>,
    pub raw_approvals: Vec<ApprovalRequest>,
    pub raw_inbox: Vec<InboxRow>,
    pub asks: Vec<Ask>,
    pub fyi: Vec<InboxRow>,
    pub runs: Vec<RunRow>,
    pub threads: Vec<ThreadRow>,
    pub routines: Vec<RoutineRow>,
    pub models: Vec<ModelRow>,
    pub model: Option<String>,
    pub files: Vec<FileRow>,
    pub last_seen: Option<String>,
    pub base_url: Option<String>,
    pub bell_on_approval: bool,
    pub dry_run: bool,
    pub vault_graph_open: bool,
    pub sending_ids: HashSet<String>,
    pub drawn_draft_sha: HashMap<String, Option<String>>,
    pub last_err: Option<String>,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            conn: Conn::Loading,
            loaded: false,
            ok_at: None,
            ring_on: true,
            local: true,
            dive_enabled: false,
            status: StatusSnapshot::default(),
            net: None,
            crew: default_crew(),
            raw_approvals: Vec::new(),
            raw_inbox: Vec::new(),
            asks: Vec::new(),
            fyi: Vec::new(),
            runs: Vec::new(),
            threads: Vec::new(),
            routines: Vec::new(),
            models: Vec::new(),
            model: None,
            files: Vec::new(),
            last_seen: None,
            base_url: None,
            bell_on_approval: false,
            dry_run: false,
            vault_graph_open: false,
            sending_ids: HashSet::new(),
            drawn_draft_sha: HashMap::new(),
            last_err: None,
        }
    }
}

impl Shared {
    pub fn rebuild_asks(&mut self) {
        self.asks = build_asks(
            &self.raw_approvals,
            &self.raw_inbox,
            &self.threads,
            &self.routines,
            &self.crew,
        );
        self.fyi = self
            .raw_inbox
            .iter()
            .filter(|r| r.tab == "fyi" && r.resolved_at.is_none())
            .cloned()
            .collect();
    }

    pub fn mate(&self, id: &str) -> Option<&Mate> {
        self.crew.iter().find(|m| m.id == id)
    }

    pub fn mate_name(&self, id: &str) -> String {
        if id == "lead" {
            return "Ring".to_owned();
        }
        self.mate(id)
            .map(|m| m.name.clone())
            .unwrap_or_else(|| id.to_owned())
    }

    pub fn ask_by_id(&self, id: &str) -> Option<&Ask> {
        self.asks.iter().find(|a| a.id == id)
    }

    pub fn model_label(&self) -> String {
        if let Some(ref chosen) = self.model {
            return chosen.clone();
        }
        if let Some(res) = self
            .status
            .model_resident
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            format!("Auto · {res}")
        } else {
            "Auto".to_owned()
        }
    }

    pub fn has_live_run_for(&self, who: &str) -> bool {
        self.runs.iter().any(|r| {
            if !r.is_live() {
                return false;
            }
            if let Some(tid) = r.thread_id.as_deref() {
                if let Some(t) = self.threads.iter().find(|t| t.thread_id == tid) {
                    let owner = if t.who.is_empty() {
                        super::rows::infer_coworker_id(&t.title, &self.crew)
                    } else {
                        t.who.clone()
                    };
                    return owner == who;
                }
            }
            super::rows::infer_coworker_id(&r.prompt, &self.crew) == who
        })
    }

    pub fn live_run_workers(&self) -> Vec<String> {
        let mut names = Vec::new();
        for r in &self.runs {
            if !r.is_live() {
                continue;
            }
            let owner = r
                .thread_id
                .as_deref()
                .and_then(|tid| self.threads.iter().find(|t| t.thread_id == tid))
                .map(|t| {
                    if t.who.is_empty() {
                        super::rows::infer_coworker_id(&t.title, &self.crew)
                    } else {
                        t.who.clone()
                    }
                })
                .unwrap_or_else(|| super::rows::infer_coworker_id(&r.prompt, &self.crew));
            let name = self.mate_name(&owner);
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }
}

pub struct DeskState {
    pub now: f64,
    pub size: (i32, i32),
    pub still: bool,
    pub look: Look,
    pub theme: ThemeId,
    pub tones: Tones,
    pub faces: Faces,
    pub face_set: FaceSet,
    pub room: Room,
    pub tab: [usize; 7],
    pub who: String,
    pub scroll: i32,
    pub open: bool,
    pub text: String,
    pub cur: usize,
    pub pasted: bool,
    pub completed: bool,
    pub pop: usize,
    pub hist: Vec<String>,
    pub hist_at: Option<usize>,
    pub drafts: HashMap<String, Draft>,
    pub overlay: Option<Overlay>,
    pub query: String,
    pub result: usize,
    pub search_files_only: bool,
    pub toast: Option<Toast>,
    pub side: bool,
    pub details: bool,
    pub mouse: bool,
    pub quit: bool,
    pub life: Life,
    pub shown_card: Option<String>,
    pub first_seen: HashMap<String, f64>,
    pub popup: Option<Popup>,
    pub last_canvas: Option<Canvas<Act>>,
    pub data: Shared,
    pub home: rooms::home::State,
    pub team: rooms::team::State,
    pub code: rooms::code::State,
    pub inbox: rooms::inbox::State,
    pub library: rooms::library::State,
    pub routines: rooms::routines::State,
    pub system: rooms::system::State,
    pub dive: dive::State,
}

impl DeskState {
    #[allow(clippy::default_constructed_unit_structs)]
    pub fn new(
        theme: ThemeId,
        color: ColorMode,
        ascii: bool,
        still: bool,
        face_set: FaceSet,
    ) -> Self {
        Self {
            now: 0.0,
            size: (120, 36),
            still,
            look: Look { color, ascii },
            theme,
            tones: for_theme(theme),
            faces: Faces::new(face_set),
            face_set,
            room: Room::Home,
            tab: [0; 7],
            who: "lead".to_owned(),
            scroll: 0,
            open: false,
            text: String::new(),
            cur: 0,
            pasted: false,
            completed: false,
            pop: 0,
            hist: Vec::new(),
            hist_at: None,
            drafts: HashMap::new(),
            overlay: None,
            query: String::new(),
            result: 0,
            search_files_only: false,
            toast: None,
            side: true,
            details: true,
            mouse: true,
            quit: false,
            life: Life::new(),
            shown_card: None,
            first_seen: HashMap::new(),
            popup: None,
            last_canvas: None,
            data: Shared::default(),
            home: rooms::home::State::default(),
            team: rooms::team::State::default(),
            code: rooms::code::State::default(),
            inbox: rooms::inbox::State::default(),
            library: rooms::library::State::default(),
            routines: rooms::routines::State::default(),
            system: rooms::system::State::default(),
            dive: dive::State::default(),
        }
    }

    pub fn set_theme(&mut self, theme: ThemeId) {
        self.theme = theme;
        self.tones = for_theme(theme);
    }

    pub fn set_face_set(&mut self, set: FaceSet) {
        self.face_set = set;
        self.faces.set_faces(set);
    }

    pub fn say(&mut self, text: impl Into<String>, tone: Tone) {
        self.toast = Some(Toast {
            text: sanitize_terminal_text(&text.into()),
            tone,
            at: self.now,
        });
    }

    pub fn toast_active(&self) -> bool {
        let Some(ref toast) = self.toast else {
            return false;
        };
        let ttl = if toast.tone == Tone::Warn { 6.0 } else { 3.2 };
        self.now - toast.at < ttl
    }

    pub fn place(&self) -> String {
        match self.room {
            Room::Home => rooms::home::place(self),
            Room::Team => rooms::team::place(self),
            Room::Code => rooms::code::place(self),
            Room::Inbox => rooms::inbox::place(self),
            Room::Routines => rooms::routines::place(self),
            Room::Library => rooms::library::place(self),
            Room::System => rooms::system::place(self),
        }
    }

    pub fn can_type(&self) -> bool {
        if !self.data.ring_on && matches!(self.room, Room::Home | Room::Team | Room::Inbox) {
            return false;
        }
        match self.room {
            Room::Home => rooms::home::can_type(self),
            Room::Team => rooms::team::can_type(self),
            Room::Code => rooms::code::can_type(self),
            Room::Inbox => rooms::inbox::can_type(self),
            Room::Routines => rooms::routines::can_type(self),
            Room::Library => rooms::library::can_type(self),
            Room::System => rooms::system::can_type(self),
        }
    }

    pub fn go(&mut self, room: Room, tab: Option<usize>, who: Option<&str>) -> Vec<super::msg::Fx> {
        self.save_draft();
        self.room = room;
        if let Some(t) = tab {
            let max_tabs = room.tabs().len();
            if max_tabs > 0 {
                self.tab[room.idx()] = t.min(max_tabs - 1);
            }
        }
        if let Some(w) = who {
            self.who = w.to_owned();
        }
        self.overlay = None;
        self.search_files_only = false;
        self.scroll = 0;
        self.open = false;
        self.pop = 0;
        self.restore_draft();
        match room {
            Room::Home => rooms::home::enter(self),
            Room::Team => rooms::team::enter(self),
            Room::Code => rooms::code::enter(self),
            Room::Inbox => rooms::inbox::enter(self),
            Room::Routines => rooms::routines::enter(self),
            Room::Library => rooms::library::enter(self),
            Room::System => rooms::system::enter(self),
        }
    }

    pub fn talk(&mut self, who: &str) -> Vec<super::msg::Fx> {
        self.go(Room::Team, None, Some(who))
    }

    pub fn save_draft(&mut self) {
        let key = self.place();
        if self.text.is_empty() {
            self.drafts.remove(&key);
        } else {
            self.drafts.insert(
                key,
                Draft {
                    text: self.text.clone(),
                    cur: self.cur,
                    pasted: self.pasted,
                    completed: self.completed,
                },
            );
        }
    }

    pub fn restore_draft(&mut self) {
        let key = self.place();
        if let Some(d) = self.drafts.get(&key).cloned() {
            self.text = d.text;
            let len_c = self.text.chars().count();
            self.cur = d.cur.min(len_c);
            self.pasted = d.pasted;
            self.completed = d.completed;
        } else {
            self.text.clear();
            self.cur = 0;
            self.pasted = false;
            self.completed = false;
        }
    }

    pub fn text_len_chars(&self) -> usize {
        self.text.chars().count()
    }

    fn byte_at_char(s: &str, char_idx: usize) -> usize {
        s.char_indices()
            .nth(char_idx)
            .map(|(b, _)| b)
            .unwrap_or(s.len())
    }

    /// Edit `self.text` by character index `[a, b)`, replacing with `insert`.
    /// Clears `pasted` and `completed` only when the text becomes empty.
    pub fn edit(&mut self, a: usize, b: usize, insert: &str) {
        let total = self.text_len_chars();
        let a_c = a.min(total);
        let b_c = b.min(total).max(a_c);
        let start = Self::byte_at_char(&self.text, a_c);
        let end = Self::byte_at_char(&self.text, b_c);
        self.text.replace_range(start..end, insert);
        self.cur = a_c + insert.chars().count();
        self.pop = 0;
        self.hist_at = None;
        if self.text.is_empty() {
            self.pasted = false;
            self.completed = false;
        }
    }

    pub fn set_text(&mut self, text: String) {
        self.cur = text.chars().count();
        self.text = text;
        self.pop = 0;
        self.hist_at = None;
        if self.text.is_empty() {
            self.pasted = false;
            self.completed = false;
        }
    }

    pub fn clear_text(&mut self) {
        self.text.clear();
        self.cur = 0;
        self.pop = 0;
        self.pasted = false;
        self.completed = false;
        self.hist_at = None;
    }

    pub fn word_left(&self) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        let mut i = self.cur.min(chars.len());
        while i > 0 && chars[i - 1].is_whitespace() {
            i -= 1;
        }
        while i > 0 && !chars[i - 1].is_whitespace() {
            i -= 1;
        }
        i
    }

    pub fn asleep(&self) -> bool {
        self.now - self.life.woke > NAP_SECS
            && self.text.is_empty()
            && !self.data.runs.iter().any(RunRow::is_live)
    }

    pub fn wake(&mut self) {
        if self.asleep() {
            self.life.woke0 = self.now;
        }
        self.life.woke = self.now;
    }

    pub fn poke(&mut self, id: &str) {
        let n = match self.life.poke.as_ref() {
            Some(p) if p.id == id && self.now - p.t < 1.5 => p.n + 1,
            _ => 1,
        };
        self.life.poke = Some(Poke {
            id: id.to_owned(),
            t: self.now,
            n,
        });
    }

    pub fn poke_mood(&self, id: &str) -> (Option<Mood>, f64, Option<(f64, f64)>) {
        let Some(p) = self.life.poke.as_ref().filter(|p| p.id == id) else {
            return (None, 0.0, None);
        };
        let dt = self.now - p.t;
        if dt >= 2.0 {
            return (None, 0.0, None);
        }
        let up = if !self.still && dt < 0.36 {
            ((dt / 0.36) * std::f64::consts::PI).sin() * 0.95
        } else {
            0.0
        };
        if p.n >= 4 {
            let look = if dt < 1.2 {
                Some(((dt * 11.0).cos(), (dt * 11.0).sin()))
            } else {
                Some((0.0, 0.0))
            };
            (None, up, look)
        } else {
            let mood = match (p.n.saturating_sub(1)) % 3 {
                0 => Mood::Happy,
                1 => Mood::Wink,
                _ => Mood::Wow,
            };
            (Some(mood), up, None)
        }
    }

    pub fn waiting_count(&self) -> usize {
        self.data.asks.len()
    }

    pub fn has_visible_working(&self) -> bool {
        if matches!(self.room, Room::Home | Room::Team | Room::Inbox) {
            return self.data.runs.iter().any(RunRow::is_live);
        }
        false
    }

    pub fn is_animating(&self) -> bool {
        if self.toast_active() || self.data.vault_graph_open {
            return true;
        }
        if self.now < self.life.fade_until {
            return true;
        }
        if let Some(ref p) = self.life.poke {
            if self.now - p.t < 2.0 {
                return true;
            }
        }
        if self.now - self.life.woke0 < 0.5 {
            return true;
        }
        if self.dive.has_countdown() {
            return true;
        }
        self.has_visible_working()
    }

    pub fn sync_first_seen(&mut self) {
        if self.overlay.is_some() {
            self.shown_card = None;
        }
        if let Some(ref id) = self.shown_card {
            self.first_seen.entry(id.clone()).or_insert(self.now);
            let draft_sha = self
                .data
                .ask_by_id(id)
                .and_then(|a| a.card.as_ref())
                .and_then(|c| c.draft_sha256.clone());
            self.data.drawn_draft_sha.insert(id.clone(), draft_sha);
        }
        let valid: HashSet<&str> = self.data.asks.iter().map(|a| a.id.as_str()).collect();
        self.first_seen.retain(|id, _| valid.contains(id.as_str()));
        self.data
            .drawn_draft_sha
            .retain(|id, _| valid.contains(id.as_str()));
    }

    pub fn apply_msg(&mut self, msg: Msg) -> Vec<super::msg::Fx> {
        match msg {
            Msg::Core(core_msg) => self.apply_core_msg(core_msg),
            Msg::Team(m) => rooms::team::apply(self, m),
            Msg::Code(m) => rooms::code::apply(self, m),
            Msg::Inbox(m) => rooms::inbox::apply(self, m),
            Msg::Library(m) => rooms::library::apply(self, m),
            Msg::Routines(m) => rooms::routines::apply(self, m),
            Msg::System(m) => rooms::system::apply(self, m),
            Msg::Dive(m) => dive::apply(self, m),
            Msg::Toast(tone, text) => {
                self.say(text, tone);
                Vec::new()
            }
        }
    }

    fn apply_core_msg(&mut self, msg: super::msg::CoreMsg) -> Vec<super::msg::Fx> {
        use super::msg::{CoreFx, CoreMsg};
        match msg {
            CoreMsg::Connected { base_url, local } => {
                self.data.base_url = Some(base_url);
                self.data.local = local;
                self.data.conn = Conn::Connected;
                self.life.health_fails = 0;
                vec![Fx::Core(CoreFx::Refresh), Fx::Core(CoreFx::RefreshSlow)]
            }
            CoreMsg::ConnectFailed(reason) => {
                self.data.conn = Conn::Down(reason);
                Vec::new()
            }
            CoreMsg::Fast(fast) => {
                let mut fx = Vec::new();
                if fast.health_ok {
                    self.data.conn = Conn::Connected;
                    self.data.ok_at = Some(self.now);
                    self.life.health_fails = 0;
                } else {
                    self.life.health_fails = self.life.health_fails.saturating_add(1);
                    if self.life.health_fails >= 3 {
                        let reason = fast
                            .health_err
                            .unwrap_or_else(|| "daemon did not answer".to_owned());
                        self.data.conn = Conn::Down(reason);
                    } else if matches!(self.data.conn, Conn::Connected | Conn::Loading) {
                        self.data.conn = Conn::Reconnecting;
                    }
                }
                if let Some(status) = fast.status {
                    self.data.status = status;
                }
                if fast.net.is_some() {
                    self.data.net = fast.net;
                }
                if let Some(approvals) = fast.approvals {
                    self.data.raw_approvals = approvals;
                }
                if let Some(inbox_items) = fast.inbox_items {
                    self.data.raw_inbox = inbox_items;
                }
                let prev_live_ids: HashSet<String> = self
                    .data
                    .runs
                    .iter()
                    .filter(|r| r.is_live())
                    .map(|r| r.run_id.clone())
                    .collect();
                if let Some(runs) = fast.runs {
                    let now_live: HashSet<String> = runs
                        .iter()
                        .filter(|r| r.is_live())
                        .map(|r| r.run_id.clone())
                        .collect();
                    if prev_live_ids.iter().any(|id| !now_live.contains(id)) {
                        fx.push(Fx::Core(CoreFx::RefreshSlow));
                    }
                    self.data.runs = runs;
                }
                let had_loaded = self.data.loaded;
                self.data.rebuild_asks();
                self.data.loaded = true;
                for ask in &self.data.asks {
                    if self.life.seen_ask_ids.insert(ask.id.clone()) && had_loaded {
                        let visible = self.shown_card.as_deref() == Some(ask.id.as_str());
                        if !visible {
                            let who_name = self.data.mate_name(&ask.who);
                            self.life.ask_alert = Some((ask.id.clone(), who_name, self.now));
                            if self.data.bell_on_approval {
                                fx.push(Fx::Core(CoreFx::Bell));
                            }
                        }
                    }
                }
                if let Some(err) = fast.err {
                    self.data.last_err = Some(err);
                }
                fx
            }
            CoreMsg::Slow(slow) => {
                if let Some(on) = slow.ring_on {
                    self.data.ring_on = on;
                }
                if let Some(dive_en) = slow.dive_enabled {
                    self.data.dive_enabled = dive_en;
                }
                if let Some(bots) = slow.bots {
                    self.data.crew =
                        super::rows::build_crew(&bots, self.data.local, self.data.dive_enabled);
                } else if slow.dive_enabled.is_some() {
                    let base = self.data.crew.clone();
                    self.data.crew =
                        super::rows::build_crew(&base, self.data.local, self.data.dive_enabled);
                }
                if let Some(threads) = slow.threads {
                    self.data.threads = threads;
                }
                if let Some(routines) = slow.routines {
                    self.data.routines = routines;
                }
                if let Some(models) = slow.models {
                    self.data.models = models;
                }
                if slow.resident_model.is_some() {
                    self.data.status.model_resident = slow.resident_model;
                }
                if let Some(files) = slow.files {
                    self.data.files = files;
                }
                self.data.rebuild_asks();
                if let Some(err) = slow.err {
                    self.data.last_err = Some(err);
                }
                Vec::new()
            }
            CoreMsg::DecisionFinished { id, allow, result } => {
                self.data.sending_ids.remove(&id);
                match result {
                    Ok(()) => {
                        self.data.raw_approvals.retain(|r| r.id != id);
                        self.data
                            .raw_inbox
                            .retain(|i| i.item_id != id && i.approval_id.as_deref() != Some(&id));
                        self.inbox.clear_approval_extras(&id);
                        self.data.rebuild_asks();
                        if allow {
                            self.say("Allowed.", Tone::Ok);
                        } else {
                            self.say("Denied.", Tone::Warn);
                        }
                        vec![Fx::Core(CoreFx::Refresh), Fx::Core(CoreFx::RefreshSlow)]
                    }
                    Err(err) => {
                        self.say(err, Tone::Warn);
                        vec![Fx::Core(CoreFx::Refresh)]
                    }
                }
            }
            CoreMsg::AuditChecked { ok, events, err } => {
                self.data.status.audit_ok = ok;
                self.data.status.audit_tampered = !ok;
                if ok {
                    self.say(
                        format!("Chain is intact. {events} records checked."),
                        Tone::Ok,
                    );
                } else {
                    let msg = err.unwrap_or_else(|| "Audit chain check failed.".to_owned());
                    self.say(msg, Tone::Warn);
                }
                Vec::new()
            }
        }
    }
}

use super::msg::Fx;
