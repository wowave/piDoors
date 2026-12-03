//! pidoors desktop — a native GUI (egui) with the agent list on the left and
//! the selected agent's chat on the right, over the same `pidoors_core`
//! engine as the other interfaces.
//!
//! Threads: eframe owns the main thread; a background thread runs the tokio
//! runtime that owns the [`Engine`]. Commands flow UI → engine over a tokio
//! channel, pushes flow engine → UI over a std channel followed by a
//! repaint request.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, Sender},
    },
    time::{Duration, Instant},
};

use eframe::egui;
use egui::containers::{Area, CentralPanel, Frame, Panel, Window};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use pidoors_core::{
    AgentEvent,
    command::{self, Parsed},
    engine::{Engine, Push, TeamCard},
    transcript::{Block, ToolStatus},
};
use tokio::sync::broadcast;

// --------------------------------------------------------------- messages

enum Cmd {
    Command {
        agent: String,
        text: String,
        steer: bool,
    },
    Abort(String),
    Select(String),
    NeedTranscript(String),
    Teams,
    LoadTeam(String),
    TeamOff,
    Quit,
}

enum UiMsg {
    Loaded { pi_version: String },
    Push(Push),
    Transcript(String, Vec<Block>),
    Teams(Vec<TeamCard>),
    Error(String),
    Fatal(String),
}

fn main() -> eframe::Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let (ui_tx, ui_rx) = std::sync::mpsc::channel::<UiMsg>();
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::channel::<Cmd>(64);
    let ctx_slot: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));
    {
        let ctx_slot = ctx_slot.clone();
        std::thread::Builder::new()
            .name("pidoors-engine".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                    .expect("tokio runtime");
                rt.block_on(engine_main(cwd, cmd_rx, ui_tx, ctx_slot));
            })
            .expect("spawn engine thread");
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([820.0, 520.0])
            .with_title("piDoors"),
        ..Default::default()
    };
    eframe::run_native(
        "pidoors",
        options,
        Box::new(move |cc| {
            *ctx_slot.lock().unwrap() = Some(cc.egui_ctx.clone());
            cc.egui_ctx.set_theme(egui::ThemePreference::System);
            cc.egui_ctx.all_styles_mut(|style| {
                style.spacing.item_spacing = egui::vec2(8.0, 6.0);
                style.visuals.selection.bg_fill = egui::Color32::from_rgb(40, 120, 150);
            });
            Ok(Box::new(App::new(ui_rx, cmd_tx)))
        }),
    )
}

async fn engine_main(
    cwd: PathBuf,
    mut cmd_rx: tokio::sync::mpsc::Receiver<Cmd>,
    ui_tx: Sender<UiMsg>,
    ctx_slot: Arc<Mutex<Option<egui::Context>>>,
) {
    let repaint = {
        let ctx_slot = ctx_slot.clone();
        let ui_tx = ui_tx.clone();
        move |msg: UiMsg| {
            let _ = ui_tx.send(msg);
            if let Some(ctx) = ctx_slot.lock().unwrap().as_ref() {
                ctx.request_repaint();
            }
        }
    };
    let mut engine = match Engine::load(&cwd).await {
        Ok(e) => e,
        Err(e) => {
            repaint(UiMsg::Fatal(format!("{e}")));
            return;
        }
    };
    repaint(UiMsg::Loaded {
        pi_version: engine.pi_version().to_string(),
    });
    for p in engine.drain() {
        repaint(UiMsg::Push(p));
    }
    let mut events: broadcast::Receiver<AgentEvent> = engine.reg.events();
    let mut delegate_rx = engine.reg.delegate_requests();
    let mut transcript_dirty: Vec<String> = Vec::new();

    loop {
        tokio::select! {
            ev = events.recv() => match ev {
                Ok(ev) => {
                    let agent = ev.agent.clone();
                    engine.handle_event(ev).await;
                    transcript_dirty.push(agent);
                }
                Err(broadcast::error::RecvError::Lagged(_)) => engine.resync().await,
                Err(broadcast::error::RecvError::Closed) => break,
            },
            req = async { match delegate_rx.as_mut() { Some(r) => r.recv().await, None => std::future::pending().await } } => {
                if let Some(incoming) = req {
                    let agent = incoming.request.from.clone();
                    engine.handle_delegate(incoming).await;
                    transcript_dirty.push(agent);
                }
            }
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else { break };
                match cmd {
                    Cmd::Command { agent, text, steer } => {
                        match engine.command(&agent, &text, steer).await {
                            Ok(msg) => {
                                if !msg.is_empty() { repaint(UiMsg::Push(Push::Toast { text: msg })); }
                                if command::parse(&text) == Parsed::Quit {
                                    break;
                                }
                                transcript_dirty.push(agent);
                            }
                            Err(e) => repaint(UiMsg::Error(e.to_string())),
                        }
                    }
                    Cmd::Abort(a) => {
                        if let Err(e) = engine.abort(&a).await { repaint(UiMsg::Error(e.to_string())); }
                    }
                    Cmd::Select(a) => engine.select(&a),
                    Cmd::NeedTranscript(a) => {
                        engine.ensure_transcript(&a).await;
                        repaint(UiMsg::Transcript(a.clone(), engine.transcript(&a)));
                    }
                    Cmd::Teams => match engine.teams() {
                        Ok(cards) => repaint(UiMsg::Teams(cards)),
                        Err(e) => repaint(UiMsg::Error(e.to_string())),
                    },
                    Cmd::LoadTeam(id) => match engine.command("_", &format!("/team {id}"), false).await {
                        Ok(msg) => repaint(UiMsg::Push(Push::Toast { text: msg })),
                        Err(e) => repaint(UiMsg::Error(e.to_string())),
                    },
                    Cmd::TeamOff => match engine.command("_", "/team off", false).await {
                        Ok(msg) => repaint(UiMsg::Push(Push::Toast { text: msg })),
                        Err(e) => repaint(UiMsg::Error(e.to_string())),
                    },
                    Cmd::Quit => break,
                }
            }
        }
        for p in engine.drain() {
            if let Push::Agent { agent, .. } = &p {
                transcript_dirty.push(agent.clone());
            }
            repaint(UiMsg::Push(p));
        }
        transcript_dirty.sort();
        transcript_dirty.dedup();
        for a in transcript_dirty.drain(..) {
            repaint(UiMsg::Transcript(a.clone(), engine.transcript(&a)));
        }
    }
    engine.shutdown().await;
}

// ------------------------------------------------------------------- app

struct App {
    ui_rx: Receiver<UiMsg>,
    cmd_tx: tokio::sync::mpsc::Sender<Cmd>,
    loaded: bool,
    fatal: Option<String>,
    pi_version: String,
    rows: Vec<pidoors_core::AgentStatus>,
    selected: Option<String>,
    transcripts: HashMap<String, Vec<Block>>,
    team_title: Option<String>,
    toasts: Vec<(String, Instant)>,
    input: String,
    history: HashMap<String, Vec<String>>,
    history_pos: HashMap<String, usize>,
    suggest: Option<Suggest>,
    abort_armed: Option<Instant>,
    follow: bool,
    expanded: HashSet<String>,
    teams_open: bool,
    teams: Vec<TeamCard>,
    teams_filter: String,
    help_open: bool,
    md: CommonMarkCache,
    pending_select: Option<String>,
}

#[derive(Default)]
struct Suggest {
    items: Vec<(String, String)>, // command, description
    active: usize,
}

use std::collections::HashSet;

impl App {
    fn new(ui_rx: Receiver<UiMsg>, cmd_tx: tokio::sync::mpsc::Sender<Cmd>) -> Self {
        Self {
            ui_rx,
            cmd_tx,
            loaded: false,
            fatal: None,
            pi_version: String::new(),
            rows: Vec::new(),
            selected: None,
            transcripts: HashMap::new(),
            team_title: None,
            toasts: Vec::new(),
            input: String::new(),
            history: HashMap::new(),
            history_pos: HashMap::new(),
            suggest: None,
            abort_armed: None,
            follow: true,
            expanded: HashSet::new(),
            teams_open: false,
            teams: Vec::new(),
            teams_filter: String::new(),
            help_open: false,
            md: CommonMarkCache::default(),
            pending_select: None,
        }
    }

    fn selected_row(&self) -> Option<&pidoors_core::AgentStatus> {
        self.selected
            .as_ref()
            .and_then(|s| self.rows.iter().find(|r| r.name == *s))
    }

    fn drain_messages(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.ui_rx.try_recv() {
            match msg {
                UiMsg::Loaded { pi_version } => {
                    self.pi_version = pi_version;
                    self.loaded = true;
                }
                UiMsg::Fatal(e) => self.fatal = Some(e),
                UiMsg::Error(e) => self.toast(e),
                UiMsg::Push(p) => self.apply_push(p, ctx),
                UiMsg::Transcript(a, blocks) => {
                    self.transcripts.insert(a, blocks);
                }
                UiMsg::Teams(cards) => {
                    self.teams = cards;
                    self.teams_open = true;
                }
            }
        }
        self.toasts
            .retain(|(_, t)| t.elapsed() < Duration::from_secs(4));
    }

    fn apply_push(&mut self, p: Push, ctx: &egui::Context) {
        match p {
            Push::Status { agents } => {
                self.rows = agents;
                if let Some(sel) = &self.selected
                    && !self.rows.iter().any(|r| r.name == *sel)
                {
                    self.selected = None;
                }
                if let Some(want) = self.pending_select.take()
                    && self.rows.iter().any(|r| r.name == want)
                {
                    self.select(&want, ctx);
                } else if self.selected.is_none() {
                    self.selected = self.rows.first().map(|r| r.name.clone());
                    if let Some(s) = &self.selected {
                        self.need_transcript(s);
                    }
                }
            }
            Push::Agent { agent, .. } => {
                self.need_transcript(&agent);
                if let Some(sel) = &self.selected
                    && agent == *sel
                {
                    self.follow = true;
                    ctx.request_repaint();
                }
            }
            Push::Toast { text } => self.toast(text),
            Push::Chat { .. } => {}
            Push::Wizard { .. } => {}
            Push::Avatars { .. } => {}
            Push::Reset => {
                // Keep selection if the agent still exists; a Select may follow.
                if let Some(sel) = &self.selected
                    && !self.rows.iter().any(|r| r.name == *sel)
                {
                    self.selected = None;
                }
            }
            Push::Select { agent } => {
                if self.rows.iter().any(|r| r.name == agent) {
                    self.select(&agent, ctx);
                } else {
                    self.pending_select = Some(agent);
                }
            }
        }
    }

    fn toast(&mut self, text: String) {
        self.toasts.retain(|(t, _)| t != &text);
        self.toasts.push((text, Instant::now()));
    }

    fn need_transcript(&self, agent: &str) {
        let _ = self.cmd_tx.try_send(Cmd::NeedTranscript(agent.to_string()));
    }

    fn select(&mut self, name: &str, ctx: &egui::Context) {
        self.selected = Some(name.to_string());
        self.abort_armed = None;
        self.follow = true;
        let _ = self.cmd_tx.try_send(Cmd::Select(name.to_string()));
        self.need_transcript(name);
        ctx.request_repaint();
    }

    fn submit(&mut self, text: &str, steer: bool, ctx: &egui::Context) {
        let Some(agent) = self.selected.clone() else {
            return;
        };
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        if !text.starts_with('/') {
            self.history
                .entry(agent.clone())
                .or_default()
                .push(text.clone());
            self.history_pos.insert(agent.clone(), usize::MAX);
        }
        let parsed = command::parse(&text);
        let _ = self.cmd_tx.try_send(Cmd::Command {
            agent: agent.clone(),
            text,
            steer,
        });
        if matches!(parsed, Parsed::Help) {
            self.help_open = true;
        }
        self.suggest = None;
        self.input.clear();
        self.follow = true;
        ctx.request_repaint();
    }

    // ------------------------------------------------------------ drawing

    fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.drain_messages(&ctx);
        if let Some(e) = &self.fatal {
            CentralPanel::default()
                .frame(Frame::central_panel(ui.style()))
                .show(ui, |ui| {
                    ui.add_space(40.0);
                    ui.heading("pidoors could not start");
                    ui.label(e);
                });
            return;
        }
        if !self.loaded {
            CentralPanel::default()
                .frame(Frame::central_panel(ui.style()))
                .show(ui, |ui| {
                    ui.spinner();
                    ui.label("starting…");
                });
            return;
        }
        self.draw_sidebar(ui, &ctx);
        self.draw_main(ui, &ctx);
        self.draw_toasts(&ctx);
        if self.help_open {
            self.draw_help(&ctx);
        }
        if self.teams_open {
            self.draw_teams(&ctx);
        }
    }

    fn draw_sidebar(&mut self, root: &mut egui::Ui, ctx: &egui::Context) {
        Panel::left("agents")
            .default_size(260.0)
            .size_range(200.0..=360.0)
            .resizable(true)
            .frame(
                Frame::side_top_panel(ctx.global_style().as_ref())
                    .fill(ctx.global_style().visuals.faint_bg_color),
            )
            .show(root, |ui| {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.strong("piDoors");
                    ui.label(egui::RichText::new(format!("pi {}", self.pi_version)).weak());
                });
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let rows = self.rows.clone();
                        let selected = self.selected.clone();
                        for r in &rows {
                            let is_sel = selected.as_deref() == Some(r.name.as_str());
                            let resp = Frame::default()
                                .fill(if is_sel {
                                    ctx.global_style().visuals.selection.bg_fill
                                } else {
                                    egui::Color32::TRANSPARENT
                                })
                                .corner_radius(8.0)
                                .inner_margin(egui::Margin::symmetric(10, 6))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        let accent = ctx.global_style().visuals.selection.bg_fill;
                                        let name = if r.unread {
                                            egui::RichText::new(format!("● {}", r.name))
                                                .color(accent)
                                                .strong()
                                        } else if r.running {
                                            // breathe: 100% → 103% over 2.4 s
                                            let t = ctx.input(|i| i.time);
                                            let k = 1.0
                                                + 0.03
                                                    * (0.5
                                                        + 0.5
                                                            * (t * std::f64::consts::PI / 2.4)
                                                                .sin());
                                            egui::RichText::new(format!("▸ {}", r.name))
                                                .color(accent)
                                                .strong()
                                                .size(14.0 * k as f32)
                                        } else {
                                            egui::RichText::new(&r.name).strong()
                                        };
                                        ui.add(egui::Label::new(name).truncate());
                                    });
                                    ui.horizontal(|ui| {
                                        ui.add_space(18.0);
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{}{}",
                                                short_model(r.model.as_deref()),
                                                r.total_tokens
                                                    .map(|t| format!(" ·{}", compact(t)))
                                                    .unwrap_or_default()
                                            ))
                                            .weak()
                                            .small(),
                                        );
                                    });
                                })
                                .response;
                            if resp.clicked() {
                                self.select(&r.name.clone(), ctx);
                            }
                        }
                    });
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if ui.link("teams").clicked() {
                        let _ = self.cmd_tx.try_send(Cmd::Teams);
                    }
                    if ui.link("help").clicked() {
                        self.help_open = true;
                    }
                    let running = self.rows.iter().filter(|r| r.running).count();
                    let started = self.rows.iter().filter(|r| r.started).count();
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.weak(format!(
                            "{} agents · {started} started · {running} running",
                            self.rows.len()
                        ));
                    });
                });
            });
    }

    fn draw_main(&mut self, root: &mut egui::Ui, ctx: &egui::Context) {
        let (name, running, usage, team) = {
            let Some(r) = self.selected_row() else {
                CentralPanel::default()
                    .frame(Frame::central_panel(ctx.global_style().as_ref()))
                    .show(root, |ui| ui.label("no agents"));
                return;
            };
            let usage = {
                let mut s = short_model(r.model.as_deref());
                match r.total_tokens {
                    Some(t) => {
                        s.push_str(&format!(" · {} tokens", t));
                        if let Some(w) = r.context_window.filter(|w| *w > 0) {
                            s.push_str(&format!(" · {}% ctx", (t * 100).div_ceil(w)));
                        }
                    }
                    None => s.push_str(" · fresh"),
                }
                if let Some(c) = r.cost_usd.filter(|c| *c > 0.0) {
                    s.push_str(&format!(" · ${c:.3}"));
                }
                s
            };
            (r.name.clone(), r.running, usage, self.team_title.clone())
        };
        let running_any = self.rows.iter().any(|r| r.running);
        if running_any || !self.toasts.is_empty() {
            ctx.request_repaint();
        }

        Panel::top("header").show(root, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let title = if running {
                    let t = ui.input(|i| i.time);
                    let k = 1.0 + 0.03 * (0.5 + 0.5 * (t * std::f64::consts::PI / 2.4).sin());
                    egui::RichText::new(&name)
                        .size(17.0 * k as f32)
                        .strong()
                        .color(ui.visuals().selection.bg_fill)
                } else {
                    egui::RichText::new(&name).size(17.0).strong()
                };
                ui.label(title);
                ui.label(
                    egui::RichText::new(if running { "⟳ running" } else { "idle" }).color(
                        if running {
                            ui.visuals().selection.bg_fill
                        } else {
                            ui.visuals().weak_text_color()
                        },
                    ),
                );
                if let Some(t) = &team {
                    ui.separator();
                    ui.label(egui::RichText::new(format!("team · {t}")).weak());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.monospace(usage);
                });
            });
            ui.add_space(4.0);
        });

        Panel::bottom("composer").show(root, |ui| {
            if let Some((t, _)) = self.toasts.last() {
                ui.colored_label(egui::Color32::from_rgb(220, 160, 40), t);
            }
            let (enter, shift_enter, ctrl_enter, esc, up, down, tab) = ui.input(|i| {
                (
                    i.key_pressed(egui::Key::Enter)
                        && !i.modifiers.shift
                        && !i.modifiers.ctrl
                        && !i.modifiers.alt,
                    i.key_pressed(egui::Key::Enter) && i.modifiers.shift,
                    i.key_pressed(egui::Key::Enter) && (i.modifiers.ctrl || i.modifiers.alt),
                    i.key_pressed(egui::Key::Escape),
                    i.key_pressed(egui::Key::ArrowUp),
                    i.key_pressed(egui::Key::ArrowDown),
                    i.key_pressed(egui::Key::Tab),
                )
            });
            // Autocomplete menu first: it swallows Enter/Tab/arrows while open.
            let mut swallowed = false;
            if self.suggest.is_some() {
                let s = self.suggest.as_mut().expect("checked");
                if down {
                    s.active = (s.active + 1) % s.items.len();
                    swallowed = true;
                } else if up {
                    s.active = (s.active + s.items.len() - 1) % s.items.len();
                    swallowed = true;
                } else if tab || enter {
                    let cmd = s.items[s.active].0.clone();
                    self.input = format!("{cmd} ");
                    self.suggest = None;
                    swallowed = true;
                } else if esc {
                    self.suggest = None;
                    swallowed = true;
                }
            } else if esc {
                let now = Instant::now();
                match self.abort_armed {
                    Some(t) if t.elapsed() < Duration::from_secs(3) => {
                        self.abort_armed = None;
                        if let Some(a) = &self.selected {
                            let _ = self.cmd_tx.try_send(Cmd::Abort(a.clone()));
                        }
                    }
                    _ => {
                        self.abort_armed = Some(now);
                        self.toast("press Esc again to abort".into());
                    }
                }
            }

            let resp = ui
                .horizontal(|ui| {
                    ui.add_space(6.0);
                    ui.colored_label(
                        ui.visuals().selection.bg_fill,
                        egui::RichText::new(format!("{name} ›")).strong(),
                    );
                    ui.add(
                        egui::TextEdit::multiline(&mut self.input)
                            .id(egui::Id::unique("composer"))
                            .desired_rows(3)
                            .hint_text("Message — Enter to send, Shift+Enter for a new line, /help")
                            .desired_width(ui.available_width() - 8.0),
                    )
                })
                .inner;
            if !swallowed && enter && resp.has_focus() && !self.input.trim().is_empty() {
                // Enter inside the field: send (the field added a newline; drop it).
                let text = self.input.trim_end_matches('\n').to_string();
                resp.request_focus();
                self.submit(&text, false, ctx);
            }
            if ctrl_enter && !self.input.trim().is_empty() {
                let text = self.input.trim_end_matches('\n').to_string();
                resp.request_focus();
                self.submit(&text, true, ctx);
            }
            let _ = shift_enter;
            if resp.has_focus()
                && up
                && !self.input.contains('\n')
                && self.suggest.is_none()
                && let Some(a) = self.selected.clone()
            {
                let h = self.history.get(&a).cloned().unwrap_or_default();
                if !h.is_empty() {
                    let pos = self.history_pos.entry(a.clone()).or_insert(h.len());
                    *pos = pos.saturating_sub(1).min(h.len().saturating_sub(1));
                    self.input = h[*pos].clone();
                }
            }
            // Autocomplete while typing a "/" word.
            if resp.has_focus() {
                self.update_suggest();
            }
            ui.add_space(2.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.weak("Enter send · Ctrl+Enter steer · Esc Esc abort · Alt+↑/↓ agents · /help");
            });
        });

        // The autocomplete menu floats above the composer.
        if let Some(sg) = &self.suggest {
            let items = sg.items.clone();
            let active = sg.active;
            Area::new(egui::Id::unique("suggest"))
                .order(egui::Order::Foreground)
                .anchor(egui::Align2::LEFT_BOTTOM, egui::vec2(290.0, -96.0))
                .show(ctx, |ui| {
                    Frame::popup(ui.style())
                        .corner_radius(10.0)
                        .inner_margin(egui::Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            ui.set_min_width(460.0);
                            ui.set_max_width(760.0);
                            for (i, (cmd, desc)) in items.iter().enumerate() {
                                let bg = if i == active {
                                    ui.visuals().selection.bg_fill
                                } else {
                                    egui::Color32::TRANSPARENT
                                };
                                Frame::default()
                                    .fill(bg)
                                    .corner_radius(6.0)
                                    .inner_margin(egui::Margin::symmetric(6, 3))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.add(egui::Label::new(
                                                egui::RichText::new(cmd)
                                                    .monospace()
                                                    .color(ui.visuals().selection.bg_fill),
                                            ));
                                            ui.add(
                                                egui::Label::new(egui::RichText::new(desc).weak())
                                                    .truncate(),
                                            );
                                        });
                                    });
                            }
                            ui.add_space(2.0);
                            ui.weak("↑/↓ choose · Tab or Enter accept · Esc close");
                        });
                });
            ctx.request_repaint();
        }

        // Alt+↑/↓ switch agents.
        let (alt_up, alt_down) = ui_input_alt_arrows(ctx);
        if alt_up || alt_down {
            self.switch_agent(if alt_up { -1 } else { 1 }, ctx);
        }

        CentralPanel::default()
            .frame(
                Frame::central_panel(ctx.global_style().as_ref())
                    .inner_margin(egui::Margin::symmetric(16, 8)),
            )
            .show(root, |ui| {
                let blocks = self
                    .selected
                    .as_ref()
                    .and_then(|s| self.transcripts.get(s))
                    .cloned()
                    .unwrap_or_default();
                let scroll = egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(self.follow);
                scroll.show(ui, |ui| {
                    ui.add_space(4.0);
                    for (i, b) in blocks.iter().enumerate() {
                        self.draw_block(ui, i, b, ctx);
                        ui.add_space(6.0);
                    }
                    if blocks.is_empty() {
                        ui.label(egui::RichText::new(format!("Say hello to {name}.")).weak());
                    }
                });
            });
        if self.suggest.is_some() {
            ctx.request_repaint();
        }
    }

    fn update_suggest(&mut self) {
        let text = self.input.clone();
        self.suggest = None;
        if !text.starts_with('/') {
            return;
        }
        let items: Vec<(String, String)> = if let Some(prefix) = text.strip_prefix("/to ") {
            self.rows
                .iter()
                .filter(|r| r.name.starts_with(prefix))
                .map(|r| {
                    (
                        format!("/to {}", r.name),
                        format!(
                            "hand a task to {}{}",
                            r.name,
                            if r.running { " (busy: queued)" } else { "" }
                        ),
                    )
                })
                .collect()
        } else if text.contains(' ') {
            return;
        } else {
            command::COMMANDS
                .iter()
                .filter(|(c, _)| c.starts_with(&text))
                .map(|(c, d)| (c.to_string(), d.to_string()))
                .collect()
        };
        if !items.is_empty() {
            self.suggest = Some(Suggest { items, active: 0 });
        }
    }

    fn switch_agent(&mut self, dir: i32, ctx: &egui::Context) {
        let n = self.rows.len();
        if n == 0 {
            return;
        }
        let i = self
            .rows
            .iter()
            .position(|r| Some(&r.name) == self.selected.as_ref())
            .unwrap_or(0);
        let j = ((i as i32 + dir).rem_euclid(n as i32)) as usize;
        self.select(&self.rows[j].name.clone(), ctx);
    }

    fn draw_block(&mut self, ui: &mut egui::Ui, i: usize, b: &Block, ctx: &egui::Context) {
        match b {
            Block::User { text } => {
                ui.horizontal(|ui| {
                    ui.colored_label(ui.visuals().selection.bg_fill, "▸");
                    ui.label(egui::RichText::new(text).color(ui.visuals().selection.bg_fill));
                });
            }
            Block::Assistant { text, streaming } => {
                let frame = Frame::default()
                    .inner_margin(egui::Margin::symmetric(14, 0))
                    .show(ui, |ui| {
                        CommonMarkViewer::new().show(ui, &mut self.md, text);
                    });
                if *streaming {
                    frame.response.on_hover_text("streaming…");
                }
            }
            Block::Thinking { text } => {
                let key = format!("thinking:{i}");
                let open = self.expanded.contains(&key);
                let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
                let n = text.lines().filter(|l| !l.trim().is_empty()).count();
                let head = if open { "▾" } else { "∙" };
                let resp = ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!(
                            "{head} thinking: {first}{}",
                            if n > 1 {
                                format!("  · {n} thoughts")
                            } else {
                                String::new()
                            }
                        ))
                        .weak()
                        .italics(),
                    )
                    .sense(egui::Sense::click()),
                );
                if resp.clicked() {
                    if open {
                        self.expanded.remove(&key);
                    } else {
                        self.expanded.insert(key);
                    }
                }
                if open {
                    Frame::default()
                        .inner_margin(egui::Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.add(egui::Label::new(egui::RichText::new(text).weak()).wrap());
                        });
                }
            }
            Block::Tool {
                id,
                name,
                args,
                status,
                duration_ms,
                result,
                ..
            } => {
                let key = format!("tool:{i}:{id}");
                let open = self.expanded.contains(&key);
                let (glyph, color) = match status {
                    ToolStatus::Running => ("⏳", ui.visuals().selection.bg_fill),
                    ToolStatus::Ok => ("✅", ui.visuals().weak_text_color()),
                    ToolStatus::Error => ("❌", egui::Color32::from_rgb(230, 90, 90)),
                    ToolStatus::Skipped => ("⏭️", ui.visuals().weak_text_color()),
                };
                let dur = duration_ms
                    .map(|ms| format!(" — {}", fmt_duration(ms)))
                    .unwrap_or_default();
                let head = format!("  {glyph} {name} {}{dur}", args_summary(args));
                let resp = ui.add(
                    egui::Label::new(egui::RichText::new(head).monospace().color(color))
                        .sense(egui::Sense::click()),
                );
                if resp.clicked() {
                    if open {
                        self.expanded.remove(&key);
                    } else {
                        self.expanded.insert(key);
                    }
                }
                if open {
                    Frame::default()
                        .inner_margin(egui::Margin::symmetric(12, 6))
                        .fill(ui.visuals().extreme_bg_color)
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(if result.is_empty() {
                                        "(no output)"
                                    } else {
                                        result
                                    })
                                    .monospace()
                                    .weak(),
                                )
                                .wrap(),
                            );
                        });
                }
            }
            Block::Notice { level, text } => {
                let color = match level {
                    pidoors_core::transcript::Level::Info => ui.visuals().selection.bg_fill,
                    pidoors_core::transcript::Level::Warning => {
                        egui::Color32::from_rgb(220, 160, 40)
                    }
                    pidoors_core::transcript::Level::Error => egui::Color32::from_rgb(230, 90, 90),
                };
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("┆").color(color));
                    ui.add(egui::Label::new(egui::RichText::new(text).color(color)).wrap());
                });
            }
        }
        let _ = ctx;
    }

    fn draw_toasts(&mut self, ctx: &egui::Context) {
        if let Some((t, _)) = self.toasts.last() {
            Area::new(egui::Id::unique("toast"))
                .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -120.0))
                .interactable(false)
                .show(ctx, |ui| {
                    Frame::popup(ui.style()).show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(t).color(egui::Color32::from_rgb(220, 160, 40)),
                        );
                    });
                });
        }
    }

    fn draw_help(&mut self, ctx: &egui::Context) {
        Window::new("pidoors — help")
            .open(&mut self.help_open)
            .resizable(false)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(520.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(egui::RichText::new(command::help_text()).monospace())
                                .wrap(),
                        );
                    });
            });
    }

    fn draw_teams(&mut self, ctx: &egui::Context) {
        let mut pick: Option<String> = None;
        let mut open = self.teams_open;
        Window::new("Preset teams")
            .open(&mut open)
            .default_size([1040.0, 640.0])
            .show(ctx, |ui| {
                ui.label(egui::RichText::new("Pick a crew. Loading writes one agent per character into .agents/ in this project and replaces the team currently loaded. The dialogue opens on the team's leader.").weak());
                ui.add(egui::TextEdit::singleline(&mut self.teams_filter).desired_width(520.0).hint_text("Filter by title, character, role or source…"));
                let f = self.teams_filter.trim().to_lowercase();
                let filter = |c: &TeamCard| {
                    if f.is_empty() {
                        return true;
                    }
                    let mut hay: Vec<String> = vec![c.id.clone(), c.title.clone(), c.kind.clone(), c.years.clone(), c.creators.clone(), c.leader.clone(), c.leader_alias.clone()];
                    for m in &c.members {
                        hay.extend([m.name.clone(), m.alias.clone(), m.role.clone()]);
                    }
                    hay.iter().any(|s| s.to_lowercase().contains(&f))
                };
                let cards: Vec<TeamCard> = self.teams.iter().filter(|c| filter(c)).cloned().collect();
                let cell = std::cell::RefCell::new(None::<String>);
                let cols = 2;
                egui::Grid::new("teams").spacing([14.0, 14.0]).show(ui, |ui| {
                    for row in cards.chunks(cols) {
                        for c in row {
                            ui.add(TeamCardWidget { card: c, pick: &cell });
                        }
                        for _ in row.len()..cols {
                            ui.label("");
                        }
                        ui.end_row();
                    }
                });
                pick = cell.borrow_mut().take();
                ui.horizontal(|ui| {
                    if ui.button("remove the loaded team (/team off)").clicked() {
                        self.teams_open = false;
                        let _ = self.cmd_tx.try_send(Cmd::TeamOff);
                    }
                });
            });
        self.teams_open = open;
        if let Some(id) = pick {
            self.teams_open = false;
            let _ = self.cmd_tx.try_send(Cmd::LoadTeam(id));
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Runs even when the window is hidden: keep draining engine pushes.
        self.drain_messages(ctx);
    }

    fn on_exit(&mut self) {
        let _ = self.cmd_tx.try_send(Cmd::Quit);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }
}

struct TeamCardWidget<'a> {
    card: &'a TeamCard,
    /// Set to the team id when the load button is clicked.
    pick: &'a std::cell::RefCell<Option<String>>,
}

impl egui::Widget for TeamCardWidget<'_> {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let c = self.card;
        let accent = ui.visuals().selection.bg_fill;
        Frame::default()
            .stroke(egui::Stroke::new(
                1.0,
                if c.loaded {
                    egui::Color32::from_rgb(220, 160, 40)
                } else {
                    ui.visuals().widgets.noninteractive.bg_stroke.color
                },
            ))
            .fill(ui.visuals().faint_bg_color)
            .corner_radius(10.0)
            .inner_margin(egui::Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_width(470.0);
                ui.horizontal(|ui| {
                    ui.strong(&c.title);
                    ui.label(
                        egui::RichText::new(format!("{} agents", c.count))
                            .weak()
                            .small(),
                    );
                    if c.loaded {
                        ui.colored_label(
                            egui::Color32::from_rgb(220, 160, 40),
                            egui::RichText::new("● loaded").small(),
                        );
                    }
                });
                ui.label(
                    egui::RichText::new(
                        [c.kind.as_str(), c.years.as_str()]
                            .iter()
                            .filter(|s| !s.is_empty())
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(" · "),
                    )
                    .weak()
                    .small(),
                );
                ui.add(egui::Label::new(&c.mission).wrap());
                ui.horizontal_wrapped(|ui| {
                    let chip = |ui: &mut egui::Ui, name: &str, role: &str, leader: bool| {
                        let text = if leader {
                            egui::RichText::new(name).color(accent).strong()
                        } else {
                            egui::RichText::new(name).strong()
                        };
                        Frame::default()
                            .stroke(egui::Stroke::new(
                                1.0,
                                if leader {
                                    accent
                                } else {
                                    ui.visuals().widgets.noninteractive.bg_stroke.color
                                },
                            ))
                            .corner_radius(6.0)
                            .inner_margin(egui::Margin::symmetric(6, 3))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.add(egui::Label::new(text));
                                    ui.label(egui::RichText::new(role).weak().small());
                                });
                            });
                    };
                    chip(
                        ui,
                        if c.leader_alias.is_empty() {
                            &c.leader
                        } else {
                            &c.leader_alias
                        },
                        "leader",
                        true,
                    );
                    for m in &c.members {
                        chip(
                            ui,
                            if m.alias.is_empty() {
                                &m.name
                            } else {
                                &m.alias
                            },
                            &m.role,
                            false,
                        );
                    }
                });
                ui.horizontal(|ui| {
                    if ui
                        .add(egui::Button::new(if c.loaded {
                            "restart this team".to_string()
                        } else {
                            format!("load {}", c.id)
                        }))
                        .clicked()
                    {
                        *self.pick.borrow_mut() = Some(c.id.clone());
                    }
                });
            })
            .response
    }
}

fn ui_input_alt_arrows(ctx: &egui::Context) -> (bool, bool) {
    ctx.input(|i| {
        (
            i.key_pressed(egui::Key::ArrowUp)
                && (i.modifiers.alt || (i.modifiers.ctrl && i.modifiers.shift)),
            i.key_pressed(egui::Key::ArrowDown)
                && (i.modifiers.alt || (i.modifiers.ctrl && i.modifiers.shift)),
        )
    })
}

fn short_model(m: Option<&str>) -> String {
    let m = m.unwrap_or("default");
    let n = m.rsplit('/').next().unwrap_or(m);
    if n.chars().count() > 22 {
        format!("{}…", n.chars().take(21).collect::<String>())
    } else {
        n.to_string()
    }
}

fn compact(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 10_000 {
        format!("{}k", n / 1000)
    } else if n >= 1000 {
        format!("{:.1}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

fn fmt_duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{:.1} s", ms as f64 / 1000.0)
    } else {
        format!("{}m {:02}s", ms / 60_000, (ms % 60_000) / 1000)
    }
}

fn args_summary(args: &str) -> String {
    if args.is_empty() {
        String::new()
    } else {
        args.to_string()
    }
}
