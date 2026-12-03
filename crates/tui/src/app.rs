//! Application state: what the UI shows and how it reacts. Pure data plus
//! synchronous methods, so it is trivially testable; the async side effects
//! are returned as [`Effect`]s for the event loop to perform.

use std::collections::HashMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use pidoors_core::{
    AgentEvent,
    transcript::{Block, Level, Transcript},
};
use ratatui::text::Line;
use serde_json::Value;

use crate::{
    input::{Action, Editor},
    theme::Theme,
};

/// Slash commands the input accepts.
pub const COMMANDS: &[(&str, &str)] = &[
    (
        "/to",
        "/to <agent> <task>  hand a task to another agent; its reply is posted back here",
    ),
    (
        "/new",
        "/new               start a fresh session for this agent",
    ),
    (
        "/agents",
        "/agents [name]     edit or create an agent definition in $EDITOR",
    ),
    (
        "/team",
        "/team [id]         list preset teams, or load one as this project's agents; /team off",
    ),
    (
        "/newchat",
        "/newchat            start a new chat: every agent starts a fresh session",
    ),
    (
        "/chats",
        "/chats [n]          list this project's chats, or switch with /chats <n>",
    ),
    (
        "/round",
        "/round <topic>      put a question to every teammate at once (from the leader's chat)",
    ),
    ("/reload", "/reload            re-read agent files"),
    ("/help", "/help              toggle this help"),
    ("/quit", "/quit              leave pidoors"),
];

/// Things the event loop must do after the app handled input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    None,
    Prompt {
        agent: String,
        text: String,
        steer: bool,
    },
    Abort {
        agent: String,
    },
    NewSession {
        agent: String,
    },
    Reload,
    Quit,
    /// Answer an extension-UI request with "cancelled" so pi never waits on us.
    CancelUi {
        id: String,
    },
    /// `/to <agent> <task>`: hand work from the selected agent to another.
    Handoff {
        from: String,
        to: String,
        task: String,
    },
    /// `/agents [name]`: edit (or create) an agent definition in $EDITOR.
    EditAgent {
        name: Option<String>,
    },
    /// `/team`: list preset teams; `/team off`: remove the loaded one.
    ListTeams,
    /// `/team <id>`: load a preset team into this project.
    LoadTeam {
        id: String,
    },
    /// `/team off`.
    UnloadTeam,
    /// `/round <topic>`: put a question to every teammate from the selected agent.
    Round {
        topic: String,
    },
    /// `/newchat`, `/chats`, `/chats <n>`.
    NewChat,
    ListChats,
    SwitchChat {
        id: String,
    },
}

/// Scrolling state for one agent's chat.
#[derive(Debug, Default, Clone, Copy)]
pub struct Scroll {
    /// Lines from the end of the transcript (0 = follow the bottom).
    pub from_bottom: usize,
    /// Selected block index, moved with Ctrl+↑/↓; Ctrl+Enter toggles expand.
    pub selected: Option<usize>,
}

impl Scroll {
    pub fn following(&self) -> bool {
        self.from_bottom == 0
    }
}

/// Per-agent UI state.
#[derive(Debug, Default)]
pub struct AgentView {
    pub transcript: Transcript,
    pub scroll: Scroll,
    pub editor: Editor,
    /// Rendered-line cache: block index → (block, width, lines).
    cache: HashMap<usize, (Block, u16, Vec<Line<'static>>)>,
}

impl AgentView {
    /// Assemble the chat pane: all lines plus a map from block index to its
    /// first line and height, for highlighting and selection. Rendered blocks
    /// are cached per (block content, width), so streaming only re-renders the
    /// one block that changed.
    pub fn lines(
        &mut self,
        width: u16,
        theme: &Theme,
    ) -> (Vec<Line<'static>>, Vec<(usize, usize, usize)>) {
        let Self {
            transcript, cache, ..
        } = self;
        let n = transcript.blocks.len();
        cache.retain(|k, _| *k < n);
        let mut lines = Vec::new();
        let mut map = Vec::with_capacity(n);
        for (i, block) in transcript.blocks.iter().enumerate() {
            let ls = match cache.get(&i) {
                Some((b, w, l)) if *b == *block && *w == width => l.clone(),
                _ => {
                    let l = crate::render::render(block, width, theme);
                    cache.insert(i, (block.clone(), width, l.clone()));
                    l
                }
            };
            map.push((i, lines.len(), ls.len()));
            lines.extend(ls);
            lines.push(Line::default());
        }
        (lines, map)
    }

    pub fn invalidate(&mut self) {
        self.cache.clear();
    }
}

/// Row shown in the left pane.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentRow {
    pub name: String,
    pub running: bool,
    pub started: bool,
    pub unread: bool,
    pub model: Option<String>,
    pub total_tokens: Option<u64>,
    pub context_window: Option<u64>,
    pub cost_usd: Option<f64>,
    pub can_delegate: bool,
    pub avatar: Option<String>,
}

impl AgentRow {
    /// Context usage percentage, when known.
    pub fn context_pct(&self) -> Option<u64> {
        Some((self.total_tokens? * 100).div_ceil(self.context_window?.max(1)))
    }
}

pub struct App {
    pub rows: Vec<AgentRow>,
    pub views: HashMap<String, AgentView>,
    pub selected: usize,
    pub theme: Theme,
    pub help_visible: bool,
    /// First Esc press on a running agent; second within 3s aborts.
    pub abort_armed: Option<std::time::Instant>,
    pub quit: bool,
    /// Transient message shown above the input.
    pub toast: Option<(String, std::time::Instant)>,
    pub left_width: u16,
    /// Final assistant text of the last completed run per agent; used as
    /// the reply to a hand-off.
    pub last_reply: HashMap<String, String>,
    /// Title of the preset team loaded in this project, shown in the chat title.
    pub team_title: Option<String>,
    /// Set after a chat switch: parked `delegate` calls from the old chat are void.
    pub drop_parked_handoffs: bool,
}

impl App {
    pub fn new(statuses: Vec<pidoors_core::AgentStatus>, theme: Theme) -> Self {
        let rows: Vec<AgentRow> = statuses
            .into_iter()
            .filter(|s| !s.hidden)
            .map(|s| AgentRow {
                name: s.name,
                running: s.running,
                started: s.started,
                unread: false,
                model: s.model,
                total_tokens: s.total_tokens,
                context_window: s.context_window,
                cost_usd: s.cost_usd,
                can_delegate: s.can_delegate,
                avatar: s.avatar.clone(),
            })
            .collect();
        let views = rows
            .iter()
            .map(|r| (r.name.clone(), AgentView::default()))
            .collect();
        Self {
            rows,
            views,
            selected: 0,
            theme,
            help_visible: false,
            abort_armed: None,
            quit: false,
            toast: None,
            left_width: 28,
            last_reply: HashMap::new(),
            team_title: None,
            drop_parked_handoffs: false,
        }
    }

    pub fn selected_name(&self) -> &str {
        &self.rows[self.selected.min(self.rows.len() - 1)].name
    }

    pub fn selected_view(&mut self) -> &mut AgentView {
        let name = self.selected_name().to_string();
        self.views.get_mut(&name).expect("view exists")
    }

    pub fn select(&mut self, idx: usize) {
        if self.rows.is_empty() {
            return;
        }
        let idx = idx.min(self.rows.len() - 1);
        if idx != self.selected {
            self.selected = idx;
            self.abort_armed = None;
            let name = self.rows[idx].name.clone();
            self.set_unread(&name, false);
        }
    }

    /// Select an agent by name, if it exists.
    pub fn select_named(&mut self, name: &str) {
        if let Some(i) = self.rows.iter().position(|r| r.name == name) {
            self.select(i);
        }
    }

    pub fn select_next(&mut self) {
        self.select((self.selected + 1).min(self.rows.len().saturating_sub(1)));
    }

    pub fn select_prev(&mut self) {
        self.select(self.selected.saturating_sub(1));
    }

    /// Switch to the next agent with unread output (wrapping), if any.
    pub fn select_next_unread(&mut self) {
        let n = self.rows.len();
        if n == 0 {
            return;
        }
        for k in 1..=n {
            let i = (self.selected + k) % n;
            if self.rows[i].unread {
                self.select(i);
                return;
            }
        }
    }

    pub fn set_unread(&mut self, name: &str, unread: bool) {
        if let Some(r) = self.rows.iter_mut().find(|r| r.name == name) {
            r.unread = unread;
        }
    }

    pub fn toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), std::time::Instant::now()));
    }

    /// Fold one pi event into the UI.
    pub fn apply(&mut self, ev: &AgentEvent) -> Effect {
        let name = ev.agent.clone();
        let kind = ev.event.kind.as_str();
        let selected = name == self.selected_name();
        if let Some(r) = self.rows.iter_mut().find(|r| r.name == name) {
            match kind {
                "agent_start" | "turn_start" => r.running = true,
                "agent_settled" => {
                    r.running = false;
                    if !selected {
                        r.unread = true;
                    }
                }
                _ => {}
            }
        }
        if kind == "extension_ui_request" {
            let id = ev
                .event
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let title = ev
                .event
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("request");
            if let Some(v) = self.views.get_mut(&name) {
                v.transcript.notice(
                    Level::Warning,
                    format!(
                        "pi asked for input ({title}); cancelled — not supported in the TUI yet"
                    ),
                );
            }
            return Effect::CancelUi { id };
        }
        if let Some(v) = self.views.get_mut(&name) {
            v.transcript.apply(&ev.event.value);
        }
        if kind == "message_end" {
            let msg = ev.event.value.get("message");
            if msg.and_then(|m| m.get("role")).and_then(Value::as_str) == Some("assistant") {
                // Final text of this assistant message (all text blocks joined).
                let text = msg
                    .and_then(|m| m.get("content"))
                    .and_then(Value::as_array)
                    .map(|parts| {
                        parts
                            .iter()
                            .filter(|p| p.get("type").and_then(Value::as_str) == Some("text"))
                            .filter_map(|p| p.get("text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default();
                if !text.trim().is_empty() {
                    self.last_reply.insert(name.clone(), text);
                }
            }
            if msg.and_then(|m| m.get("role")).and_then(Value::as_str) == Some("assistant")
                && let Some(r) = self.rows.iter_mut().find(|r| r.name == name)
            {
                let usage = msg.and_then(|m| m.get("usage"));
                r.total_tokens = usage
                    .and_then(|u| u.get("totalTokens"))
                    .and_then(Value::as_u64);
                r.cost_usd = usage
                    .and_then(|u| u.get("cost"))
                    .and_then(|c| c.get("total"))
                    .and_then(Value::as_f64);
            }
        }
        Effect::None
    }

    /// The reply to send back for a hand-off `agent` just finished.
    pub fn take_reply(&mut self, agent: &str) -> String {
        self.last_reply.remove(agent).unwrap_or_default()
    }

    /// Show a hand-off leaving `h.from` (the user typed `/to` there).
    pub fn note_handoff_sent(&mut self, h: &pidoors_core::Handoff, queued: bool) {
        if let Some(v) = self.views.get_mut(&h.from) {
            v.transcript.notice(
                Level::Info,
                format!(
                    "→ handed to {} ({}/{}){}: {}",
                    h.to,
                    h.depth,
                    pidoors_core::config::MAX_HANDOFF_DEPTH,
                    if queued { ", queued" } else { "" },
                    h.task
                ),
            );
        }
        if let Some(v) = self.views.get_mut(&h.to) {
            v.transcript.notice(
                Level::Info,
                format!(
                    "← task from {} ({}/{}): {}",
                    h.from,
                    h.depth,
                    pidoors_core::config::MAX_HANDOFF_DEPTH,
                    h.task
                ),
            );
        }
        self.set_unread(&h.to, h.to != self.selected_name());
    }

    /// Show a reply arriving back in `h.to` (the original sender).
    pub fn note_handoff_reply(&mut self, h: &pidoors_core::Handoff) {
        if let Some(v) = self.views.get_mut(&h.to) {
            v.transcript.notice(
                Level::Info,
                format!(
                    "↩ reply from {} arrived in this chat ({}/{})",
                    h.from,
                    h.depth,
                    pidoors_core::config::MAX_HANDOFF_DEPTH
                ),
            );
        }
    }

    /// Show the preset-team catalogue in the selected agent's chat.
    /// Entries are (id, title, leader, agent count, loaded?).
    pub fn note_teams(&mut self, listing: Vec<(String, String, String, usize, bool)>) {
        let name = self.selected_name().to_string();
        if let Some(v) = self.views.get_mut(&name) {
            v.transcript.notice(
                Level::Info,
                "Preset teams — /team <id> loads one as this project's agents (replacing a loaded team):",
            );
            for (id, title, leader, count, loaded) in listing {
                v.transcript.notice(
                    if loaded { Level::Warning } else { Level::Info },
                    format!(
                        "  {}{id}  —  {title}: {count} agents led by {leader}",
                        if loaded { "● loaded  " } else { "" }
                    ),
                );
            }
        }
    }

    /// Show which agents a team load created.
    pub fn note_team_loaded(&mut self, id: &str, names: &[String]) {
        let name = self.selected_name().to_string();
        if let Some(v) = self.views.get_mut(&name) {
            v.transcript.notice(
                Level::Info,
                format!(
                    "Loaded team {id}: {}. Switch to one with ↑/↓, or /to <agent> …",
                    names.join(", ")
                ),
            );
        }
    }

    /// A round-table was convened from `leader`'s chat.
    pub fn note_round(&mut self, leader: &str, members: &[String], topic: &str) {
        for (who, msg) in std::iter::once((
            leader,
            format!("→ round-table with {}: {topic}", members.join(", ")),
        ))
        .chain(
            members
                .iter()
                .map(|m| (m.as_str(), format!("← round-table from {leader}: {topic}"))),
        ) {
            if let Some(v) = self.views.get_mut(who) {
                v.transcript.notice(Level::Info, msg);
            }
        }
        for m in members {
            self.set_unread(m, m != leader);
        }
    }

    pub fn note_error(&mut self, agent: &str, msg: String) {
        if let Some(v) = self.views.get_mut(agent) {
            v.transcript.notice(Level::Error, msg.clone());
        }
        self.toast(msg);
    }

    /// Update a row from the registry's view of the agent (after refresh_state).
    pub fn sync_status(&mut self, s: &pidoors_core::AgentStatus) {
        if let Some(r) = self.rows.iter_mut().find(|r| r.name == s.name) {
            r.running = s.running;
            r.started = s.started;
            r.model = s.model.clone().or(r.model.take());
            r.context_window = s.context_window.or(r.context_window);
            r.total_tokens = s.total_tokens.or(r.total_tokens);
            r.cost_usd = s.cost_usd.or(r.cost_usd);
        }
    }

    /// Handle a terminal key. `viewport_height` is the chat pane's row count.
    pub fn handle_key(&mut self, key: KeyEvent, viewport_height: usize) -> Effect {
        let name = self.selected_name().to_string();
        let running = self.rows[self.selected].running;
        let view = self.views.get_mut(&name).expect("view exists");

        // Ctrl+↑/↓: move selection over blocks; Ctrl+Enter: toggle expand.
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            let n = view.transcript.blocks.len();
            match key.code {
                KeyCode::Up => {
                    view.scroll.from_bottom = usize::MAX;
                    let s = view
                        .scroll
                        .selected
                        .map(|s| s.saturating_sub(1))
                        .unwrap_or(n.saturating_sub(1));
                    view.scroll.selected = Some(s);
                    self.scroll_to_selection(&name);
                    return Effect::None;
                }
                KeyCode::Down => {
                    if let Some(s) = view.scroll.selected {
                        if s + 1 < n {
                            view.scroll.selected = Some(s + 1);
                        } else {
                            view.scroll.selected = None;
                            view.scroll.from_bottom = 0;
                        }
                        self.scroll_to_selection(&name);
                    }
                    return Effect::None;
                }
                KeyCode::Enter => {
                    if let Some(s) = view.scroll.selected {
                        view.transcript.toggle_expand(s);
                        view.invalidate();
                        self.scroll_to_selection(&name);
                    }
                    return Effect::None;
                }
                KeyCode::Char('p') | KeyCode::Char('k') => {
                    self.select_prev();
                    return Effect::None;
                }
                KeyCode::Char('n') | KeyCode::Char('j') => {
                    self.select_next();
                    return Effect::None;
                }
                _ => {}
            }
        }

        match view.editor.handle(key) {
            Action::Submit { text, steer } => self.submit(text, steer),
            Action::Complete { text } => {
                let candidates = self.completions(&text);
                match candidates.as_slice() {
                    [] => {}
                    [one] => {
                        let done = one.clone();
                        self.views
                            .get_mut(&name)
                            .expect("view")
                            .editor
                            .complete(&done);
                    }
                    many => {
                        self.toast(format!("{} ", many.join("   ")));
                    }
                }
                Effect::None
            }
            Action::Nothing => Effect::None,
            Action::Pass(key) => self.handle_pass(key, &name, running, viewport_height),
        }
    }

    fn handle_pass(
        &mut self,
        key: KeyEvent,
        name: &str,
        running: bool,
        viewport_height: usize,
    ) -> Effect {
        let view = self.views.get_mut(name).expect("view exists");
        match (key.code, key.modifiers) {
            (KeyCode::Esc, _) => {
                if view.scroll.selected.is_some() {
                    view.scroll.selected = None;
                    view.scroll.from_bottom = 0;
                    return Effect::None;
                }
                if !running {
                    return Effect::None;
                }
                match self.abort_armed {
                    Some(t) if t.elapsed() < std::time::Duration::from_secs(3) => {
                        self.abort_armed = None;
                        Effect::Abort {
                            agent: name.to_string(),
                        }
                    }
                    _ => {
                        self.abort_armed = Some(std::time::Instant::now());
                        self.toast("press Esc again to abort");
                        Effect::None
                    }
                }
            }
            (KeyCode::Up, m) if m.contains(KeyModifiers::SHIFT) => {
                self.select_prev();
                Effect::None
            }
            (KeyCode::Down, m) if m.contains(KeyModifiers::SHIFT) => {
                self.select_next();
                Effect::None
            }
            (KeyCode::Up, _) => {
                self.select_prev();
                Effect::None
            }
            (KeyCode::Down, _) => {
                self.select_next();
                Effect::None
            }
            (KeyCode::BackTab, _) => {
                self.select_prev();
                Effect::None
            }
            (KeyCode::Tab, _) => {
                self.select_next_unread();
                Effect::None
            }
            (KeyCode::PageUp, _) => {
                view.scroll.selected = None;
                let step = viewport_height.saturating_sub(2).max(1);
                view.scroll.from_bottom = view
                    .scroll
                    .from_bottom
                    .saturating_add(step)
                    .min(usize::MAX / 2);
                Effect::None
            }
            (KeyCode::PageDown, _) => {
                view.scroll.selected = None;
                let step = viewport_height.saturating_sub(2).max(1);
                view.scroll.from_bottom = view.scroll.from_bottom.saturating_sub(step);
                Effect::None
            }
            (KeyCode::Home, _) => {
                view.scroll.selected = None;
                view.scroll.from_bottom = usize::MAX / 2;
                Effect::None
            }
            (KeyCode::End, _) => {
                view.scroll.selected = None;
                view.scroll.from_bottom = 0;
                Effect::None
            }
            _ => Effect::None,
        }
    }

    /// Clamp `from_bottom` to the transcript length once lines are known.
    pub fn clamp_scroll(&mut self, total_lines: usize, viewport_height: usize) {
        let name = self.selected_name().to_string();
        let Some(view) = self.views.get_mut(&name) else {
            return;
        };
        if view.scroll.selected.is_none() {
            let max = total_lines.saturating_sub(viewport_height.min(total_lines));
            if view.scroll.from_bottom > max {
                view.scroll.from_bottom = max;
            }
        }
    }

    fn scroll_to_selection(&mut self, _name: &str) {
        // Selection-driven scrolling is resolved at render time in `ui`.
        let view = self.selected_view_mut();
        if view.scroll.selected.is_some() {
            view.scroll.from_bottom = usize::MAX;
        }
    }

    fn selected_view_mut(&mut self) -> &mut AgentView {
        let name = self.selected_name().to_string();
        self.views.get_mut(&name).expect("view exists")
    }

    /// Completions for the text before the cursor: commands at line start,
    /// agent names after `/to `. Each candidate replaces the last word.
    fn completions(&self, text: &str) -> Vec<String> {
        let word = text.rsplit(' ').next().unwrap_or(text);
        if let Some(prefix) = text.strip_prefix("/to ") {
            return self
                .rows
                .iter()
                .filter(|r| r.name.starts_with(prefix))
                .map(|r| format!("/to {}", r.name))
                .collect();
        }
        if word.starts_with('/') && !word.contains(' ') {
            return COMMANDS
                .iter()
                .map(|(c, _)| *c)
                .filter(|c| c.starts_with(word))
                .map(String::from)
                .collect();
        }
        Vec::new()
    }

    /// Handle a submitted line: slash command or prompt.
    fn submit(&mut self, text: String, steer: bool) -> Effect {
        let name = self.selected_name().to_string();
        let text = text.trim().to_string();
        if let Some(v) = self.views.get_mut(&name) {
            v.editor.push_history(text.clone());
            if !text.starts_with('/') {
                v.editor.clear();
            }
        }
        if text.is_empty() {
            return Effect::None;
        }
        let mut parts = text.split_whitespace();
        match parts.next() {
            Some("/quit") | Some("/exit") => Effect::Quit,
            Some("/help") => {
                self.help_visible = !self.help_visible;
                self.views.get_mut(&name).expect("view").editor.clear();
                Effect::None
            }
            Some("/new") => {
                self.views.get_mut(&name).expect("view").editor.clear();
                if let Some(v) = self.views.get_mut(&name) {
                    v.transcript = Transcript::new();
                    v.invalidate();
                    v.scroll = Scroll::default();
                }
                Effect::NewSession { agent: name }
            }
            Some("/reload") => {
                self.views.get_mut(&name).expect("view").editor.clear();
                Effect::Reload
            }
            Some("/to") => {
                self.views.get_mut(&name).expect("view").editor.clear();
                let mut it = text.splitn(3, ' ');
                it.next();
                let (to, task) = match (it.next(), it.next()) {
                    (Some(to), Some(task)) if !task.trim().is_empty() => {
                        (to.to_string(), task.trim().to_string())
                    }
                    _ => {
                        self.toast("/to <agent> <task>");
                        return Effect::None;
                    }
                };
                if !self.rows.iter().any(|r| r.name == to) {
                    self.toast(format!("no agent named {to}"));
                    return Effect::None;
                }
                Effect::Handoff {
                    from: name,
                    to,
                    task,
                }
            }
            Some("/agents") => {
                self.views.get_mut(&name).expect("view").editor.clear();
                Effect::EditAgent {
                    name: parts.next().map(String::from),
                }
            }
            Some("/newchat") => {
                self.views.get_mut(&name).expect("view").editor.clear();
                Effect::NewChat
            }
            Some("/chats") => {
                self.views.get_mut(&name).expect("view").editor.clear();
                match parts.next() {
                    Some(n) if !n.trim().is_empty() => Effect::SwitchChat {
                        id: n.trim().to_string(),
                    },
                    _ => Effect::ListChats,
                }
            }
            Some("/round") => {
                self.views.get_mut(&name).expect("view").editor.clear();
                let topic = [parts.next(), parts.next()]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" ");
                if topic.trim().is_empty() {
                    self.toast("/round <topic>");
                    Effect::None
                } else {
                    Effect::Round {
                        topic: topic.trim().to_string(),
                    }
                }
            }
            Some("/team") => {
                self.views.get_mut(&name).expect("view").editor.clear();
                match parts.next() {
                    None => Effect::ListTeams,
                    Some(id) if id == "off" || id == "none" => Effect::UnloadTeam,
                    Some(id) => Effect::LoadTeam { id: id.to_string() },
                }
            }
            Some(c) if c.starts_with('/') => {
                self.toast(format!("unknown command {c} — /help"));
                Effect::None
            }
            _ => Effect::Prompt {
                agent: name,
                text,
                steer,
            },
        }
    }

    pub fn help_lines(&self) -> Vec<Line<'static>> {
        use ratatui::text::Span;
        let mut v: Vec<Line<'static>> = COMMANDS
            .iter()
            .map(|(c, d)| {
                let (cmd, rest) = d.split_at(c.len());
                Line::from(vec![
                    Span::styled(cmd.to_string(), self.theme.accent),
                    Span::styled(rest.to_string(), self.theme.text),
                ])
            })
            .collect();
        for k in [
            "Enter            send (queued as follow-up if the agent is busy)",
            "Alt+Enter        steer a running agent",
            "Esc              abort the running agent (press twice)",
            "↑/↓ Shift+↑/↓    previous / next agent      Tab  next agent with unread output",
            "PgUp/PgDn Home/End  scroll chat (follows the bottom unless scrolled up)",
            "Ctrl+↑/↓         select a block   Ctrl+Enter  expand/collapse its details",
            "Ctrl+Left/Right  move by word in the input",
        ] {
            v.push(Line::styled(k.to_string(), self.theme.text));
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pidoors_core::transcript::ToolStatus;
    use pidoors_core::{AgentStatus, config::Source};

    fn status(name: &str) -> AgentStatus {
        AgentStatus {
            name: name.into(),
            source: Source::Builtin,
            running: false,
            started: false,
            model: None,
            context_window: Some(200_000),
            total_tokens: Some(10_000),
            cost_usd: None,
            session_file: None,
            unread: false,
            can_delegate: false,
            hidden: false,
            avatar: None,
            avatar_image: None,
        }
    }

    fn app() -> App {
        App::new(
            vec![status("reviewer"), status("worker")],
            Theme::new(crate::theme::Mode::Dark),
        )
    }

    fn key(code: KeyCode, m: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, m)
    }

    fn type_text(app: &mut App, s: &str) {
        for c in s.chars() {
            app.handle_key(key(KeyCode::Char(c), KeyModifiers::NONE), 20);
        }
    }

    #[test]
    fn prompt_effect_and_history() {
        let mut a = app();
        assert_eq!(a.selected_name(), "reviewer");
        type_text(&mut a, "hello");
        let e = a.handle_key(key(KeyCode::Enter, KeyModifiers::NONE), 20);
        assert_eq!(
            e,
            Effect::Prompt {
                agent: "reviewer".into(),
                text: "hello".into(),
                steer: false
            }
        );
        let v = &a.views["reviewer"];
        assert!(v.editor.is_empty());
        assert_eq!(v.editor.history_len(), 1);
    }

    #[test]
    fn commands() {
        let mut a = app();
        type_text(&mut a, "/help");
        assert_eq!(
            a.handle_key(key(KeyCode::Enter, KeyModifiers::NONE), 20),
            Effect::None
        );
        assert!(a.help_visible);
        type_text(&mut a, "/new");
        assert_eq!(
            a.handle_key(key(KeyCode::Enter, KeyModifiers::NONE), 20),
            Effect::NewSession {
                agent: "reviewer".into()
            }
        );
        type_text(&mut a, "/quit");
        assert_eq!(
            a.handle_key(key(KeyCode::Enter, KeyModifiers::NONE), 20),
            Effect::Quit
        );
        let mut t = app();
        type_text(&mut t, "/to worker review the auth code");
        assert_eq!(
            t.handle_key(key(KeyCode::Enter, KeyModifiers::NONE), 20),
            Effect::Handoff {
                from: "reviewer".into(),
                to: "worker".into(),
                task: "review the auth code".into()
            }
        );
        let mut t = app();
        type_text(&mut t, "/to nobody x");
        t.handle_key(key(KeyCode::Enter, KeyModifiers::NONE), 20);
        assert!(t.toast.is_some());
        let mut t = app();
        type_text(&mut t, "/to worker review the auth code");
        assert_eq!(
            t.handle_key(key(KeyCode::Enter, KeyModifiers::NONE), 20),
            Effect::Handoff {
                from: "reviewer".into(),
                to: "worker".into(),
                task: "review the auth code".into()
            }
        );
        let mut t = app();
        type_text(&mut t, "/to nobody x");
        t.handle_key(key(KeyCode::Enter, KeyModifiers::NONE), 20);
        assert!(t.toast.is_some());
        let mut b = app();
        type_text(&mut b, "/nope");
        b.handle_key(key(KeyCode::Enter, KeyModifiers::NONE), 20);
        assert!(b.toast.is_some());
    }

    #[test]
    fn arrows_switch_agents_when_not_navigating_history() {
        let mut a = app();
        a.handle_key(key(KeyCode::Down, KeyModifiers::NONE), 20);
        assert_eq!(a.selected_name(), "worker");
        a.handle_key(key(KeyCode::Up, KeyModifiers::NONE), 20);
        assert_eq!(a.selected_name(), "reviewer");
        a.handle_key(key(KeyCode::Tab, KeyModifiers::NONE), 20);
        assert_eq!(a.selected_name(), "reviewer", "no unread → stays");
    }

    #[test]
    fn settled_agent_marked_unread_and_tab_jumps() {
        let mut a = app();
        let ev = |agent: &str, kind: &str| AgentEvent {
            agent: agent.into(),
            event: pidoors_core::rpc::RpcEvent {
                kind: kind.into(),
                value: serde_json::json!({"type": kind}),
            },
        };
        a.apply(&ev("worker", "agent_start"));
        assert!(a.rows[1].running);
        a.apply(&ev("worker", "agent_settled"));
        assert!(!a.rows[1].running);
        assert!(a.rows[1].unread);
        a.handle_key(key(KeyCode::Tab, KeyModifiers::NONE), 20);
        assert_eq!(a.selected_name(), "worker");
        assert!(!a.rows[1].unread);
    }

    #[test]
    fn esc_aborts_on_second_press() {
        let mut a = app();
        a.rows[0].running = true;
        assert_eq!(
            a.handle_key(key(KeyCode::Esc, KeyModifiers::NONE), 20),
            Effect::None
        );
        assert!(a.abort_armed.is_some());
        assert_eq!(
            a.handle_key(key(KeyCode::Esc, KeyModifiers::NONE), 20),
            Effect::Abort {
                agent: "reviewer".into()
            }
        );
    }

    #[test]
    fn completion_of_commands_and_agents() {
        let mut a = app();
        type_text(&mut a, "/ne");
        assert_eq!(a.completions("/new"), ["/new", "/newchat"]);
        assert_eq!(a.completions("/to wo"), ["/to worker"]);
        assert_eq!(a.completions("plain"), Vec::<String>::new());
        a.selected_view().editor.set("/newc");
        let e = a.handle_key(key(KeyCode::Tab, KeyModifiers::NONE), 20);
        assert_eq!(e, Effect::None);
        assert_eq!(a.views["reviewer"].editor.text(), "/newchat");
    }

    #[test]
    fn context_percent() {
        let mut r = app().rows.remove(0);
        assert_eq!(r.context_pct(), Some(5));
        r.context_window = None;
        assert_eq!(r.context_pct(), None);
    }

    #[test]
    fn tool_status_glyphs() {
        assert_eq!(ToolStatus::Running.glyph(), "⏳");
        assert_eq!(ToolStatus::Error.glyph(), "❌");
    }
}
