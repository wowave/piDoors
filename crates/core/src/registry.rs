//! The registry: every known agent and its (lazily started) pi process.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::{
    Error, Result,
    config::{self, AgentDef, LoadedAgent, Source},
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
}

impl Registry {
    /// Verify pi, load agent definitions. Does not start any process.
    pub async fn load(project_root: &Path) -> Result<Self> {
        let pi_version = check_pi_version().await?;
        let global = config::global_config_dir().join("agents");
        let loaded = config::load_agents(project_root, Some(&global));
        let agents = loaded.into_iter().map(Agent::new).collect();
        let (bus, _) = broadcast::channel(BUS_CAPACITY);
        let session_root = config::data_dir().join("sessions");
        std::fs::create_dir_all(&session_root)?;
        Ok(Self {
            project_root: project_root.to_path_buf(),
            session_root,
            agents,
            bus,
            pi_version,
        })
    }

    /// Construct from explicit definitions (tests, and the fake-pi harness).
    pub fn with_agents(project_root: &Path, agents: Vec<LoadedAgent>, pi_version: String) -> Self {
        let (bus, _) = broadcast::channel(BUS_CAPACITY);
        let mut agents: Vec<Agent> = agents.into_iter().map(Agent::new).collect();
        agents.sort_by(|a, b| a.def.name.cmp(&b.def.name));
        Self {
            project_root: project_root.to_path_buf(),
            session_root: std::env::temp_dir(),
            agents,
            bus,
            pi_version,
        }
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
        let session_dir = session_root.join(name);
        std::fs::create_dir_all(&session_dir)?;
        let args = pi_args(&agent.def, &project_root, &session_dir);
        let cwd = agent_cwd(&agent.def, &project_root);
        let stderr_log = crate::config::state_dir()
            .join("logs")
            .join(format!("{name}.log"));
        let client = RpcClient::spawn_opts(
            &crate::rpc::pi_binary(),
            name,
            &args,
            &cwd,
            &[],
            Some(&stderr_log),
        )
        .await?;
        let mut rx = client.events();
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
    /// pidors restarts. Removed agents are stopped. Returns removed names.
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
        removed
    }

    /// Stop every process.
    pub async fn shutdown(&mut self) {
        for a in &mut self.agents {
            if let Some(c) = a.client.take() {
                c.kill().await;
            }
            a.status.running = false;
            a.status.started = false;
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
