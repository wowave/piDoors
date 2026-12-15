//! The registry: every known agent and its (lazily started) pi process.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};

use crate::{
    Error, Result,
    config::{self, AgentDef, LoadedAgent, Source},
    delegate_socket::{self, DelegateReply, Incoming},
    eventlog::EventLog,
    handoff::{self, Handoff, JobKind, Tracker},
    rpc::{RpcClient, RpcEvent, agent_cwd, check_pi_version, pi_args},
};

/// Capacity of the merged event bus. The TUI consumes continuously; a slow
/// consumer that falls further behind than this gets a `Lagged` error and
/// should re-fetch state with `get_messages`.
const BUS_CAPACITY: usize = 8192;

/// How a prompt was received by pi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Disposition {
    Handled,
    Queued,
    Started,
}

/// An event from one agent's pi process, tagged with the agent's name.
#[derive(Debug, Clone)]
pub struct AgentEvent {
    pub agent: String,
    pub event: RpcEvent,
}

/// Runtime status of one agent, as shown in the list pane.
#[derive(Debug, Clone, Serialize)]
pub struct AgentStatus {
    pub name: String,
    pub source: Source,
    pub running: bool,
    pub started: bool,
    pub model: Option<String>,
    pub context_window: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub session_file: Option<String>,
    pub unread: bool,
    /// Whether the agent may hand work to others (from its definition).
    pub can_delegate: bool,
    /// Not shown in agent lists (pidoors-internal agents).
    pub hidden: bool,
    /// Avatar emoji.
    pub avatar: Option<String>,
    /// Photo avatar, when one has been found (`avatars/<agent>.png`).
    pub avatar_image: Option<String>,
}

/// Pause between the members of a round-table being started.
const CONVENE_STAGGER: std::time::Duration = std::time::Duration::from_millis(1000);

/// What a settle completed (see [`Registry::settle`]).
#[derive(Debug)]
pub enum Settled {
    /// A hand-off was answered; `reply` is the target's answer to it.
    Handoff {
        result: Result<Handoff>,
        reply: String,
    },
    /// The last take of a round-table arrived; the summary went to `leader`.
    RoundComplete { leader: String },
    /// The target could not answer a hand-off (see [`Registry::fail`]).
    Failed { handoff: Handoff, reason: String },
}

/// One agent and its process.
#[derive(Debug)]
pub struct Agent {
    pub def: AgentDef,
    pub source: Source,
    client: Option<RpcClient>,
    pub status: AgentStatus,
}

impl Agent {
    fn new(la: LoadedAgent) -> Self {
        let status = AgentStatus {
            name: la.def.name.clone(),
            source: la.source,
            running: false,
            started: false,
            model: la.def.model.clone(),
            context_window: None,
            total_tokens: None,
            cost_usd: None,
            session_file: None,
            unread: false,
            can_delegate: la.def.can_delegate,
            hidden: la.def.hidden,
            avatar: la.def.avatar.clone(),
            avatar_image: Registry::photo_for(&la.def.name).or(la.def.avatar_image.clone()),
        };
        Self {
            def: la.def,
            source: la.source,
            client: None,
            status,
        }
    }

    pub fn is_running(&self) -> bool {
        self.status.running
    }
}

/// All agents for a project.
#[derive(Debug)]
pub struct Registry {
    project_root: PathBuf,
    session_root: PathBuf,
    agents: Vec<Agent>,
    bus: broadcast::Sender<AgentEvent>,
    pi_version: String,
    tracker: Tracker,
    log: EventLog,
    socket_path: Option<PathBuf>,
    delegate_tx: mpsc::UnboundedSender<Incoming>,
    delegate_rx: Option<mpsc::UnboundedReceiver<Incoming>>,
    socket_task: Option<tokio::task::JoinHandle<()>>,
    team: Option<crate::teams::Team>,
    /// Sessions of the active chat per agent (see [`Registry::set_chat_sessions`]).
    chat_sessions: Option<std::collections::BTreeMap<String, PathBuf>>,
    /// This project's chats and the active one (see [`crate::chat`]).
    pub chats: Option<crate::chat::ChatStore>,
    pub chat: Option<crate::chat::Chat>,
}

/// The pi extension that gives agents the `delegate` tool.
pub const DELEGATE_EXTENSION: &str = include_str!("../assets/pidoors-delegate.ts");

/// Where it is installed under the user's pi directory.
pub fn delegate_extension_path() -> PathBuf {
    let pi_dir = std::env::var_os("PI_CODING_AGENT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| config::home_pi_dir().join("agent"));
    pi_dir
        .join("extensions")
        .join("pidoors-delegate")
        .join("index.ts")
}

/// Write the delegate extension if missing or outdated. Returns true if changed.
pub fn install_delegate_extension() -> std::io::Result<bool> {
    let path = delegate_extension_path();
    let current = std::fs::read_to_string(&path).unwrap_or_default();
    if current == DELEGATE_EXTENSION {
        return Ok(false);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, DELEGATE_EXTENSION)?;
    tracing::info!("installed delegate extension at {}", path.display());
    Ok(true)
}

impl Registry {
    /// The stored photo for `agent`, as a path relative to the teams dir, if any.
    pub fn photo_for(agent: &str) -> Option<String> {
        let path = crate::avatars::path_for(agent);
        if !path.is_file() {
            return None;
        }
        // The file's mtime is the version: a re-crop changes the URL, so the
        // browser never shows a stale photo.
        let mtime = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Some(format!("avatars/{agent}.png?v={mtime}"))
    }
    /// Verify pi, load agent definitions. Does not start any process.
    pub async fn load(project_root: &Path) -> Result<Self> {
        config::migrate_legacy_name();
        let pi_version = check_pi_version().await?;
        let global = config::global_config_dir().join("agents");
        let loaded = config::load_agents(project_root, Some(&global));
        let agents = loaded.into_iter().map(Agent::new).collect();
        let (bus, _) = broadcast::channel(BUS_CAPACITY);
        let session_root = config::data_dir().join("sessions");
        std::fs::create_dir_all(&session_root)?;
        let state = config::state_dir();
        let log = EventLog::open(&state.join("events.jsonl"))?;
        let (delegate_tx, delegate_rx) = mpsc::unbounded_channel();
        let mut reg = Self {
            project_root: project_root.to_path_buf(),
            session_root,
            agents,
            bus,
            pi_version,
            tracker: Tracker::new(),
            log,
            socket_path: None,
            delegate_tx,
            delegate_rx: Some(delegate_rx),
            socket_task: None,
            team: None,
            chat_sessions: None,
            chats: None,
            chat: None,
        };
        let team = crate::teams::loaded_team(project_root).and_then(|id| {
            crate::TeamsFile::load_all()
                .ok()
                .and_then(|f| f.get(&id).cloned())
        });
        reg.team = team;
        let socket_path = delegate_socket::path_for(project_root);
        match delegate_socket::bind(&socket_path).await {
            Ok(listener) => {
                reg.socket_path = Some(socket_path);
                let tx = reg.delegate_tx.clone();
                reg.socket_task = Some(tokio::spawn(delegate_socket::serve(listener, tx)));
            }
            Err(e) => tracing::warn!(
                "delegate socket unavailable: {e}; agents cannot use the delegate tool"
            ),
        }
        Ok(reg)
    }

    /// Receive requests from agents' `delegate` tool. Each carries its own
    /// answer channel; answer it when the target's run settles.
    pub fn delegate_requests(&mut self) -> Option<mpsc::UnboundedReceiver<Incoming>> {
        self.delegate_rx.take()
    }

    /// Construct from explicit definitions (tests, and the fake-pi harness).
    pub fn with_agents(project_root: &Path, agents: Vec<LoadedAgent>, pi_version: String) -> Self {
        let (bus, _) = broadcast::channel(BUS_CAPACITY);
        let mut agents: Vec<Agent> = agents.into_iter().map(Agent::new).collect();
        agents.sort_by(|a, b| a.def.name.cmp(&b.def.name));
        let (delegate_tx, delegate_rx) = mpsc::unbounded_channel();
        Self {
            project_root: project_root.to_path_buf(),
            session_root: std::env::temp_dir(),
            agents,
            bus,
            pi_version,
            tracker: Tracker::new(),
            log: EventLog::disabled(),
            socket_path: None,
            delegate_tx,
            delegate_rx: Some(delegate_rx),
            socket_task: None,
            team: None,
            chat_sessions: None,
            chats: None,
            chat: None,
        }
    }

    pub fn event_log_path(&self) -> std::path::PathBuf {
        self.log.path().to_path_buf()
    }

    pub fn can_delegate(&self, name: &str) -> bool {
        self.get(name).map(|a| a.def.can_delegate).unwrap_or(false)
    }

    /// Hand-offs waiting on an agent.
    pub fn pending_handoffs(&self, agent: &str) -> usize {
        self.tracker.pending(agent)
    }

    /// The session `agent` should start with: the active chat's session for
    /// it, otherwise the newest session that belongs to this project.
    pub fn resumable_session(&self, agent: &str) -> Option<PathBuf> {
        match self.chat_sessions.as_ref() {
            // An active chat decides: its session, or none (fresh start).
            Some(m) => m.get(agent).cloned().filter(|p| p.exists()),
            // No chat active: newest session of this project.
            None => crate::sessions::newest_for(agent, &self.project_root),
        }
    }

    /// Restrict resuming to the sessions of the active chat: agents without
    /// one start fresh. `None` means "no chat active: newest wins".
    pub fn set_chat_sessions(
        &mut self,
        sessions: Option<std::collections::BTreeMap<String, PathBuf>>,
    ) {
        self.chat_sessions = sessions;
    }

    /// Remember the session `agent` just used in the active chat and name
    /// the chat after its first message. No-op without an active chat.
    pub fn record_chat_session(&mut self, agent: &str, first_message: Option<&str>) {
        let Some(store) = self.chats.as_ref() else {
            return;
        };
        let file = self
            .statuses()
            .into_iter()
            .find(|s| s.name == agent)
            .and_then(|s| s.session_file);
        let Some(chat) = self.chat.as_mut() else {
            return;
        };
        if let Some(f) = file
            && !chat.sessions.contains_key(agent)
        {
            chat.sessions.insert(agent.to_string(), PathBuf::from(f));
        }
        if chat.title.trim().is_empty()
            && let Some(m) = first_message
        {
            chat.title = m.trim().chars().take(60).collect();
        }
        let _ = store.save(chat);
    }

    /// The active chat's session map (`None` when no chat is active).
    pub fn chat_sessions_snapshot(&self) -> std::collections::BTreeMap<String, PathBuf> {
        self.chat_sessions.clone().unwrap_or_default()
    }

    /// Stop every agent process but keep the registry (socket, bus) alive,
    /// e.g. to switch chats. In-flight hand-offs and round-tables belong to
    /// the chat being left: they are forgotten so nothing from it can land
    /// in the next chat.
    pub async fn stop_agents(&mut self) {
        self.tracker = Tracker::new();
        for a in &mut self.agents {
            if let Some(c) = a.client.take() {
                self.log.log(
                    "stopped",
                    json!({"agent": a.def.name, "reason": "chat switch"}),
                );
                c.kill().await;
            }
            a.status.running = false;
            a.status.started = false;
            a.status.total_tokens = None;
            a.status.cost_usd = None;
        }
    }

    /// Agents with a resumable session for this project.
    pub fn agents_with_sessions(&self) -> Vec<String> {
        self.agents
            .iter()
            .filter(|a| self.resumable_session(&a.def.name).is_some())
            .map(|a| a.def.name.clone())
            .collect()
    }

    /// Start a hand-off: validate it, send the task to `to` (queued if `to`
    /// is busy) and remember it so the reply goes back to `from`.
    pub async fn handoff(
        &mut self,
        from: &str,
        to: &str,
        task: &str,
    ) -> Result<(Handoff, Disposition)> {
        self.handoff_inner(from, to, task, false).await
    }

    /// A hand-off started by an agent's `delegate` tool.
    pub async fn handoff_via_tool(
        &mut self,
        from: &str,
        to: &str,
        task: &str,
    ) -> Result<(Handoff, Disposition)> {
        self.handoff_inner(from, to, task, true).await
    }

    async fn handoff_inner(
        &mut self,
        from: &str,
        to: &str,
        task: &str,
        via_tool: bool,
    ) -> Result<(Handoff, Disposition)> {
        if self.get(from).is_err() {
            return Err(Error::UnknownAgent(from.to_string()));
        }
        // The user typing `/to` may hand work from any agent; only the
        // agent-initiated tool needs `can_delegate`.
        let allowed = !via_tool || self.can_delegate(from);
        // A `delegate` call made while working on a hand-off continues that
        // chain one level deeper; `/to` from the user always starts at 1.
        let depth = if via_tool {
            self.tracker.depth_of(from).map_or(1, |d| d + 1)
        } else {
            1
        };
        let h = handoff::create(from, to, task, depth, allowed)?.via_tool(via_tool);
        if via_tool && self.tracker.would_cycle(from, to) {
            return Err(Error::Handoff(format!(
                "`{to}` is waiting for a reply from `{from}` (directly or through others); \
                 handing it work now would deadlock both — answer without it"
            )));
        }
        self.log.log(
            "handoff",
            json!({"id": h.id, "from": from, "to": to, "depth": depth, "task": task}),
        );
        let disposition = self.send_handoff(&h).await?;
        Ok((h, disposition))
    }

    async fn send_handoff(&mut self, h: &Handoff) -> Result<Disposition> {
        let busy = self.get(&h.to)?.status.running || self.tracker.pending(&h.to) > 0;
        self.ensure_started(&h.to).await?;
        let agent = self.get_mut(&h.to)?;
        let message = handoff::task_message(h);
        let client = agent.client.as_ref().expect("started");
        let data = if busy {
            client
                .request("follow_up", json!({ "message": message }))
                .await?
        } else {
            client
                .request(
                    "prompt",
                    json!({ "message": message, "streamingBehavior": "followUp" }),
                )
                .await?
        };
        let d = parse_disposition(&data, "prompt")?;
        agent.status.running = true;
        self.tracker.push(h.clone(), message);
        Ok(d)
    }

    /// Send `message` to `to`: a prompt when it is idle, a follow-up (handled
    /// in its current run) when it is busy.
    async fn deliver(&mut self, to: &str, message: &str) -> Result<()> {
        let busy = self.get(to)?.status.running || self.tracker.pending(to) > 0;
        self.ensure_started(to).await?;
        let agent = self.get_mut(to)?;
        let client = agent.client.as_ref().expect("started");
        if busy {
            client
                .request("follow_up", json!({ "message": message }))
                .await?;
        } else {
            client
                .request(
                    "prompt",
                    json!({ "message": message, "streamingBehavior": "followUp" }),
                )
                .await?;
        }
        agent.status.running = true;
        Ok(())
    }

    /// `agent` settled: pi has nothing left to do, so every hand-off and
    /// round-table question delivered to it so far has been answered (pi
    /// folds messages that arrive mid-run into the same run). Each job gets
    /// the agent's answer to its own message; `fallback` (the run's final
    /// text) is used only if the transcript cannot be read.
    pub async fn settle(&mut self, agent: &str, fallback: &str) -> Vec<Settled> {
        if self.tracker.pending(agent) == 0 {
            return Vec::new();
        }
        let messages = self.messages(agent).await;
        let answers: Vec<Option<String>> = self
            .tracker
            .jobs(agent)
            .iter()
            .map(|j| match &messages {
                Ok(m) => handoff::reply_after(m, &j.message),
                Err(_) => Some(fallback.to_string()),
            })
            .collect();
        let done: Vec<bool> = answers.iter().map(Option::is_some).collect();
        let jobs = self.tracker.take(agent, &done);
        let mut out = Vec::new();
        for (job, reply) in jobs.into_iter().zip(answers.into_iter().flatten()) {
            match job.kind {
                JobKind::Handoff(h) => {
                    let result = self.finish_handoff(h, &reply).await;
                    out.push(Settled::Handoff { result, reply });
                }
                JobKind::Round(id) => {
                    if let Some(leader) = self.round_reply(id, agent, &reply).await {
                        out.push(Settled::RoundComplete { leader });
                    }
                }
            }
        }
        out
    }

    /// `agent` could not finish its run. Close everything that was waiting
    /// on it: hand-offs are reported as failed, and a round-table gets a
    /// stand-in take so it still completes.
    pub async fn fail(&mut self, agent: &str, reason: &str) -> Vec<Settled> {
        let all = vec![true; self.tracker.jobs(agent).len()];
        let mut out = Vec::new();
        for job in self.tracker.take(agent, &all) {
            match job.kind {
                JobKind::Handoff(handoff) => {
                    self.log.log(
                        "handoff_failed",
                        json!({"id": handoff.id, "from": handoff.from, "to": handoff.to, "reason": reason}),
                    );
                    out.push(Settled::Failed {
                        handoff,
                        reason: reason.to_string(),
                    });
                }
                JobKind::Round(id) => {
                    let take = format!("(no answer: {reason})");
                    if let Some(leader) = self.round_reply(id, agent, &take).await {
                        out.push(Settled::RoundComplete { leader });
                    }
                }
            }
        }
        out
    }

    /// Ask `agent` to carry on after a rate limit cut its turn off.
    pub async fn nudge(&mut self, agent: &str) -> Result<()> {
        self.deliver(agent, handoff::RETRY_NUDGE).await
    }

    /// A hand-off was answered with `reply`. A `delegate` hand-off is handed
    /// back to the caller (its tool call is parked on the socket); otherwise
    /// the reply is posted into the sender's session as a hand-off one level
    /// deeper, so chains stop at the depth limit.
    async fn finish_handoff(&mut self, done: Handoff, reply: &str) -> Result<Handoff> {
        let reply = reply.trim();
        if done.via_tool {
            return Ok(done);
        }
        if reply.is_empty() {
            self.log.log(
                "handoff_empty_reply",
                json!({"id": done.id, "from": done.to, "to": done.from}),
            );
            return Err(Error::Handoff(format!(
                "`{}` finished the hand-off with no reply; nothing was sent back to `{}`",
                done.to, done.from
            )));
        }
        self.log.log(
            "handoff_reply",
            json!({"id": done.id, "from": done.to, "to": done.from, "depth": done.depth + 1, "chars": reply.len()}),
        );
        let back = handoff::create(&done.to, &done.from, reply, done.depth + 1, true)?;
        let message = handoff::reply_message(&done, reply);
        self.deliver(&back.to, &message).await?;
        self.tracker.push(back.clone(), message);
        Ok(back)
    }

    /// Convene a round-table: `leader` puts `topic` to every other agent.
    /// Members run in parallel; when all have replied, the replies are posted
    /// into the leader's session. Returns the members convened.
    pub async fn convene(&mut self, leader: &str, topic: &str) -> Result<Vec<String>> {
        if self.get(leader).is_err() {
            return Err(Error::UnknownAgent(leader.to_string()));
        }
        if topic.trim().is_empty() {
            return Err(Error::Handoff("a round-table needs a topic".into()));
        }
        if !self.can_delegate(leader) {
            return Err(Error::Handoff(format!(
                "`{leader}` is not allowed to convene (can_delegate = false)"
            )));
        }
        let members: Vec<String> = self
            .agents
            .iter()
            .map(|a| a.def.name.clone())
            .filter(|n| n != leader)
            .collect();
        if members.is_empty() {
            return Err(Error::Handoff("no teammates to convene".into()));
        }
        self.log.log(
            "round",
            json!({"leader": leader, "members": members, "topic": topic}),
        );
        let message = handoff::Round::message(leader, topic);
        let id = self.tracker.add_round(leader, topic, members.clone());
        for (i, m) in members.iter().enumerate() {
            // Start members a moment apart: a provider that limits requests
            // per account refuses a burst of simultaneous ones.
            if i > 0 {
                tokio::time::sleep(CONVENE_STAGGER).await;
            }
            self.deliver(m, &message).await?;
            self.tracker.push_round(m, id, message.clone());
        }
        Ok(members)
    }

    /// Record `member`'s take for round `id`. When it was the last one, post
    /// the summary into the leader's session and return the leader.
    async fn round_reply(&mut self, id: u64, member: &str, reply: &str) -> Option<String> {
        let (leader, summary) = self.tracker.round_reply(id, member, reply)?;
        self.log.log(
            "round_complete",
            json!({"leader": leader, "chars": summary.len()}),
        );
        if let Err(e) = self.deliver(&leader, &summary).await {
            tracing::warn!("[{leader}] round-table summary not delivered: {e}");
        }
        Some(leader)
    }

    /// Rounds in progress.
    pub fn rounds(&self) -> Vec<(String, String, usize)> {
        self.tracker
            .rounds
            .iter()
            .map(|r| (r.leader.clone(), r.topic.clone(), r.pending.len()))
            .collect()
    }

    /// Answer a `delegate` socket request after its hand-off completed.
    pub fn answer_delegate(&self, incoming: Incoming, reply: DelegateReply) {
        let _ = incoming.answer.send(reply);
    }

    /// The preset team currently loaded in this project, if any.
    pub fn current_team(&self) -> Option<&crate::teams::Team> {
        self.team.as_ref()
    }

    /// The delegate socket path while the socket is bound (None after shutdown).
    pub fn socket_path(&self) -> Option<&Path> {
        self.socket_path.as_deref()
    }

    pub fn project_root(&self) -> &Path {
        &self.project_root
    }

    pub fn pi_version(&self) -> &str {
        &self.pi_version
    }

    /// Subscribe to every agent's events.
    ///
    /// Events are delivered only to subscribers that exist when pi emits
    /// them: call this *before* sending a prompt. A receiver that falls more
    /// than `BUS_CAPACITY` events behind gets `RecvError::Lagged` and should
    /// re-fetch the transcript with [`Registry::messages`].
    pub fn events(&self) -> broadcast::Receiver<AgentEvent> {
        self.bus.subscribe()
    }

    pub fn agents(&self) -> &[Agent] {
        &self.agents
    }

    pub fn statuses(&self) -> Vec<AgentStatus> {
        self.agents.iter().map(|a| a.status.clone()).collect()
    }

    pub fn get(&self, name: &str) -> Result<&Agent> {
        self.agents
            .iter()
            .find(|a| a.def.name == name)
            .ok_or_else(|| Error::UnknownAgent(name.to_string()))
    }

    /// Start the agent's pi process if it is not running yet.
    pub async fn ensure_started(&mut self, name: &str) -> Result<()> {
        let project_root = self.project_root.clone();
        let session_root = self.session_root.clone();
        let bus = self.bus.clone();
        // Everything that needs `&self` before we take `&mut` on one agent.
        let resumed = self.resumable_session(name);
        let session_dir = session_root.join(name);
        std::fs::create_dir_all(&session_dir)?;
        let env: Vec<(String, String)> = {
            let mut v = vec![
                ("PIDOORS_AGENT".to_string(), name.to_string()),
                (
                    "PIDOORS_CAN_DELEGATE".to_string(),
                    if self.can_delegate(name) { "1" } else { "0" }.to_string(),
                ),
            ];
            if let Some(sock) = &self.socket_path {
                v.push(("PIDOORS_SOCKET".to_string(), sock.display().to_string()));
                v.push((
                    "PIDOORS_AGENTS".to_string(),
                    self.agents
                        .iter()
                        .filter(|a| a.def.name != name)
                        .map(|a| a.def.name.clone())
                        .collect::<Vec<_>>()
                        .join(","),
                ));
            }
            v
        };
        let agent = self
            .agents
            .iter_mut()
            .find(|a| a.def.name == name)
            .ok_or_else(|| Error::UnknownAgent(name.to_string()))?;
        if let Some(c) = &agent.client
            && c.is_alive()
        {
            return Ok(());
        }
        let mut args = pi_args(&agent.def, &project_root, &session_dir);
        // Resume the newest session for this project, if any.
        if let Some(session) = &resumed {
            args.push("--session".into());
            args.push(session.display().to_string());
        }
        let cwd = agent_cwd(&agent.def, &project_root);
        let stderr_log = crate::config::state_dir()
            .join("logs")
            .join(format!("{name}.log"));
        let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let client = RpcClient::spawn_opts(
            &crate::rpc::pi_binary(),
            name,
            &args,
            &cwd,
            &env,
            Some(&stderr_log),
        )
        .await?;
        self.log.log(
            "started",
            json!({"agent": name, "resumed": resumed.is_some()}),
        );
        // An active chat with no session for this agent means "start fresh".
        // pi alone would continue the latest session in the directory, so say so.
        let fresh = self
            .chat_sessions
            .as_ref()
            .is_some_and(|m| !m.contains_key(name));
        let mut rx = client.events();
        if fresh && let Err(e) = client.request("new_session", json!({})).await {
            tracing::warn!("[{name}] new_session: {e}");
        }
        let agent_name = name.to_string();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        if bus
                            .send(AgentEvent {
                                agent: agent_name.clone(),
                                event,
                            })
                            .is_err()
                        {
                            // No subscribers right now; keep draining.
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!("[{agent_name}] event bus lagged by {n}; dropping");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        agent.client = Some(client);
        agent.status.started = true;
        tracing::info!("started `{name}` ({})", agent.def.name);
        Ok(())
    }

    /// Send a prompt. Starts the agent if needed. When the agent is busy the
    /// message is delivered as a follow-up.
    pub async fn prompt(&mut self, name: &str, message: &str) -> Result<Disposition> {
        self.ensure_started(name).await?;
        let agent = self.get_mut(name)?;
        let client = agent.client.as_ref().expect("started");
        let busy = agent.status.running;
        let data = if busy {
            client
                .request("follow_up", json!({ "message": message }))
                .await?
        } else {
            client
                .request(
                    "prompt",
                    json!({ "message": message, "streamingBehavior": "followUp" }),
                )
                .await?
        };
        agent.status.running = true;
        parse_disposition(&data, "prompt")
    }

    /// Steer a running agent.
    pub async fn steer(&mut self, name: &str, message: &str) -> Result<Disposition> {
        self.ensure_started(name).await?;
        let agent = self.get_mut(name)?;
        let data = agent
            .client
            .as_ref()
            .expect("started")
            .request("steer", json!({ "message": message }))
            .await?;
        parse_disposition(&data, "steer")
    }

    /// Abort the agent's current run.
    pub async fn abort(&mut self, name: &str) -> Result<()> {
        let Some(agent) = self.agents.iter_mut().find(|a| a.def.name == name) else {
            return Err(Error::UnknownAgent(name.to_string()));
        };
        if let Some(c) = &agent.client {
            c.request("abort", json!({})).await?;
        }
        agent.status.running = false;
        Ok(())
    }

    /// Ask pi for its state (model, session, usage) and refresh the status.
    pub async fn refresh_state(&mut self, name: &str) -> Result<Value> {
        self.ensure_started(name).await?;
        let agent = self.get_mut(name)?;
        let data = agent
            .client
            .as_ref()
            .expect("started")
            .request("get_state", json!({}))
            .await?;
        if let Some(model) = data.get("model") {
            agent.status.model = model.get("id").and_then(Value::as_str).map(String::from);
            agent.status.context_window = model.get("contextWindow").and_then(Value::as_u64);
        }
        agent.status.running = data
            .get("isStreaming")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        agent.status.session_file = data
            .get("sessionFile")
            .and_then(Value::as_str)
            .map(String::from);
        Ok(data)
    }

    /// Ask pi for the full transcript of an agent.
    pub async fn messages(&mut self, name: &str) -> Result<Vec<Value>> {
        self.ensure_started(name).await?;
        let agent = self.get_mut(name)?;
        let data = agent
            .client
            .as_ref()
            .expect("started")
            .request("get_messages", json!({}))
            .await?;
        Ok(data
            .get("messages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    /// Mark an agent's output as seen/unseen.
    pub fn set_unread(&mut self, name: &str, unread: bool) {
        if let Some(a) = self.agents.iter_mut().find(|a| a.def.name == name) {
            a.status.unread = unread;
        }
    }

    /// Feed one event into the status model. The caller drives this from the
    /// event bus so the registry stays a plain data structure.
    pub fn observe(&mut self, ev: &AgentEvent) {
        let Some(agent) = self.agents.iter_mut().find(|a| a.def.name == ev.agent) else {
            return;
        };
        match ev.event.kind.as_str() {
            "agent_start" | "turn_start" => agent.status.running = true,
            "agent_settled" => agent.status.running = false,
            "message_end" => {
                let msg = ev.event.value.get("message");
                let is_assistant =
                    msg.and_then(|m| m.get("role")).and_then(Value::as_str) == Some("assistant");
                if is_assistant {
                    let usage = msg.and_then(|m| m.get("usage"));
                    agent.status.total_tokens = usage
                        .and_then(|u| u.get("totalTokens"))
                        .and_then(Value::as_u64);
                    agent.status.cost_usd = usage
                        .and_then(|u| u.get("cost"))
                        .and_then(|c| c.get("total"))
                        .and_then(Value::as_f64);
                }
            }
            "tool_execution_start" | "tool_execution_update" | "tool_execution_end" => {}
            _ => {}
        }
    }

    /// Start a fresh session for an agent.
    pub async fn new_session(&mut self, name: &str) -> Result<()> {
        self.ensure_started(name).await?;
        let agent = self.get_mut(name)?;
        agent
            .client
            .as_ref()
            .expect("started")
            .request("new_session", json!({}))
            .await?;
        agent.status.running = false;
        agent.status.total_tokens = None;
        agent.status.cost_usd = None;
        Ok(())
    }

    /// Send a record that expects no response to every started agent
    /// (extension-UI answers). Unknown ids are ignored by pi.
    pub async fn broadcast_notify(&self, value: Value) {
        for a in &self.agents {
            if let Some(c) = &a.client
                && c.is_alive()
            {
                let _ = c.notify(value.clone()).await;
            }
        }
    }

    /// Re-read agent definitions. Idle agents pick up their new definition
    /// immediately; running agents keep the definition they started with until
    /// pidoors restarts. Removed agents are stopped. Returns removed names.
    pub fn reload(&mut self) -> Vec<String> {
        let global = crate::config::global_config_dir().join("agents");
        let fresh = crate::config::load_agents(&self.project_root, Some(&global));
        let mut removed = Vec::new();
        self.agents.retain(|a| {
            let keep = fresh.iter().any(|f| f.def.name == a.def.name);
            if !keep {
                removed.push(a.def.name.clone());
            }
            keep
        });
        for la in fresh {
            match self.agents.iter_mut().find(|a| a.def.name == la.def.name) {
                Some(existing) => {
                    existing.status.can_delegate = la.def.can_delegate;
                    if existing.client.is_none() {
                        let mut fresh_agent = Agent::new(la);
                        fresh_agent.status.started = false;
                        *existing = fresh_agent;
                    }
                }
                None => self.agents.push(Agent::new(la)),
            }
        }
        self.agents.sort_by(|a, b| a.def.name.cmp(&b.def.name));
        self.team = crate::teams::loaded_team(&self.project_root).and_then(|id| {
            crate::TeamsFile::load_all()
                .ok()
                .and_then(|f| f.get(&id).cloned())
        });
        removed
    }

    /// Stop every process and remove the delegate socket.
    pub async fn shutdown(&mut self) {
        for a in &mut self.agents {
            if let Some(c) = a.client.take() {
                self.log.log("stopped", json!({"agent": a.def.name}));
                c.kill().await;
            }
            a.status.running = false;
            a.status.started = false;
        }
        if let Some(t) = self.socket_task.take() {
            t.abort();
        }
        if let Some(p) = self.socket_path.take() {
            let _ = std::fs::remove_file(p);
        }
    }

    fn get_mut(&mut self, name: &str) -> Result<&mut Agent> {
        self.agents
            .iter_mut()
            .find(|a| a.def.name == name)
            .ok_or_else(|| Error::UnknownAgent(name.to_string()))
    }
}

fn parse_disposition(data: &Value, command: &str) -> Result<Disposition> {
    match data.get("disposition").and_then(Value::as_str) {
        Some("handled") => Ok(Disposition::Handled),
        Some("queued") => Ok(Disposition::Queued),
        Some("started") => Ok(Disposition::Started),
        _ => Err(Error::RpcMissingData {
            command: command.to_string(),
        }),
    }
}

/// Convenience for callers that want an `Arc<Mutex<Registry>>`.
pub fn shared(reg: Registry) -> Arc<tokio::sync::Mutex<Registry>> {
    Arc::new(tokio::sync::Mutex::new(reg))
}
