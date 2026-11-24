//! The web GUI: a thin shell over `pidors_core` served from `127.0.0.1`.
//!
//! - one static page (`assets/`) with the agent list on the left and the
//!   selected agent's chat on the right;
//! - a JSON API for commands (`/api/command` takes a line from the input box);
//! - one server-sent-events stream for status changes, new output and toasts.
//!
//! The same page is what a native webview (the planned mac app) loads.

use std::{
    collections::HashMap,
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::HeaderValue,
    response::{
        IntoResponse, Response,
        sse::{Event as SseEvent, KeepAlive, Sse},
    },
    routing::{get, post},
};
use futures_lite::{Stream, StreamExt};
use pidors_core::{
    AgentEvent, AgentStatus, Registry, TeamsFile,
    command::{self, Parsed},
    config::MAX_HANDOFF_DEPTH,
    delegate_socket::{DelegateReply, Incoming},
    registry::Disposition,
    transcript::{Block, Level, Transcript},
};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};

pub struct Options {
    pub port: u16,
    pub open: bool,
}

/// What the page is told over SSE.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Push {
    Status { agents: Vec<AgentStatus> },
    Agent { agent: String, event: String },
    Toast { text: String },
    Reset,
}

struct Shared {
    reg: Arc<tokio::sync::Mutex<Registry>>,
    transcripts: Arc<Mutex<HashMap<String, Transcript>>>,
    rows: Arc<Mutex<Vec<AgentStatus>>>,
    tx: broadcast::Sender<Push>,
}

struct ApiError(String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            axum::http::StatusCode::BAD_REQUEST,
            Json(json!({ "error": self.0 })),
        )
            .into_response()
    }
}

impl<E: std::fmt::Display> From<E> for ApiError {
    fn from(e: E) -> Self {
        ApiError(e.to_string())
    }
}

type ApiResult = Result<Json<Value>, ApiError>;

/// Serve until the process is stopped.
pub async fn run(cwd: PathBuf, opts: Options) -> anyhow::Result<()> {
    pidors_core::registry::install_delegate_extension()?;
    let mut reg = Registry::load(&cwd).await?;
    let rx = reg.events();
    let delegate_rx = reg.delegate_requests();
    let mut transcripts: HashMap<String, Transcript> = HashMap::new();

    // Resume yesterday's context, like the TUI.
    for name in reg.agents_with_sessions() {
        if reg.ensure_started(&name).await.is_ok()
            && let Ok(msgs) = reg.messages(&name).await
        {
            let mut t = Transcript::from_messages(&msgs);
            t.notice(
                Level::Info,
                "resumed your last session in this project (/new for a fresh one)",
            );
            transcripts.insert(name.clone(), t);
        }
        let _ = reg.refresh_state(&name).await;
    }
    let rows = reg.statuses();

    let (tx, _) = broadcast::channel::<Push>(4096);
    let state = Arc::new(Shared {
        reg: Arc::new(tokio::sync::Mutex::new(reg)),
        transcripts: Arc::new(Mutex::new(transcripts)),
        rows: Arc::new(Mutex::new(rows)),
        tx: tx.clone(),
    });

    tokio::spawn(event_loop(state.clone(), rx, delegate_rx));

    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, opts.port));
    let url = format!("http://{addr}");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    eprintln!("pidors web GUI at {url}   (Ctrl+C to stop)");
    if opts.open {
        let _ = open::that_detached(&url);
    }
    let app = router(state.clone());
    let serve = axum::serve(listener, app);
    tokio::spawn(async move {
        let _ = serve.await;
    });
    // Exit when `/quit` shuts the registry down, or on Ctrl+C.
    tokio::signal::ctrl_c().await?;
    state.reg.lock().await.shutdown().await;
    Ok(())
}

async fn event_loop(
    st: Arc<Shared>,
    mut rx: broadcast::Receiver<AgentEvent>,
    mut delegate_rx: Option<mpsc::UnboundedReceiver<Incoming>>,
) {
    let mut waiting: HashMap<String, Vec<Incoming>> = HashMap::new();
    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Ok(ev) => handle_event(&st, ev, &mut waiting).await,
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let started: Vec<String> = st.rows.lock().unwrap().iter().filter(|r| r.started).map(|r| r.name.clone()).collect();
                    for name in started {
                        if let Ok(m) = st.reg.lock().await.messages(&name).await {
                            st.transcripts.lock().unwrap().insert(name, Transcript::from_messages(&m));
                        }
                    }
                    let _ = st.tx.send(Push::Reset);
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            req = async { match delegate_rx.as_mut() { Some(r) => r.recv().await, None => std::future::pending().await } } => {
                let Some(incoming) = req else { continue };
                let mut reg = st.reg.lock().await;
                let is_convene = incoming.request.kind == "convene";
                let result = if is_convene {
                    // Answered at once: the members' takes arrive in the leader's chat later.
                    reg.convene(&incoming.request.from, &incoming.request.task).await.map(|m| (m, None))
                } else {
                    reg.handoff_via_tool(&incoming.request.from, &incoming.request.to, &incoming.request.task)
                        .await
                        .map(|(h, _)| (vec![], Some(h)))
                };
                match result {
                    Ok((_members, Some(h))) => waiting.entry(h.to.clone()).or_default().push(incoming),
                    Ok((members, None)) => {
                        let _ = incoming.answer.send(
                            DelegateReply::ok(format!("convened: {}", members.join(", "))).with_members(members),
                        );
                    }
                    Err(e) => {
                        let _ = incoming.answer.send(DelegateReply::err(e.to_string()));
                    }
                }
                drop(reg);
                publish(&st).await;
            },
        }
    }
}

async fn handle_event(st: &Shared, ev: AgentEvent, waiting: &mut HashMap<String, Vec<Incoming>>) {
    let kind = ev.event.kind.clone();
    let agent = ev.agent.clone();
    st.reg.lock().await.observe(&ev);

    if kind == "extension_ui_request" {
        let id = ev
            .event
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        notice(
            st,
            &agent,
            Level::Warning,
            "pi asked for input; cancelled (not supported in the web GUI)",
        );
        st.reg
            .lock()
            .await
            .broadcast_notify(
                json!({ "type": "extension_ui_response", "id": id, "cancelled": true }),
            )
            .await;
    } else {
        st.transcripts
            .lock()
            .unwrap()
            .entry(agent.clone())
            .or_default()
            .apply(&ev.event.value);
    }
    let reply = st
        .transcripts
        .lock()
        .unwrap()
        .get(&agent)
        .and_then(|t| t.last_reply.clone())
        .unwrap_or_default();

    match kind.as_str() {
        "agent_start" => st.reg.lock().await.note_run_started(&agent),
        "agent_settled" => {
            let mut reg = st.reg.lock().await;
            let outcome = reg.settle(&agent, &reply).await;
            let mut parked_toast = None;
            if let Some(outcome) = outcome {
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
                                reg.answer_delegate(incoming, DelegateReply::ok(reply.clone()));
                                parked_toast = Some(format!("{} replied to {}", h.to, h.from));
                            }
                            None => notice(
                                st,
                                &h.from,
                                Level::Error,
                                format!(
                                    "{} finished a hand-off but nothing was waiting for it",
                                    h.to
                                ),
                            ),
                        }
                    }
                    Ok(h) => notice(
                        st,
                        &h.to,
                        Level::Info,
                        format!(
                            "↩ reply from {} arrived in this chat ({h0}/{MAX_HANDOFF_DEPTH})",
                            h.from,
                            h0 = h.depth
                        ),
                    ),
                    Err(e) => {
                        if let Some(incoming) = waiting.get_mut(&agent).and_then(|v| {
                            if v.is_empty() {
                                None
                            } else {
                                Some(v.remove(0))
                            }
                        }) {
                            let _ = incoming.answer.send(DelegateReply::err(e.to_string()));
                        }
                        notice(st, &agent, Level::Error, e.to_string());
                    }
                }
            }
            let round = reg.round_settled(&agent, &reply).await;
            drop(reg);
            if let Some(leader) = round {
                notice(
                    st,
                    &leader,
                    Level::Info,
                    "↩ round-table complete — synthesising the team's takes",
                );
            }
            if let Some(t) = parked_toast {
                let _ = st.tx.send(Push::Toast { text: t });
            }
        }
        _ => {}
    }
    publish(st).await;
    let _ = st.tx.send(Push::Agent { agent, event: kind });
}

fn notice(st: &Shared, agent: &str, level: Level, text: impl Into<String>) {
    st.transcripts
        .lock()
        .unwrap()
        .entry(agent.to_string())
        .or_default()
        .notice(level, text);
    let _ = st.tx.send(Push::Agent {
        agent: agent.to_string(),
        event: "notice".into(),
    });
}

/// Refresh the rows from the registry (keeping unread flags) and push them.
async fn publish(st: &Shared) {
    let reg = st.reg.lock().await;
    let statuses = reg.statuses();
    let live: Vec<String> = statuses.iter().map(|s| s.name.clone()).collect();
    drop(reg);
    let snapshot = {
        let mut rows = st.rows.lock().unwrap();
        for r in &statuses {
            match rows.iter_mut().find(|o| o.name == r.name) {
                Some(old) => {
                    old.running = r.running;
                    old.started = r.started;
                    old.model = r.model.clone().or(old.model.take());
                    old.context_window = r.context_window.or(old.context_window);
                    old.total_tokens = r.total_tokens.or(old.total_tokens);
                    old.cost_usd = r.cost_usd.or(old.cost_usd);
                    old.can_delegate = r.can_delegate;
                }
                None => rows.push(r.clone()),
            }
        }
        rows.retain(|o| live.contains(&o.name));
        rows.clone()
    };
    let _ = st.tx.send(Push::Status { agents: snapshot });
}

// ------------------------------------------------------------------ routing

fn router(state: Arc<Shared>) -> Router {
    Router::new()
        .route(
            "/",
            get(|| async { static_file("index.html", "text/html; charset=utf-8") }),
        )
        .route(
            "/app.js",
            get(|| async { static_file("app.js", "application/javascript") }),
        )
        .route(
            "/app.css",
            get(|| async { static_file("app.css", "text/css") }),
        )
        .route(
            "/marked.min.js",
            get(|| async { static_file("marked.min.js", "application/javascript") }),
        )
        .route("/api/state", get(api_state))
        .route("/api/transcript/{agent}", get(api_transcript))
        .route("/api/teams", get(api_teams))
        .route("/api/command", post(api_command))
        .route("/api/abort/{agent}", post(api_abort))
        .route("/api/select/{agent}", post(api_select))
        .route("/api/events", get(api_events))
        .with_state(state)
}

fn static_file(name: &'static str, ctype: &'static str) -> Response {
    let body = match name {
        "index.html" => include_str!("../assets/index.html"),
        "app.js" => include_str!("../assets/app.js"),
        "app.css" => include_str!("../assets/app.css"),
        "marked.min.js" => include_str!("../assets/marked.min.js"),
        _ => unreachable!(),
    };
    (
        [(
            axum::http::header::CONTENT_TYPE,
            HeaderValue::from_static(ctype),
        )],
        body,
    )
        .into_response()
}

// ---------------------------------------------------------------------- API

async fn api_state(State(st): State<Arc<Shared>>) -> Json<Value> {
    let reg = st.reg.lock().await;
    let pi_version = reg.pi_version().to_string();
    let team = reg.current_team().map(|t| json!({
        "id": t.id, "title": if t.source.title.is_empty() { t.id.replace('_', " ") } else { t.source.title.clone() },
        "kind": t.source.kind, "years": t.source.years, "creators": t.source.creators,
        "setting": t.setting, "mission": t.mission, "dynamics": t.team_dynamics,
        "leader": t.leader.name, "leader_alias": t.leader.alias,
        "leader_agent": pidors_core::teams::Team::agent_name(&t.leader),
        "members": t.members.len() + 1,
    }));
    drop(reg);
    Json(json!({
        "team": team,
        "agents": *st.rows.lock().unwrap(),
        "commands": command::COMMANDS.iter().map(|(c, d)| json!({"command": c, "help": d})).collect::<Vec<_>>(),
        "keys": command::KEYS,
        "help": command::help_text(),
        "pi_version": pi_version,
        "max_handoff_depth": MAX_HANDOFF_DEPTH,
    }))
}

async fn api_transcript(State(st): State<Arc<Shared>>, Path(agent): Path<String>) -> ApiResult {
    // First view of a resumed agent: load its history.
    let empty = st
        .transcripts
        .lock()
        .unwrap()
        .get(&agent)
        .is_none_or(|t| t.blocks.is_empty());
    if empty {
        let started = st
            .rows
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.name == agent && r.started);
        if started
            && let Ok(msgs) = st.reg.lock().await.messages(&agent).await
            && !msgs.is_empty()
        {
            st.transcripts
                .lock()
                .unwrap()
                .insert(agent.clone(), Transcript::from_messages(&msgs));
        }
    }
    let blocks = st
        .transcripts
        .lock()
        .unwrap()
        .get(&agent)
        .map(|t| t.blocks.clone())
        .unwrap_or_default();
    Ok(Json(json!({ "blocks": blocks })))
}

async fn api_teams(State(st): State<Arc<Shared>>) -> ApiResult {
    let teams = TeamsFile::load_all()?;
    let root = st.reg.lock().await.project_root().to_path_buf();
    let loaded = pidors_core::teams::loaded_team(&root);
    let person = |p: &pidors_core::teams::Person| {
        json!({
            "name": p.name, "alias": p.alias, "role": p.role, "archetype": p.archetype,
            "agent": pidors_core::teams::Team::agent_name(p),
        })
    };
    let cards: Vec<Value> = teams
        .teams
        .iter()
        .map(|t| {
            json!({
                "id": t.id,
                "title": if t.source.title.is_empty() { t.id.replace('_', " ") } else { t.source.title.clone() },
                "kind": t.source.kind, "years": t.source.years, "creators": t.source.creators,
                "setting": t.setting, "mission": t.mission, "dynamics": t.team_dynamics, "notes": t.agent_notes,
                "leader": person(&t.leader),
                "leader_style": t.leader.leadership_style,
                "members": t.members.iter().map(person).collect::<Vec<_>>(),
                "allies": t.extended_network.iter().map(|a| json!({"name": a.name, "role": a.role})).collect::<Vec<_>>(),
                "count": 1 + t.members.len(),
                "loaded": loaded.as_deref() == Some(t.id.as_str()),
            })
        })
        .collect();
    Ok(Json(json!({ "teams": cards, "loaded": loaded })))
}

/// A line from the input box.
async fn api_command(State(st): State<Arc<Shared>>, Json(body): Json<Value>) -> ApiResult {
    let agent = body
        .get("agent")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let text = body
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let steer = body.get("steer").and_then(Value::as_bool).unwrap_or(false);
    if text.is_empty() {
        return Err(ApiError("empty message".into()));
    }
    let parsed = command::parse(&text);
    let mut reg = st.reg.lock().await;
    // Sent only after `publish` rebuilt the rows, so a page that re-fetches
    // its state on reset never sees the previous team.
    let mut reset_needed = false;
    let reply: String = match parsed {
        Parsed::Help => command::help_text(),
        Parsed::Quit => {
            reg.shutdown().await;
            let _ = st.tx.send(Push::Toast { text: "bye".into() });
            tokio::spawn(async { std::process::exit(0) });
            String::new()
        }
        Parsed::New => {
            reg.new_session(&agent).await?;
            st.transcripts.lock().unwrap().insert(agent.clone(), Transcript::new());
            clear_usage(&st, &agent);
            format!("started a new session for {agent}")
        }
        Parsed::Reload => {
            let removed = reg.reload();
            reset_needed = true;
            if removed.is_empty() { "reloaded agent definitions".into() } else { format!("reloaded; removed {}", removed.join(", ")) }
        }
        Parsed::Agents => "agent definitions live in .agents/ (project) and ~/.config/pidors/agents/ (global); edit, then /reload".into(),
        Parsed::Teams => {
            let teams = TeamsFile::load_all()?;
            teams.teams.iter().map(|t| format!("{}  —  {} ({} agents, led by {})", t.id, t.source.title, 1 + t.members.len(), t.leader.name)).collect::<Vec<_>>().join("\n")
        }
        Parsed::TeamLoad { id } => {
            let teams = TeamsFile::load_all()?;
            let team = teams.get(&id).cloned().ok_or_else(|| ApiError(format!("no team named {id}")))?;
            let names = pidors_core::teams::load_team(&PathBuf::from(reg.project_root()), &team)?;
            let _ = reg.reload();
            reset_needed = true;
            format!("loaded team {id}: {}", names.join(", "))
        }
        Parsed::TeamOff => {
            let id = pidors_core::teams::loaded_team(reg.project_root()).ok_or_else(|| ApiError("no team loaded".into()))?;
            let removed = pidors_core::teams::unload_team(reg.project_root(), &id)?;
            let _ = reg.reload();
            reset_needed = true;
            format!("removed team {id}: {}", removed.join(", "))
        }
        Parsed::Handoff { to, task } => {
            let (h, d) = reg.handoff(&agent, &to, &task).await?;
            let queued = matches!(d, Disposition::Queued);
            notice(&st, &h.from, Level::Info, format!("→ handed to {} ({}/{MAX_HANDOFF_DEPTH}){}: {}", h.to, h.depth, if queued { ", queued" } else { "" }, h.task));
            notice(&st, &h.to, Level::Info, format!("← task from {} ({}/{MAX_HANDOFF_DEPTH}): {}", h.from, h.depth, h.task));
            if let Some(r) = st.rows.lock().unwrap().iter_mut().find(|r| r.name == h.to) {
                r.running = true;
                r.started = true;
                if r.name != agent { r.unread = true; }
            }
            format!("handed to {}", h.to)
        }
        Parsed::Round { topic } => {
            let members = reg.convene(&agent, &topic).await?;
            notice(&st, &agent, Level::Info, format!("→ round-table with {}: {topic}", members.join(", ")));
            for m in &members {
                notice(&st, m, Level::Info, format!("← round-table from {agent}: {topic}"));
            }
            st.rows.lock().unwrap().iter_mut().for_each(|r| {
                if members.contains(&r.name) {
                    r.running = true;
                    r.started = true;
                    if r.name != agent {
                        r.unread = true;
                    }
                }
            });
            format!("round-table with {}", members.join(", "))
        }
        Parsed::Unknown(c) => format!("unknown command {c} — /help"),
        Parsed::Prompt => String::new(),
    };
    drop(reg);
    if !reply.is_empty() {
        publish(&st).await;
        if reset_needed {
            let _ = st.tx.send(Push::Reset);
        }
        return Ok(Json(json!({ "ok": true, "message": reply })));
    }
    send_prompt(&st, &agent, &text, steer).await
}

fn clear_usage(st: &Shared, agent: &str) {
    if let Some(r) = st.rows.lock().unwrap().iter_mut().find(|r| r.name == agent) {
        r.total_tokens = None;
        r.cost_usd = None;
        r.running = false;
    }
}

/// Send a prompt. Must not be called while holding the registry lock:
/// `publish` takes it too and tokio's mutex is not reentrant.
async fn send_prompt(st: &Shared, agent: &str, text: &str, steer: bool) -> ApiResult {
    let res = {
        let mut reg = st.reg.lock().await;
        let sent = if steer {
            reg.steer(agent, text).await
        } else {
            reg.prompt(agent, text).await
        };
        match sent {
            Ok(_) => reg.refresh_state(agent).await.map(|_| ()),
            Err(e) => Err(e),
        }
    };
    match res {
        Ok(()) => {
            // Show the user's line now; pi echoes it back and the transcript
            // merges the echo into this block (see `Transcript::apply`).
            {
                let mut ts = st.transcripts.lock().unwrap();
                let t = ts.entry(agent.to_string()).or_default();
                t.push(Block::User {
                    text: text.to_string(),
                });
            }
            if let Some(r) = st.rows.lock().unwrap().iter_mut().find(|r| r.name == agent) {
                r.running = true;
                r.started = true;
                r.unread = false;
            }
            publish(st).await;
            Ok(Json(json!({ "ok": true })))
        }
        Err(e) => {
            notice(st, agent, Level::Error, format!("pi: {e}"));
            Err(ApiError(e.to_string()))
        }
    }
}

async fn api_abort(State(st): State<Arc<Shared>>, Path(agent): Path<String>) -> ApiResult {
    st.reg.lock().await.abort(&agent).await?;
    if let Some(r) = st.rows.lock().unwrap().iter_mut().find(|r| r.name == agent) {
        r.running = false;
    }
    publish(&st).await;
    Ok(Json(json!({ "ok": true })))
}

async fn api_select(State(st): State<Arc<Shared>>, Path(agent): Path<String>) -> Json<Value> {
    if let Some(r) = st.rows.lock().unwrap().iter_mut().find(|r| r.name == agent) {
        r.unread = false;
    }
    let _ = st.tx.send(Push::Status {
        agents: st.rows.lock().unwrap().clone(),
    });
    Json(json!({ "ok": true }))
}

async fn api_events(State(st): State<Arc<Shared>>) -> Response {
    let rx = st.tx.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|r| r.ok()).map(|p| {
        let kind = match &p {
            Push::Status { .. } => "status",
            Push::Agent { .. } => "agent",
            Push::Toast { .. } => "toast",
            Push::Reset => "reset",
        };
        Ok::<_, std::convert::Infallible>(
            SseEvent::default()
                .event(kind)
                .data(serde_json::to_string(&p).unwrap_or_else(|_| "{}".into())),
        )
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

use tokio_stream::wrappers::BroadcastStream;

/// Ensures the `Stream` trait is in scope for the SSE combinator.
fn _assert_stream<S: Stream>(_: &S) {}
