//! The orchestration engine shared by the GUIs: everything between "pi
//! emitted an event" and "the screen should show something".
//!
//! An [`Engine`] owns a [`Registry`], the transcripts, the agent rows and the
//! parked `delegate` calls, and turns pi events into [`Push`]es a UI renders.
//! The web GUI uses it; the TUI still carries its own copy of this
//! bookkeeping and can migrate.

use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
};

use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    AgentEvent, AgentStatus, Error, Registry, Result, Settled, avatars,
    chat::{Chat, ChatStore},
    command::{self, Parsed},
    config::MAX_HANDOFF_DEPTH,
    delegate_socket::{DelegateReply, Incoming},
    registry::Disposition,
    teams::{Team, TeamsFile},
    transcript::{Block, Level, Transcript},
    wizard::{self, WizardStep},
};

/// What a UI is told.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Push {
    /// The agent rows changed.
    Status {
        agents: Vec<AgentStatus>,
    },
    /// Something happened in an agent's transcript; re-fetch it.
    Agent {
        agent: String,
        event: String,
    },
    Toast {
        text: String,
    },
    /// Everything changed (team load, reload): rebuild.
    Reset,
    /// Open the dialogue with this agent (the leader after a team load).
    Select {
        agent: String,
    },
    /// The active chat changed (new, switched).
    Chat {
        chat: ChatInfo,
    },
    /// The team wizard changed step.
    Wizard {
        step: Box<WizardStep>,
    },
    /// The avatar search changed stage.
    Avatars {
        job: AvatarsJob,
    },
}

/// Finding real photos for a team's characters.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum AvatarsJob {
    Idle,
    Searching {
        team: String,
    },
    Downloading {
        team: String,
        done: usize,
        total: usize,
    },
    Done {
        team: String,
        found: usize,
        failed: Vec<String>,
    },
    Failed {
        message: String,
    },
}

/// A chat as lists show it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ChatInfo {
    pub id: String,
    /// 1-based position in the newest-first list, for `/chats <n>`.
    pub n: usize,
    pub title: String,
    pub date: String,
    pub team: Option<String>,
    /// Agents that have spoken in this chat.
    pub agents: Vec<String>,
    pub current: bool,
}

/// A team as the pickers show it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TeamCard {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub years: String,
    pub creators: String,
    pub setting: String,
    pub mission: String,
    pub dynamics: String,
    pub notes: String,
    pub leader: String,
    pub leader_alias: String,
    pub leader_agent: String,
    pub leader_style: String,
    pub leader_avatar: String,
    pub members: Vec<MemberCard>,
    pub count: usize,
    pub loaded: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct MemberCard {
    pub name: String,
    pub alias: String,
    pub role: String,
    pub archetype: String,
    pub agent: String,
    pub avatar: String,
}

impl AvatarsJob {
    pub fn busy(&self) -> bool {
        matches!(
            self,
            AvatarsJob::Searching { .. } | AvatarsJob::Downloading { .. }
        )
    }
}

pub struct Engine {
    pub reg: Registry,
    transcripts: HashMap<String, Transcript>,
    rows: Vec<AgentStatus>,
    waiting: HashMap<String, Vec<Incoming>>,
    outbox: VecDeque<Push>,
    cwd: PathBuf,
    chats: ChatStore,
    chat: Option<Chat>,
    /// The team wizard (see [`crate::wizard`]).
    wizard: WizardStep,
    /// Real-avatar search (see [`crate::avatars`]).
    avatars: AvatarsJob,
    /// Agents whose current run gave up on a provider error, with the error.
    failed: HashMap<String, String>,
    /// Rate-limit retries: tries made so far, and when the next one is due.
    retries: HashMap<String, Retry>,
}

/// Waits before pidoors itself retries a rate-limited agent, in seconds.
const RETRY_DELAYS: [u64; 3] = [30, 60, 120];

#[derive(Debug, Default)]
struct Retry {
    tries: usize,
    due: Option<std::time::Instant>,
}

impl Engine {
    /// Load everything for `cwd`: install the delegate extension, load the
    /// registry, resume the sessions that belong to this project.
    pub async fn load(cwd: &Path) -> Result<Self> {
        crate::registry::install_delegate_extension()?;
        let mut reg = Registry::load(cwd).await?;
        let mut transcripts = HashMap::new();
        let resumed: Vec<String> = reg.agents_with_sessions();
        for name in resumed {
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
        let chats = ChatStore::open(cwd)?;
        let _ = chats.adopt_existing(cwd);
        let mut e = Self {
            reg,
            transcripts,
            rows,
            waiting: HashMap::new(),
            outbox: VecDeque::new(),
            cwd: cwd.to_path_buf(),
            chats,
            chat: None,
            wizard: WizardStep::Idle,
            avatars: AvatarsJob::Idle,
            failed: HashMap::new(),
            retries: HashMap::new(),
        };
        let newest = e
            .chats
            .load_all()
            .into_iter()
            .next()
            .unwrap_or_else(|| Chat::new(e.reg.current_team().map(|t| t.id.clone())));
        e.activate_chat(newest).await;
        Ok(e)
    }

    /// Make `chat` the active one: point the registry at its sessions, start
    /// the agents that have one and show their history.
    async fn activate_chat(&mut self, chat: Chat) {
        self.chat = Some(chat.clone());
        self.reg.set_chat_sessions(Some(chat.sessions.clone()));
        let names: Vec<String> = chat.sessions.keys().cloned().collect();
        for name in names {
            if self.reg.ensure_started(&name).await.is_ok()
                && let Ok(msgs) = self.reg.messages(&name).await
            {
                let mut t = Transcript::from_messages(&msgs);
                if let Some(title) = self.chat_title_line() {
                    t.notice(Level::Info, title);
                }
                self.transcripts.insert(name.clone(), t);
            }
            let _ = self.reg.refresh_state(&name).await;
        }
        self.sync_rows();
    }

    fn chat_title_line(&self) -> Option<String> {
        self.chat.as_ref().map(|c| {
            format!(
                "chat: {}{}",
                c.title,
                c.team
                    .as_deref()
                    .map(|t| format!(" · team {t}"))
                    .unwrap_or_default()
            )
        })
    }

    pub fn current_chat(&self) -> Option<ChatInfo> {
        let all = self.chats.load_all();
        let cur = self.chat.as_ref()?;
        Some(chat_info(cur, &all).with_current(Some(&cur.id)))
    }

    pub fn chats(&self) -> Vec<ChatInfo> {
        let all = self.chats.load_all();
        let current = self.chat.as_ref().map(|c| c.id.clone());
        all.iter()
            .map(|c| chat_info(c, &all).with_current(current.as_deref()))
            .collect()
    }

    /// Start a fresh chat: every agent starts a new session.
    pub async fn new_chat(&mut self) -> ChatInfo {
        self.reg.stop_agents().await;
        self.waiting.clear();
        self.transcripts.clear();
        let chat = Chat::new(self.reg.current_team().map(|t| t.id.clone()));
        let _ = self.chats.save(&chat);
        self.activate_chat(chat).await;
        self.push(Push::Reset);
        let info = self.current_chat().expect("set");
        self.push(Push::Chat { chat: info.clone() });
        info
    }

    /// Switch to a chat by id, id prefix or 1-based position.
    pub async fn switch_chat(&mut self, id_or_n: &str) -> Result<ChatInfo> {
        let all = self.chats.load_all();
        let chat = all
            .iter()
            .position(|c| c.id == id_or_n)
            .or_else(|| all.iter().position(|c| c.id.starts_with(id_or_n)))
            .or_else(|| {
                id_or_n
                    .parse::<usize>()
                    .ok()
                    .filter(|n| *n >= 1 && *n <= all.len())
                    .map(|n| n - 1)
            })
            .map(|i| all[i].clone())
            .ok_or_else(|| crate::Error::Chat(format!("no chat {id_or_n}; /chats lists them")))?;
        if self.chat.as_ref().map(|c| &c.id) == Some(&chat.id) {
            return Ok(self.current_chat().expect("set"));
        }
        self.reg.stop_agents().await;
        self.waiting.clear();
        self.transcripts.clear();
        // A chat belongs to a team: load it when it differs from the current one.
        let current_team = self.reg.current_team().map(|t| t.id.clone());
        if chat.team != current_team {
            if let Some(id) = &chat.team {
                let teams = TeamsFile::load_all()?;
                let team = teams
                    .get(id)
                    .cloned()
                    .ok_or_else(|| crate::Error::Teams(format!("no team named {id}")))?;
                crate::teams::load_team(&self.cwd, &team)?;
            } else if let Some(id) = &current_team {
                crate::teams::unload_team(&self.cwd, id)?;
            }
            let _ = self.reg.reload();
        }
        self.activate_chat(chat).await;
        self.push(Push::Reset);
        let info = self.current_chat().expect("set");
        self.push(Push::Chat { chat: info.clone() });
        Ok(info)
    }

    /// Delete a chat that is not the active one (switch first).
    pub fn delete_chat(&mut self, id: &str) -> Result<()> {
        if self.chat.as_ref().map(|c| c.id.as_str()) == Some(id) {
            return Err(crate::Error::Chat(
                "switch to another chat before deleting this one".into(),
            ));
        }
        self.chats.delete(id)
    }

    /// Record the session an agent just used and name the chat after its
    /// first message.
    fn record_session(&mut self, agent: &str, first_message: Option<&str>) {
        let Some(chat) = self.chat.as_mut() else {
            return;
        };
        if let Some(st) = self.reg.statuses().into_iter().find(|s| s.name == agent)
            && let Some(f) = st.session_file
            && !chat.sessions.contains_key(agent)
        {
            chat.sessions.insert(agent.to_string(), PathBuf::from(f));
        }
        if chat.title.trim().is_empty()
            && let Some(m) = first_message
        {
            chat.title = m.trim().chars().take(60).collect();
        }
        let saved = chat.clone();
        let _ = self.chats.save(&saved);
        if let Some(info) = self.current_chat() {
            self.push(Push::Chat { chat: info });
        }
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn pi_version(&self) -> &str {
        self.reg.pi_version()
    }

    pub fn rows(&self) -> &[AgentStatus] {
        &self.rows
    }

    pub fn team_title(&self) -> Option<String> {
        self.reg.current_team().map(|t| {
            if t.source.title.is_empty() {
                t.id.replace('_', " ")
            } else {
                t.source.title.clone()
            }
        })
    }

    pub fn team_card(&self) -> Option<TeamCard> {
        let t = self.reg.current_team()?;
        let loaded = Some(t.id.as_str());
        Some(team_card(t, loaded))
    }

    /// Take everything that happened since the last call.
    pub fn drain(&mut self) -> Vec<Push> {
        self.outbox.drain(..).collect()
    }

    /// Rows as the UI shows them: pidoors-internal (hidden) agents left out.
    fn sync_rows(&mut self) {
        self.rows = self
            .reg
            .statuses()
            .into_iter()
            .filter(|r| !r.hidden)
            .collect();
    }

    fn push(&mut self, p: Push) {
        self.outbox.push_back(p);
    }

    // ------------------------------------------------------------- events

    /// A pi event. Feed every event from [`Registry::events`] here.
    pub async fn handle_event(&mut self, ev: AgentEvent) {
        let kind = ev.event.kind.clone();
        let agent = ev.agent.clone();
        self.reg.observe(&ev);

        if kind == "extension_ui_request" {
            let id = ev
                .event
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            self.notice(
                &agent,
                Level::Warning,
                "pi asked for input; cancelled (not supported here)",
            );
            self.reg
                .broadcast_notify(
                    json!({ "type": "extension_ui_response", "id": id, "cancelled": true }),
                )
                .await;
        } else {
            self.transcripts
                .entry(agent.clone())
                .or_default()
                .apply(&ev.event.value);
        }
        let reply = self
            .transcripts
            .get(&agent)
            .and_then(|t| t.last_reply.clone())
            .unwrap_or_default();

        if kind == "auto_retry_end"
            && ev.event.get("success").and_then(Value::as_bool) == Some(false)
        {
            let error = ev
                .event
                .get("finalError")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            self.failed.insert(agent.clone(), error.to_string());
        }

        if kind == "agent_settled" {
            // The run gave up on a provider error: wait and try again when
            // it was a rate limit, otherwise tell whoever was waiting.
            let mut outcomes = Vec::new();
            match self.failed.remove(&agent) {
                Some(error) if self.schedule_retry(&agent, &error) => {
                    self.publish();
                    self.push(Push::Agent { agent, event: kind });
                    return;
                }
                Some(error) => {
                    let reason = crate::transcript::friendly_error(&error);
                    outcomes = self.reg.fail(&agent, &reason).await;
                }
                None => {
                    self.retries.remove(&agent);
                }
            }
            if agent == "scout" {
                if matches!(self.avatars, AvatarsJob::Searching { .. }) {
                    self.avatars_on_settled(&reply).await;
                } else {
                    self.wizard_on_settled(&reply).await;
                }
            }
            outcomes.extend(self.reg.settle(&agent, &reply).await);
            for outcome in outcomes {
                match outcome {
                    Settled::Failed { handoff, reason } => self.report_failed(handoff, &reason),
                    Settled::RoundComplete { leader } => self.notice(
                        &leader,
                        Level::Info,
                        "↩ round-table complete — synthesising the team's takes",
                    ),
                    Settled::Handoff {
                        result: Ok(h),
                        reply,
                    } if h.via_tool => {
                        let parked = self.waiting.get_mut(&h.to).and_then(|v| {
                            if v.is_empty() {
                                None
                            } else {
                                Some(v.remove(0))
                            }
                        });
                        match parked {
                            Some(incoming) => {
                                self.reg.answer_delegate(incoming, DelegateReply::ok(reply));
                                self.push(Push::Toast {
                                    text: format!("{} replied to {}", h.to, h.from),
                                });
                            }
                            None => self.notice(
                                &h.from,
                                Level::Error,
                                format!(
                                    "{} finished a hand-off but nothing was waiting for it",
                                    h.to
                                ),
                            ),
                        }
                    }
                    Settled::Handoff { result: Ok(h), .. } => self.notice(
                        &h.to,
                        Level::Info,
                        format!(
                            "↩ reply from {} arrived in this chat ({}/{MAX_HANDOFF_DEPTH})",
                            h.from, h.depth
                        ),
                    ),
                    Settled::Handoff { result: Err(e), .. } => {
                        self.notice(&agent, Level::Error, e.to_string())
                    }
                }
            }
        }
        self.publish();
        self.push(Push::Agent { agent, event: kind });
    }

    /// Plan another try for `agent` after a rate limit. `false` when the
    /// error is something else or the tries are used up.
    fn schedule_retry(&mut self, agent: &str, error: &str) -> bool {
        let tries = self.retries.get(agent).map_or(0, |r| r.tries);
        if !crate::transcript::is_rate_limit(error) || tries >= RETRY_DELAYS.len() {
            self.retries.remove(agent);
            return false;
        }
        let secs = RETRY_DELAYS[tries];
        self.retries.insert(
            agent.to_string(),
            Retry {
                tries: tries + 1,
                due: Some(std::time::Instant::now() + std::time::Duration::from_secs(secs)),
            },
        );
        self.notice(
            agent,
            Level::Warning,
            format!(
                "Rate limited by the model provider. Trying again in {secs} s ({} of {}).",
                tries + 1,
                RETRY_DELAYS.len()
            ),
        );
        true
    }

    /// Call about once a second: starts the retries that are due.
    pub async fn tick(&mut self) {
        let now = std::time::Instant::now();
        let due: Vec<String> = self
            .retries
            .iter()
            .filter(|(_, r)| r.due.is_some_and(|d| d <= now))
            .map(|(a, _)| a.clone())
            .collect();
        if due.is_empty() {
            return;
        }
        for agent in due {
            if let Some(r) = self.retries.get_mut(&agent) {
                r.due = None;
            }
            // Something else already set the agent going; it has the context.
            if self
                .reg
                .statuses()
                .iter()
                .any(|s| s.name == agent && s.running)
            {
                continue;
            }
            match self.reg.nudge(&agent).await {
                Ok(()) => self.notice(&agent, Level::Info, "Trying again now."),
                Err(e) => {
                    self.retries.remove(&agent);
                    let reason = e.to_string();
                    self.notice(
                        &agent,
                        Level::Error,
                        format!("could not try again: {reason}"),
                    );
                    for outcome in self.reg.fail(&agent, &reason).await {
                        match outcome {
                            Settled::Failed { handoff, reason } => {
                                self.report_failed(handoff, &reason)
                            }
                            Settled::RoundComplete { leader } => self.notice(
                                &leader,
                                Level::Info,
                                "↩ round-table complete — synthesising the team's takes",
                            ),
                            Settled::Handoff { .. } => {}
                        }
                    }
                }
            }
        }
        self.publish();
    }

    /// `handoff.to` could not answer: release the caller if it is blocked in
    /// a `delegate` call, and say so in its chat.
    fn report_failed(&mut self, handoff: crate::Handoff, reason: &str) {
        let text = format!("{} could not answer: {reason}", handoff.to);
        if handoff.via_tool {
            let parked = self.waiting.get_mut(&handoff.to).and_then(|v| {
                if v.is_empty() {
                    None
                } else {
                    Some(v.remove(0))
                }
            });
            if let Some(incoming) = parked {
                self.reg
                    .answer_delegate(incoming, DelegateReply::err(text.clone()));
            }
        }
        self.notice(&handoff.from, Level::Error, text);
    }

    /// A request from an agent's `delegate`/`convene` tool.
    pub async fn handle_delegate(&mut self, incoming: Incoming) {
        let req = &incoming.request;
        if req.kind == "convene" {
            let res = self.reg.convene(&req.from, req.text()).await;
            match res {
                Ok(members) => {
                    self.notice(
                        &req.from,
                        Level::Info,
                        format!("→ round-table with {}: {}", members.join(", "), req.task),
                    );
                    for m in &members {
                        self.notice(
                            m,
                            Level::Info,
                            format!("← round-table from {}: {}", req.from, req.task),
                        );
                    }
                    self.set_running(&members, Some(&req.from));
                    let _ = incoming.answer.send(
                        DelegateReply::ok(format!("convened: {}", members.join(", ")))
                            .with_members(members),
                    );
                }
                Err(e) => {
                    self.notice(&req.from, Level::Error, format!("convene refused: {e}"));
                    let _ = incoming.answer.send(DelegateReply::err(e.to_string()));
                }
            }
        } else {
            match self
                .reg
                .handoff_via_tool(&req.from, &req.to, req.text())
                .await
            {
                Ok((h, _)) => {
                    self.notice(
                        &h.from,
                        Level::Info,
                        format!(
                            "→ handed to {} ({}/{MAX_HANDOFF_DEPTH}): {}",
                            h.to, h.depth, h.task
                        ),
                    );
                    self.notice(
                        &h.to,
                        Level::Info,
                        format!(
                            "← task from {} ({}/{MAX_HANDOFF_DEPTH}): {}",
                            h.from, h.depth, h.task
                        ),
                    );
                    self.set_running(std::slice::from_ref(&h.to), Some(&h.from));
                    self.waiting.entry(h.to.clone()).or_default().push(incoming);
                }
                Err(e) => {
                    self.notice(&req.from, Level::Error, format!("delegate refused: {e}"));
                    let _ = incoming.answer.send(DelegateReply::err(e.to_string()));
                }
            }
        }
        self.publish();
    }

    /// We fell behind the event bus: rebuild every started transcript.
    pub async fn resync(&mut self) {
        let started: Vec<String> = self
            .rows
            .iter()
            .filter(|r| r.started)
            .map(|r| r.name.clone())
            .collect();
        for name in started {
            if let Ok(m) = self.reg.messages(&name).await {
                self.transcripts.insert(name, Transcript::from_messages(&m));
            }
        }
        self.sync_rows();
        self.push(Push::Reset);
    }

    fn notice(&mut self, agent: &str, level: Level, text: impl Into<String>) {
        self.transcripts
            .entry(agent.to_string())
            .or_default()
            .notice(level, text);
        self.push(Push::Agent {
            agent: agent.to_string(),
            event: "notice".into(),
        });
    }

    fn set_running(&mut self, names: &[String], except: Option<&str>) {
        for r in self.rows.iter_mut() {
            if names.contains(&r.name) {
                r.running = true;
                r.started = true;
                if Some(r.name.as_str()) != except {
                    r.unread = true;
                }
            }
        }
    }

    /// Refresh rows from the registry, keeping unread flags, and push them.
    fn publish(&mut self) {
        let statuses = self.reg.statuses();
        let live: Vec<String> = statuses.iter().map(|s| s.name.clone()).collect();
        for r in statuses.iter().filter(|r| !r.hidden) {
            match self.rows.iter_mut().find(|o| o.name == r.name) {
                Some(old) => {
                    old.running = r.running;
                    old.started = r.started;
                    old.model = r.model.clone().or(old.model.take());
                    old.context_window = r.context_window.or(old.context_window);
                    old.total_tokens = r.total_tokens.or(old.total_tokens);
                    old.cost_usd = r.cost_usd.or(old.cost_usd);
                    old.can_delegate = r.can_delegate;
                    old.avatar = r.avatar.clone().or(old.avatar.take());
                    old.avatar_image = r.avatar_image.clone().or(old.avatar_image.take());
                }
                None => self.rows.push(r.clone()),
            }
        }
        self.rows.retain(|o| live.contains(&o.name));
        self.push(Push::Status {
            agents: self.rows.clone(),
        });
    }

    // ------------------------------------------------------------- wizard

    pub fn wizard(&self) -> &WizardStep {
        &self.wizard
    }

    pub fn avatars(&self) -> &AvatarsJob {
        &self.avatars
    }

    /// Agents that have a photo avatar.
    pub fn agents_with_photo(&self) -> Vec<String> {
        self.rows
            .iter()
            .filter(|r| r.avatar_image.is_some())
            .map(|r| r.name.clone())
            .collect()
    }

    /// Find real portrait photos for every character of a team (the loaded
    /// one, or `team_id`). The scout searches; pidoors downloads and crops.
    pub async fn avatars_start(&mut self, team_id: Option<String>) -> Result<()> {
        let id = team_id
            .or_else(|| self.reg.current_team().map(|t| t.id.clone()))
            .ok_or_else(|| crate::Error::Teams("no team loaded".into()))?;
        let teams = TeamsFile::load_all()?;
        let team = teams
            .get(&id)
            .cloned()
            .ok_or_else(|| crate::Error::Teams(format!("no team named {id}")))?;
        if self.avatars.busy() {
            return Err(crate::Error::Teams(
                "an avatar search is already running".into(),
            ));
        }
        self.reg.ensure_started("scout").await?;
        self.reg.new_session("scout").await?;
        self.reg.prompt("scout", &avatars::prompt(&team)).await?;
        self.avatars = AvatarsJob::Searching { team: id };
        self.push(Push::Avatars {
            job: self.avatars.clone(),
        });
        Ok(())
    }

    /// The scout answered an avatar search: download what it found.
    async fn avatars_on_settled(&mut self, reply: &str) {
        let AvatarsJob::Searching { team } = self.avatars.clone() else {
            return;
        };
        let pairs = match avatars::parse_urls(reply) {
            Ok(p) => p,
            Err(e) => {
                self.avatars = AvatarsJob::Failed {
                    message: e.to_string(),
                };
                self.push(Push::Avatars {
                    job: self.avatars.clone(),
                });
                return;
            }
        };
        let total = pairs.len();
        let mut found = 0;
        let mut failed = Vec::new();
        for (i, (agent, url)) in pairs.iter().enumerate() {
            self.avatars = AvatarsJob::Downloading {
                team: team.clone(),
                done: i,
                total,
            };
            self.push(Push::Avatars {
                job: self.avatars.clone(),
            });
            let r = tokio::task::spawn_blocking({
                let (agent, url) = (agent.clone(), url.clone());
                move || avatars::install(&agent, &url)
            })
            .await;
            match r {
                Ok(Ok(())) => {
                    found += 1;
                    self.record_photo(agent);
                }
                Ok(Err(e)) => failed.push(format!("{agent}: {e}")),
                Err(e) => failed.push(format!("{agent}: {e}")),
            }
        }
        self.avatars = AvatarsJob::Done {
            team,
            found,
            failed,
        };
        self.publish();
        self.push(Push::Avatars {
            job: self.avatars.clone(),
        });
    }

    /// Note in the team file (if it is a user team) that `agent` has a photo,
    /// so the team travels with its avatars.
    fn record_photo(&mut self, agent: &str) {
        let rel = format!("avatars/{agent}.png");
        if let Some(r) = self.rows.iter_mut().find(|r| r.name == agent) {
            r.avatar_image = Registry::photo_for(agent).or(Some(rel.clone()));
        }
        let Some(team) = self.reg.current_team() else {
            return;
        };
        let path = crate::wizard::user_teams_dir().join(format!("{}.yaml", team.id));
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        let Ok(mut doc) = serde_yaml::from_str::<serde_yaml::Value>(&text) else {
            return;
        };
        let rel = format!("avatars/{agent}.png");
        let mut changed = false;
        if let Some(teams) = doc.get_mut("teams").and_then(|t| t.as_sequence_mut()) {
            for t in teams {
                let leader_agent = t
                    .get("leader")
                    .map(crate::teams::Team::agent_name_person_value)
                    .unwrap_or_default();
                for key in ["leader", "members"] {
                    if key == "members" {
                        if let Some(ms) = t.get_mut("members").and_then(|m| m.as_sequence_mut()) {
                            for m in ms {
                                let name = crate::teams::Team::agent_name_person_value(m);
                                if name == agent
                                    && m.get("avatar_image").is_none()
                                    && let Some(map) = m.as_mapping_mut()
                                {
                                    map.insert(
                                        serde_yaml::Value::String("avatar_image".into()),
                                        serde_yaml::Value::String(rel.clone()),
                                    );
                                    changed = true;
                                }
                            }
                        }
                    } else if leader_agent == agent
                        && t.get("leader")
                            .and_then(|l| l.get("avatar_image"))
                            .is_none()
                        && let Some(map) = t.get_mut("leader").and_then(|l| l.as_mapping_mut())
                    {
                        map.insert(
                            serde_yaml::Value::String("avatar_image".into()),
                            serde_yaml::Value::String(rel.clone()),
                        );
                        changed = true;
                    }
                }
            }
        }
        if changed && let Ok(out) = serde_yaml::to_string(&doc) {
            let _ = std::fs::write(path, out);
        }
    }

    /// Pass 1: identify the team from its name.
    pub async fn wizard_start(&mut self, name: &str, hint: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            return Err(crate::Error::Teams("name the team first".into()));
        }
        self.wizard_abort_scout().await;
        self.reg.ensure_started("scout").await?;
        self.reg.new_session("scout").await?;
        self.transcripts.insert("scout".into(), Transcript::new());
        self.wizard = WizardStep::Researching {
            name: name.to_string(),
            hint: hint.trim().to_string(),
        };
        self.reg
            .prompt("scout", &wizard::identify_prompt(name, hint))
            .await?;
        self.reg.record_chat_session("scout", None);
        self.push_wizard();
        Ok(())
    }

    /// The user confirmed the profile: pass 2, the full personas.
    pub async fn wizard_confirm(&mut self) -> Result<()> {
        let WizardStep::Confirming { profile, .. } = &self.wizard else {
            return Err(crate::Error::Teams("nothing to confirm".into()));
        };
        let profile = profile.clone();
        self.wizard = WizardStep::Detailing {
            profile: profile.clone(),
        };
        self.reg
            .prompt("scout", &wizard::detail_prompt(&profile))
            .await?;
        self.push_wizard();
        Ok(())
    }

    /// Not the team (or a failed pass): search again with a hint.
    pub async fn wizard_retry(&mut self, hint: &str) -> Result<()> {
        enum Again {
            Identify(String),
            Detail(Box<Team>),
        }
        let again = match &self.wizard {
            WizardStep::Confirming { name, .. } => Again::Identify(name.clone()),
            WizardStep::Failed {
                profile: Some(p), ..
            } => Again::Detail(Box::new(p.clone())),
            WizardStep::Failed { name, .. } => Again::Identify(name.clone()),
            _ => return Err(crate::Error::Teams("nothing to retry".into())),
        };
        match again {
            Again::Identify(name) => {
                self.reg.new_session("scout").await?;
                self.reg
                    .prompt("scout", &wizard::identify_prompt(&name, hint))
                    .await?;
                self.wizard = WizardStep::Researching {
                    name,
                    hint: hint.trim().to_string(),
                };
            }
            Again::Detail(profile) => {
                let profile = *profile;
                self.reg.new_session("scout").await?;
                let prompt = format!("{}. {}", hint.trim(), wizard::detail_prompt(&profile));
                self.reg.prompt("scout", &prompt).await?;
                self.wizard = WizardStep::Detailing { profile };
            }
        }
        self.push_wizard();
        Ok(())
    }

    pub async fn wizard_cancel(&mut self) {
        self.wizard_abort_scout().await;
        self.wizard = WizardStep::Idle;
        self.push_wizard();
    }

    /// Load the team the wizard just produced.
    pub async fn wizard_load(&mut self) -> Result<String> {
        let WizardStep::Done { team, .. } = &self.wizard else {
            return Err(crate::Error::Teams("no finished team to load".into()));
        };
        let id = team.id.clone();
        self.command("_", &format!("/team {id}"), false).await
    }

    async fn wizard_abort_scout(&mut self) {
        if self
            .reg
            .get("scout")
            .map(|a| a.is_running())
            .unwrap_or(false)
        {
            let _ = self.reg.abort("scout").await;
        }
    }

    fn push_wizard(&mut self) {
        self.push(Push::Wizard {
            step: Box::new(self.wizard.clone()),
        });
    }

    /// A settled scout advances the wizard.
    async fn wizard_on_settled(&mut self, reply: &str) {
        match &self.wizard {
            WizardStep::Researching { name, .. } => {
                let name = name.clone();
                self.wizard = match wizard::parse_team(reply, false) {
                    Ok(profile) => WizardStep::Confirming { name, profile },
                    Err(e) => WizardStep::Failed {
                        name: name.clone(),
                        message: format!("could not read the scout's profile: {e}"),
                        profile: None,
                    },
                };
            }
            WizardStep::Detailing { profile } => {
                let expected = profile.source.title.clone();
                self.wizard = match wizard::parse_team(reply, true) {
                    Ok(mut team) => {
                        // Keep the user's team id stable across saves.
                        team.id = crate::teams::slug(&expected);
                        match wizard::save(&team) {
                            Ok(path) => WizardStep::Done { team, path },
                            Err(e) => WizardStep::Failed {
                                name: crate::teams::slug(&expected),
                                message: format!("could not save the team: {e}"),
                                profile: Some(profile.clone()),
                            },
                        }
                    }
                    Err(e) => WizardStep::Failed {
                        name: crate::teams::slug(&expected),
                        message: format!("could not read the scout's team sheet: {e}"),
                        profile: Some(profile.clone()),
                    },
                };
            }
            _ => return,
        }
        self.push_wizard();
    }

    // ------------------------------------------------------------ queries

    pub fn transcript(&self, agent: &str) -> Vec<Block> {
        self.transcripts
            .get(agent)
            .map(|t| t.blocks.clone())
            .unwrap_or_default()
    }

    /// First time an agent with a resumed session is viewed: load history.
    pub async fn ensure_transcript(&mut self, agent: &str) {
        if self
            .transcripts
            .get(agent)
            .is_none_or(|t| t.blocks.is_empty())
            && self.rows.iter().any(|r| r.name == agent && r.started)
            && let Ok(msgs) = self.reg.messages(agent).await
            && !msgs.is_empty()
        {
            self.transcripts
                .insert(agent.to_string(), Transcript::from_messages(&msgs));
        }
    }

    pub fn select(&mut self, agent: &str) {
        if let Some(r) = self.rows.iter_mut().find(|r| r.name == agent) {
            r.unread = false;
        }
        self.push(Push::Status {
            agents: self.rows.clone(),
        });
    }

    pub fn teams(&self) -> Result<Vec<TeamCard>> {
        let teams = TeamsFile::load_all()?;
        let loaded = crate::teams::loaded_team(&self.cwd);
        Ok(teams
            .teams
            .iter()
            .map(|t| team_card(t, loaded.as_deref()))
            .collect())
    }

    pub async fn abort(&mut self, agent: &str) -> Result<()> {
        self.reg.abort(agent).await?;
        self.retries.remove(agent);
        self.failed.remove(agent);
        if let Some(r) = self.rows.iter_mut().find(|r| r.name == agent) {
            r.running = false;
        }
        self.publish();
        Ok(())
    }

    // ------------------------------------------------------------ commands

    /// A line from the composer. Returns a message to show, if any.
    pub async fn command(&mut self, agent: &str, text: &str, steer: bool) -> Result<String> {
        let text = text.trim();
        if text.is_empty() {
            return Err(Error::Handoff("empty message".into()));
        }
        let reply: String = match command::parse(text) {
            Parsed::Help => command::help_text(),
            Parsed::Quit => {
                self.reg.shutdown().await;
                String::new()
            }
            Parsed::New => {
                self.reg.new_session(agent).await?;
                self.transcripts.insert(agent.to_string(), Transcript::new());
                if let Some(r) = self.rows.iter_mut().find(|r| r.name == agent) {
                    r.total_tokens = None;
                    r.cost_usd = None;
                    r.running = false;
                }
                format!("started a new session for {agent}")
            }
            Parsed::Reload => {
                let removed = self.reg.reload();
                self.sync_rows();
                self.push(Push::Reset);
                if removed.is_empty() {
                    "reloaded agent definitions".into()
                } else {
                    format!("reloaded; removed {}", removed.join(", "))
                }
            }
            Parsed::Agents => "agent definitions live in .agents/ (project) and ~/.config/pidoors/agents/ (global); edit, then /reload".into(),
            Parsed::Teams => {
                let teams = TeamsFile::load_all()?;
                teams
                    .teams
                    .iter()
                    .map(|t| {
                        format!(
                            "{}  —  {} ({} agents, led by {})",
                            t.id,
                            t.source.title,
                            1 + t.members.len(),
                            t.leader.name
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            Parsed::TeamLoad { id } => {
                let teams = TeamsFile::load_all()?;
                let team = teams
                    .get(&id)
                    .cloned()
                    .ok_or_else(|| Error::Teams(format!("no team named {id}")))?;
                let names = crate::teams::load_team(&self.cwd, &team)?;
                let _ = self.reg.reload();
                self.sync_rows();
                self.transcripts.clear();
                self.push(Push::Reset);
                if let Some(t) = self.reg.current_team() {
                    self.push(Push::Select {
                        agent: Team::agent_name(&t.leader),
                    });
                }
                format!("loaded team {id}: {}", names.join(", "))
            }
            Parsed::TeamOff => {
                let id = crate::teams::loaded_team(&self.cwd)
                    .ok_or_else(|| Error::Teams("no team loaded".into()))?;
                let removed = crate::teams::unload_team(&self.cwd, &id)?;
                let _ = self.reg.reload();
                self.sync_rows();
                self.transcripts.clear();
                self.push(Push::Reset);
                format!("removed team {id}: {}", removed.join(", "))
            }
            Parsed::Round { topic } => {
                let members = self.reg.convene(agent, &topic).await?;
                self.notice(agent, Level::Info, format!("→ round-table with {}: {topic}", members.join(", ")));
                for m in &members {
                    self.notice(m, Level::Info, format!("← round-table from {agent}: {topic}"));
                }
                self.set_running(&members, Some(agent));
                format!("round-table with {}", members.join(", "))
            }
            Parsed::Handoff { to, task } => {
                let (h, d) = self.reg.handoff(agent, &to, &task).await?;
                let queued = matches!(d, Disposition::Queued);
                self.notice(
                    &h.from,
                    Level::Info,
                    format!(
                        "→ handed to {} ({}/{MAX_HANDOFF_DEPTH}){}: {}",
                        h.to,
                        h.depth,
                        if queued { ", queued" } else { "" },
                        h.task
                    ),
                );
                self.notice(
                    &h.to,
                    Level::Info,
                    format!("← task from {} ({}/{MAX_HANDOFF_DEPTH}): {}", h.from, h.depth, h.task),
                );
                self.set_running(std::slice::from_ref(&h.to), Some(agent));
                format!("handed to {}", h.to)
            }
            Parsed::NewChat => {
                let c = self.new_chat().await;
                format!("new chat {} — {}", c.n, c.title_or_new())
            }
            Parsed::Chats => {
                let list = self.chats();
                if list.is_empty() {
                    "no chats".into()
                } else {
                    list.iter()
                        .map(|c| format!("{}{} {}", if c.current { "● " } else { "  " }, c.n, c.title_or_new()))
                        .collect::<Vec<_>>()
                        .join("\n")
                }
            }
            Parsed::ChatSwitch { id } => {
                let c = self.switch_chat(&id).await?;
                format!("chat {}: {}", c.n, c.title_or_new())
            }
            Parsed::Unknown(c) => format!("unknown command {c} — /help"),
            Parsed::Prompt => String::new(),
        };
        if !reply.is_empty() {
            self.publish();
            return Ok(reply);
        }
        self.send_prompt(agent, text, steer).await?;
        Ok(String::new())
    }

    async fn send_prompt(&mut self, agent: &str, text: &str, steer: bool) -> Result<()> {
        let sent = {
            let res = if steer {
                self.reg.steer(agent, text).await
            } else {
                self.reg.prompt(agent, text).await
            };
            match res {
                Ok(_) => self.reg.refresh_state(agent).await.map(|_| ()),
                Err(e) => Err(e),
            }
        };
        self.record_session(agent, Some(text));
        match sent {
            Ok(()) => {
                // Show the user's line now; pi echoes it and the transcript
                // merges the echo into this block.
                self.transcripts
                    .entry(agent.to_string())
                    .or_default()
                    .push(Block::User {
                        text: text.to_string(),
                    });
                if let Some(r) = self.rows.iter_mut().find(|r| r.name == agent) {
                    r.running = true;
                    r.started = true;
                    r.unread = false;
                }
                self.publish();
                Ok(())
            }
            Err(e) => {
                self.notice(agent, Level::Error, format!("pi: {e}"));
                Err(e)
            }
        }
    }

    pub async fn shutdown(&mut self) {
        self.reg.shutdown().await;
    }
}

fn team_card(t: &Team, loaded: Option<&str>) -> TeamCard {
    let person = |p: &crate::teams::Person| MemberCard {
        avatar: p.avatar.clone(),
        name: p.name.clone(),
        alias: p.alias.clone(),
        role: p.role.clone(),
        archetype: p.archetype.clone(),
        agent: Team::agent_name(p),
    };
    TeamCard {
        id: t.id.clone(),
        title: if t.source.title.is_empty() {
            t.id.replace('_', " ")
        } else {
            t.source.title.clone()
        },
        kind: t.source.kind.clone(),
        years: t.source.years.clone(),
        creators: t.source.creators.clone(),
        setting: t.setting.clone(),
        mission: t.mission.clone(),
        dynamics: t.team_dynamics.clone(),
        notes: t.agent_notes.clone(),
        leader: t.leader.name.clone(),
        leader_alias: t.leader.alias.clone(),
        leader_agent: Team::agent_name(&t.leader),
        leader_style: t.leader.leadership_style.clone(),
        leader_avatar: t.leader.avatar.clone(),
        members: t.members.iter().map(person).collect(),
        count: 1 + t.members.len(),
        loaded: loaded == Some(t.id.as_str()),
    }
}

fn chat_info(c: &Chat, all: &[Chat]) -> ChatInfo {
    let n = all
        .iter()
        .position(|o| o.id == c.id)
        .map(|p| p + 1)
        .unwrap_or(1);
    ChatInfo {
        id: c.id.clone(),
        n,
        title: c.title.clone(),
        date: crate::chat::fmt_date(c.created),
        team: c.team.clone(),
        agents: c.sessions.keys().cloned().collect(),
        current: false,
    }
}

impl ChatInfo {
    fn with_current(mut self, current: Option<&str>) -> Self {
        self.current = Some(self.id.as_str()) == current;
        self
    }
    /// Title, or a placeholder for a chat without messages yet.
    pub fn title_or_new(&self) -> String {
        if self.title.trim().is_empty() {
            "(new chat)".to_string()
        } else {
            self.title.clone()
        }
    }
}
