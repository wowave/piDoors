//! The event loop: terminal in, pi events in, agent `delegate` requests in;
//! one owner of the app state.

use std::{collections::HashMap, path::PathBuf, process::Command, time::Duration};

use anyhow::{Context, Result};
use crossterm::event::{Event, EventStream, KeyEventKind};
use futures_lite::StreamExt;
use pidoors_core::{
    AgentEvent, Registry,
    delegate_socket::{DelegateReply, Incoming},
    transcript::{Level, Transcript},
};
use tokio::sync::{broadcast, mpsc};

use crate::{
    app::{App, Effect},
    terminal::{self, Term},
    theme::Theme,
    ui,
};

/// Frame interval: how often streaming text is re-rendered (≈30 fps).
const FRAME: Duration = Duration::from_millis(33);

/// TOML template for `/agents <name>` when the file does not exist yet.
const AGENT_TEMPLATE: &str = r#"# Agent definition for pidoors. Delete this file to remove the agent.
# Paths are relative to the project root. Restart agents to apply changes.
name = "{name}"
prompt = "You are a specialist on this team. Describe what you do and how you report back."
# model = "provider/model-id"       # omit for your default model
# tools = ["read", "grep", "find", "mcp__*"]  # omit for every tool; an allowlist hides MCP tools unless it names mcp__*
# cwd = "."
# can_delegate = true               # may this agent use the `delegate` tool?
# isolated = false                  # not implemented yet
"#;

pub async fn run(cwd: PathBuf) -> Result<()> {
    // Give agents the `delegate` tool: an extension under the user's pi dir.
    let installed = pidoors_core::registry::install_delegate_extension().is_ok_and(|c| c);

    let mut reg = Registry::load(&cwd).await.context("loading agents")?;
    let mut rx = reg.events();
    let mut delegate_rx = reg.delegate_requests();
    let mut app = App::new(reg.statuses(), Theme::detect());
    app.team_title = team_title(&reg);
    if installed {
        app.toast("installed the delegate tool extension for agents that can_delegate");
    }

    // Resume yesterday's context: start every agent that has a saved session
    // for this project and show its transcript.
    let mut resumed = Vec::new();
    for name in reg.agents_with_sessions() {
        if reg.ensure_started(&name).await.is_ok()
            && let Ok(msgs) = reg.messages(&name).await
        {
            resumed.push(name.clone());
            if let Some(v) = app.views.get_mut(&name) {
                v.transcript = Transcript::from_messages(&msgs);
                v.transcript.notice(
                    Level::Info,
                    "resumed your last session in this project (/new for a fresh one)",
                );
                v.invalidate();
                v.scroll.from_bottom = 0;
            }
            if let Ok(st) = reg.refresh_state(&name).await {
                app.sync_status(&pidoors_core::AgentStatus {
                    name,
                    source: pidoors_core::config::Source::Builtin,
                    running: false,
                    started: true,
                    model: st
                        .get("model")
                        .and_then(|m| m.get("id"))
                        .and_then(serde_json::Value::as_str)
                        .map(String::from),
                    context_window: st
                        .get("model")
                        .and_then(|m| m.get("contextWindow"))
                        .and_then(serde_json::Value::as_u64),
                    total_tokens: None,
                    cost_usd: None,
                    session_file: None,
                    unread: false,
                    can_delegate: false,
                    hidden: false,
                    avatar: None,
                    avatar_image: None,
                });
            }
        }
    }
    if !resumed.is_empty() {
        app.toast(format!("resumed sessions: {}", resumed.join(", ")));
    }

    let mut term = terminal::enter()?;
    let result = match term.clear() {
        Ok(()) => drive(&mut app, &mut reg, &mut rx, &mut delegate_rx, &mut term).await,
        Err(e) => Err(e.into()),
    };
    terminal::leave(&mut term);
    reg.shutdown().await;
    result
}

async fn drive(
    app: &mut App,
    reg: &mut Registry,
    rx: &mut broadcast::Receiver<AgentEvent>,
    delegate_rx: &mut Option<mpsc::UnboundedReceiver<Incoming>>,
    term: &mut Term,
) -> Result<()> {
    let mut term_events = EventStream::new();
    let mut dirty = true;
    // `delegate` calls parked on the socket, by target agent.
    let mut waiting: HashMap<String, Vec<Incoming>> = HashMap::new();
    loop {
        if dirty {
            term.draw(|f| ui::draw(app, f))?;
            dirty = false;
        }
        tokio::select! {
            ev = term_events.next() => {
                let Some(ev) = ev else { break };
                let ev = ev?;
                match ev {
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        let h = crossterm::terminal::size().map(|(_, h)| h).unwrap_or(24).saturating_sub(4) as usize;
                        let effect = app.handle_key(key, h);
                        dirty = true;
                        if perform(effect, reg, app, term).await? {
                            break;
                        }
                        if app.drop_parked_handoffs {
                            app.drop_parked_handoffs = false;
                            waiting.clear();
                        }
                    }
                    Event::Resize(_, _) => dirty = true,
                    _ => {}
                }
            }
            ev = rx.recv() => {
                match ev {
                    Ok(ev) => {
                        let effect = app.apply(&ev);
                        dirty = true;
                        if perform(effect, reg, app, term).await? {
                            break;
                        }
                        if app.drop_parked_handoffs {
                            app.drop_parked_handoffs = false;
                            waiting.clear();
                        }
                        after_event(&ev, reg, app, &mut waiting).await;
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        // We fell behind: rebuild every started agent's transcript from pi.
                        for r in app.rows.clone() {
                            if r.started
                                && let Ok(msgs) = reg.messages(&r.name).await
                            {
                                let name = r.name.clone();
                                if let Some(v) = app.views.get_mut(&name) {
                                    v.transcript = Transcript::from_messages(&msgs);
                                    v.invalidate();
                                }
                            }
                        }
                        dirty = true;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            req = async { match delegate_rx.as_mut() { Some(r) => r.recv().await, None => std::future::pending().await } } => {
                let Some(incoming) = req else { continue };
                dirty = true;
                let is_convene = incoming.request.kind == "convene";
                let result = if is_convene {
                    reg.convene(&incoming.request.from, incoming.request.text()).await.map(|m| (m, None))
                } else {
                    reg.handoff_via_tool(&incoming.request.from, &incoming.request.to, incoming.request.text())
                        .await
                        .map(|(h, _)| (Vec::new(), Some(h)))
                };
                match result {
                    Ok((_members, Some(h))) => {
                        app.note_handoff_sent(&h, false);
                        waiting.entry(h.to.clone()).or_default().push(incoming);
                    }
                    Ok((members, None)) => {
                        let from = incoming.request.from.clone();
                        let topic = incoming.request.text().to_string().clone();
                        app.note_round(&from, &members, &topic);
                        let _ = incoming.answer.send(
                            DelegateReply::ok(format!("convened: {}", members.join(", "))).with_members(members),
                        );
                    }
                    Err(e) => {
                        app.note_error(&incoming.request.from, format!("delegate refused: {e}"));
                        let _ = incoming.answer.send(DelegateReply::err(e.to_string()));
                    }
                }
            }
            _ = tokio::time::sleep(FRAME) => {
                // Streaming cursor blink / toast expiry.
                if app.rows.iter().any(|r| r.running) || app.toast.is_some() {
                    dirty = true;
                }
            }
        }
        if app.quit {
            break;
        }
    }
    // Tell anyone still parked on the socket.
    for (_, list) in waiting {
        for incoming in list {
            let _ = incoming
                .answer
                .send(DelegateReply::err(String::from("pidoors is shutting down")));
        }
    }
    Ok(())
}

/// Event bookkeeping that needs the registry after `App::apply`: run starts
/// and settles, which drive hand-off completion.
async fn after_event(
    ev: &AgentEvent,
    reg: &mut Registry,
    app: &mut App,
    waiting: &mut HashMap<String, Vec<Incoming>>,
) {
    match ev.event.kind.as_str() {
        "agent_start" => reg.note_run_started(&ev.agent),
        "agent_settled" => {
            let reply = app.take_reply(&ev.agent);
            if let Some(leader) = reg.round_settled(&ev.agent, &reply).await {
                app.toast(format!("{leader}: round-table complete"));
                if let Some(v) = app.views.get_mut(&leader) {
                    v.transcript.notice(
                        Level::Info,
                        "↩ round-table complete — synthesising the team's takes",
                    );
                }
            }
            if let Some(outcome) = reg.settle(&ev.agent, &reply).await {
                match outcome {
                    Ok(h) if h.via_tool => {
                        let parked = waiting.get_mut(&h.to).and_then(|v| {
                            if v.is_empty() {
                                None
                            } else {
                                Some(v.remove(0))
                            }
                        });
                        match parked {
                            Some(incoming) => {
                                reg.answer_delegate(incoming, DelegateReply::ok(reply));
                                app.toast(format!("{} replied to {}", h.to, h.from));
                            }
                            None => app.note_error(
                                &h.from,
                                format!(
                                    "{} finished a hand-off but nothing was waiting for it",
                                    h.to
                                ),
                            ),
                        }
                    }
                    Ok(h) => app.note_handoff_reply(&h),
                    Err(e) => {
                        let msg = format!("{e}");
                        if let Some(incoming) = waiting.get_mut(&ev.agent).and_then(|v| {
                            if v.is_empty() {
                                None
                            } else {
                                Some(v.remove(0))
                            }
                        }) {
                            let _ = incoming.answer.send(DelegateReply::err(msg.clone()));
                        }
                        app.note_error(&ev.agent, msg);
                    }
                }
            }
        }
        _ => {}
    }
}

/// Perform an effect. Returns `true` when the loop should exit.
async fn perform(
    effect: Effect,
    reg: &mut Registry,
    app: &mut App,
    term: &mut Term,
) -> Result<bool> {
    match effect {
        Effect::None => {}
        Effect::Quit => return Ok(true),
        Effect::Prompt { agent, text, steer } => {
            let res = if steer {
                reg.steer(&agent, &text).await
            } else {
                reg.prompt(&agent, &text).await
            };
            match res {
                Ok(_) => {
                    if reg.refresh_state(&agent).await.is_ok() {
                        reg.record_chat_session(&agent, Some(&text));
                        let mut st = reg
                            .statuses()
                            .into_iter()
                            .find(|s| s.name == agent)
                            .expect("agent");
                        st.running = true;
                        st.started = true;
                        st.unread = false;
                        app.sync_status(&st);
                    }
                    // First time this agent starts with a resumed session: show the history.
                    if let Some(v) = app.views.get(&agent)
                        && v.transcript.blocks.is_empty()
                        && let Ok(msgs) = reg.messages(&agent).await
                        && !msgs.is_empty()
                        && let Some(v) = app.views.get_mut(&agent)
                    {
                        v.transcript = Transcript::from_messages(&msgs);
                        v.invalidate();
                    }
                    if let Some(r) = app.rows.iter_mut().find(|r| r.name == agent) {
                        r.running = true;
                        r.started = true;
                        r.unread = false;
                    }
                }
                Err(e) => app.note_error(&agent, format!("pi: {e}")),
            }
        }
        Effect::Abort { agent } => {
            if let Err(e) = reg.abort(&agent).await {
                app.note_error(&agent, format!("abort: {e}"));
            }
            if let Some(r) = app.rows.iter_mut().find(|r| r.name == agent) {
                r.running = false;
            }
        }
        Effect::NewSession { agent } => {
            if let Err(e) = reg.new_session(&agent).await {
                app.note_error(&agent, format!("new session: {e}"));
            } else if let Some(r) = app.rows.iter_mut().find(|r| r.name == agent) {
                r.total_tokens = None;
                r.cost_usd = None;
                r.running = false;
            }
        }
        Effect::Handoff { from, to, task } => match reg.handoff(&from, &to, &task).await {
            Ok((h, d)) => {
                app.note_handoff_sent(&h, matches!(d, pidoors_core::registry::Disposition::Queued));
                if let Some(r) = app.rows.iter_mut().find(|r| r.name == to) {
                    r.running = true;
                    r.started = true;
                }
            }
            Err(e) => app.note_error(&from, format!("/to refused: {e}")),
        },
        Effect::Reload => reload(app, reg),
        Effect::CancelUi { id } => {
            reg.broadcast_notify(
                serde_json::json!({ "type": "extension_ui_response", "id": id, "cancelled": true }),
            )
            .await;
        }
        Effect::ListTeams => match pidoors_core::TeamsFile::load_all() {
            Ok(teams) => {
                let loaded = pidoors_core::teams::loaded_team(reg.project_root());
                let listing = teams
                    .teams
                    .iter()
                    .map(|t| {
                        (
                            t.id.clone(),
                            if t.source.title.is_empty() {
                                t.id.replace('_', " ")
                            } else {
                                t.source.title.clone()
                            },
                            t.leader.name.clone(),
                            1 + t.members.len(),
                            loaded.as_deref() == Some(t.id.as_str()),
                        )
                    })
                    .collect();
                app.note_teams(listing);
            }
            Err(e) => {
                let who = app.selected_name().to_string();
                app.note_error(&who, format!("/team: {e}"));
            }
        },
        Effect::LoadTeam { id } => {
            let root = reg.project_root().to_path_buf();
            let result = pidoors_core::TeamsFile::load_all().and_then(|f| {
                let team = f.get(&id).cloned().ok_or_else(|| {
                    pidoors_core::Error::Teams(format!("no team named {id}; /team lists them"))
                })?;
                let names = pidoors_core::teams::load_team(&root, &team)?;
                Ok(names)
            });
            match result {
                Ok(names) => {
                    reload(app, reg);
                    if let Some(leader) = reg
                        .current_team()
                        .map(|t| pidoors_core::teams::Team::agent_name(&t.leader))
                    {
                        app.select_named(&leader);
                    }
                    app.note_team_loaded(&id, &names);
                }
                Err(e) => {
                    let who = app.selected_name().to_string();
                    app.note_error(&who, format!("/team: {e}"));
                }
            }
        }
        Effect::NewChat => {
            let store = match pidoors_core::chat::ChatStore::open(reg.project_root()) {
                Ok(s) => s,
                Err(e) => {
                    app.toast(format!("/newchat: {e}"));
                    return Ok(false);
                }
            };
            reg.stop_agents().await;
            app.drop_parked_handoffs = true;
            for v in app.views.values_mut() {
                v.transcript = pidoors_core::transcript::Transcript::new();
                v.invalidate();
                v.scroll = crate::app::Scroll::default();
            }
            let chat = pidoors_core::chat::Chat::new(reg.current_team().map(|t| t.id.clone()));
            let _ = store.save(&chat);
            reg.set_chat_sessions(Some(Default::default()));
            app.toast("new chat");
        }
        Effect::ListChats => {
            let Ok(store) = pidoors_core::chat::ChatStore::open(reg.project_root()) else {
                app.toast("/chats: cannot open the chat store");
                return Ok(false);
            };
            let all = store.load_all();
            let current = chat_sessions_key(reg);
            let name = app.selected_name().to_string();
            if let Some(v) = app.views.get_mut(&name) {
                v.transcript.notice(
                    Level::Info,
                    if all.is_empty() {
                        "no chats"
                    } else {
                        "chats (newest first) — /chats <n> to switch:"
                    },
                );
                for (i, c) in all.iter().enumerate() {
                    let mark = if c.sessions == current { "● " } else { "  " };
                    v.transcript.notice(
                        Level::Info,
                        format!(
                            "  {mark}{}  {}  · {}{}",
                            i + 1,
                            if c.title.trim().is_empty() {
                                "(new chat)"
                            } else {
                                c.title.trim()
                            },
                            pidoors_core::chat::fmt_date(c.created),
                            c.team
                                .as_deref()
                                .map(|t| format!(" · team {t}"))
                                .unwrap_or_default()
                        ),
                    );
                }
            }
        }
        Effect::SwitchChat { id } => {
            let store = match pidoors_core::chat::ChatStore::open(reg.project_root()) {
                Ok(s) => s,
                Err(e) => {
                    app.toast(format!("/chats: {e}"));
                    return Ok(false);
                }
            };
            let all = store.load_all();
            let chat = all
                .iter()
                .position(|c| c.id == id)
                .or_else(|| all.iter().position(|c| c.id.starts_with(&id)))
                .or_else(|| {
                    id.parse::<usize>()
                        .ok()
                        .filter(|n| *n >= 1 && *n <= all.len())
                        .map(|n| n - 1)
                })
                .map(|i| all[i].clone());
            let Some(chat) = chat else {
                app.toast(format!("no chat {id}"));
                return Ok(false);
            };
            let current_team = reg.current_team().map(|t| t.id.clone());
            if chat.team != current_team {
                if let Some(t) = &chat.team {
                    if let Ok(teams) = pidoors_core::TeamsFile::load_all()
                        && let Some(team) = teams.get(t).cloned()
                    {
                        let _ = pidoors_core::teams::load_team(reg.project_root(), &team);
                    }
                } else if let Some(t) = &current_team {
                    let _ = pidoors_core::teams::unload_team(reg.project_root(), t);
                }
                reload(app, reg);
            }
            reg.stop_agents().await;
            app.drop_parked_handoffs = true;
            for v in app.views.values_mut() {
                v.transcript = pidoors_core::transcript::Transcript::new();
                v.invalidate();
                v.scroll = crate::app::Scroll::default();
            }
            reg.set_chat_sessions(Some(chat.sessions.clone()));
            for agent in chat.sessions.keys() {
                if reg.ensure_started(agent).await.is_ok()
                    && let Ok(msgs) = reg.messages(agent).await
                    && let Some(v) = app.views.get_mut(agent)
                {
                    v.transcript = Transcript::from_messages(&msgs);
                    v.transcript.notice(
                        Level::Info,
                        format!(
                            "chat: {}{}",
                            if chat.title.trim().is_empty() {
                                "(new chat)"
                            } else {
                                chat.title.trim()
                            },
                            chat.team
                                .as_deref()
                                .map(|t| format!(" · team {t}"))
                                .unwrap_or_default()
                        ),
                    );
                    v.invalidate();
                }
            }
            app.toast(format!(
                "chat: {}",
                if chat.title.trim().is_empty() {
                    "(new chat)"
                } else {
                    chat.title.trim()
                }
            ));
        }
        Effect::Round { topic } => {
            let from = app.selected_name().to_string();
            match reg.convene(&from, &topic).await {
                Ok(members) => {
                    app.note_round(&from, &members, &topic);
                    app.toast(format!("round-table with {}", members.join(", ")));
                }
                Err(e) => app.note_error(&from, format!("/round: {e}")),
            }
        }
        Effect::UnloadTeam => {
            let root = reg.project_root().to_path_buf();
            match pidoors_core::teams::loaded_team(&root) {
                Some(id) => match pidoors_core::teams::unload_team(&root, &id) {
                    Ok(removed) => {
                        reload(app, reg);
                        app.toast(format!("removed team {id} ({})", removed.join(", ")));
                    }
                    Err(e) => app.toast(format!("/team off: {e}")),
                },
                None => app.toast("no team loaded"),
            }
        }
        Effect::EditAgent { name } => {
            // Leave the screen, run $EDITOR on the definition, come back.
            terminal::leave(term);
            let result = edit_agent(reg, name);
            *term = terminal::enter()?;
            let _ = term.clear();
            if let Err(e) = result {
                app.toast(format!("/agents: {e}"));
            }
            reload(app, reg);
        }
    }
    Ok(false)
}

/// Re-read agent definitions, keeping what each pane shows.
/// Identity of the active chat's session map (to mark it in `/chats`).
fn chat_sessions_key(reg: &Registry) -> std::collections::BTreeMap<String, std::path::PathBuf> {
    reg.chat_sessions_snapshot()
}

fn team_title(reg: &Registry) -> Option<String> {
    reg.current_team().map(|t| {
        if t.source.title.is_empty() {
            t.id.replace('_', " ")
        } else {
            t.source.title.clone()
        }
    })
}

fn reload(app: &mut App, reg: &mut Registry) {
    let removed = reg.reload();
    let theme = app.theme.clone();
    let mut fresh = App::new(reg.statuses(), theme);
    for (name, v) in app.views.drain() {
        if fresh.views.contains_key(&name) {
            fresh.views.insert(name, v);
        }
    }
    fresh.selected = 0;
    if let Some(sel) = app.rows.get(app.selected).map(|r| r.name.clone())
        && let Some(i) = fresh.rows.iter().position(|r| r.name == sel)
    {
        fresh.selected = i;
    }
    fresh.toast(if removed.is_empty() {
        "reloaded agent definitions".to_string()
    } else {
        format!("reloaded; removed {}", removed.join(", "))
    });
    fresh.team_title = team_title(reg);
    *app = fresh;
}

/// Open `$EDITOR` on the agent definition; create it from the template if new.
fn edit_agent(reg: &Registry, name: Option<String>) -> Result<String> {
    let editor = std::env::var("EDITOR")
        .or_else(|_| std::env::var("VISUAL"))
        .unwrap_or_else(|_| "vi".into());
    let dir = reg.project_root().join(".agents");
    std::fs::create_dir_all(&dir)?;
    let file_name = name.unwrap_or_else(|| "new-agent".to_string());
    let path = dir.join(format!("{file_name}.toml"));
    if !path.exists() {
        std::fs::write(&path, AGENT_TEMPLATE.replace("{name}", &file_name))?;
    }
    let status = Command::new(&editor)
        .arg(&path)
        .status()
        .with_context(|| format!("run {editor}"))?;
    if !status.success() {
        anyhow::bail!("{editor} exited with {status}");
    }
    // If the user changed `name`, rename the file to match.
    let text = std::fs::read_to_string(&path)?;
    if let Ok(def) = toml::from_str::<pidoors_core::config::AgentDef>(&text) {
        let want = dir.join(format!("{}.toml", def.name));
        if want != path {
            std::fs::rename(&path, &want)?;
        }
        return Ok(def.name);
    }
    anyhow::bail!(
        "{} is not a valid agent definition; fix it or delete the file",
        path.display()
    )
}
