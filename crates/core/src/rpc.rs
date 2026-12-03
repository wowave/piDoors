//! Client for `pi --mode rpc`.
//!
//! Pi speaks JSONL over stdin/stdout: we write one command object per line and
//! read back `response` records (correlated by `id`) and session-event records
//! (delivered to an unbounded channel). This module is the only place that
//! knows the wire format; the rest of the crate works with typed values.
//!
//! Framing is strict: records are split on `\n` only (an optional `\r` is
//! stripped), because `\u{2028}`/`\u{2029}` are valid inside JSON strings.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::{broadcast, mpsc, oneshot},
    task::JoinHandle,
};

use crate::config::AgentDef;
use crate::error::{Error, Result};

/// Major pi version this orchestrator is built against. The RPC protocol is
/// stable within a major; a different major is refused at startup.
pub const SUPPORTED_PI_MAJOR: u32 = 1;

/// The pi binary to launch, overridable with `PIDOORS_PI`.
pub fn pi_binary() -> String {
    std::env::var("PIDOORS_PI").unwrap_or_else(|_| "pi".into())
}

/// Run `pi --version` and check the major version. Returns the full version string.
pub async fn check_pi_version() -> Result<String> {
    let bin = pi_binary();
    let out = Command::new(&bin)
        .arg("--version")
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::PiNotFound(bin.clone()),
            _ => Error::PiSpawn {
                command: format!("{bin} --version"),
                source: e,
            },
        })?;
    if !out.status.success() {
        return Err(Error::PiVersion {
            found: format!("exit status {}", out.status),
            expected_major: SUPPORTED_PI_MAJOR,
            command: format!("{bin} --version"),
        });
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let version = text.split_whitespace().next().unwrap_or("").to_string();
    let major = version
        .split('.')
        .next()
        .and_then(|m| m.parse::<u32>().ok());
    match major {
        Some(m) if m == SUPPORTED_PI_MAJOR => Ok(version),
        _ => Err(Error::PiVersion {
            found: if version.is_empty() {
                text.trim().into()
            } else {
                version
            },
            expected_major: SUPPORTED_PI_MAJOR,
            command: format!("{bin} --version"),
        }),
    }
}

/// Build the `pi` argument list for an agent.
///
/// Tool restrictions are enforced here via `--tools`, never by prompt.
pub fn pi_args(def: &AgentDef, _project_root: &Path, session_dir: &Path) -> Vec<String> {
    let mut args: Vec<String> = vec!["--mode".into(), "rpc".into()];
    if let Some(model) = &def.model {
        args.push("--model".into());
        args.push(model.clone());
    }
    if let Some(tools) = &def.tools {
        // An explicit allowlist would hide the extension-provided `delegate`
        // tool, so name it too when the agent may delegate.
        let mut list = tools.clone();
        if def.can_delegate {
            for tool in ["delegate", "convene"] {
                if !list.iter().any(|t| t == tool) {
                    list.push(tool.into());
                }
            }
        }
        args.push("--tools".into());
        args.push(list.join(","));
    }
    if !def.prompt.trim().is_empty() {
        args.push("--append-system-prompt".into());
        args.push(def.prompt.clone());
    }
    // `--session-dir` keeps each agent's history in its own directory.
    args.push("--session-dir".into());
    args.push(session_dir.display().to_string());
    args
}

/// Working directory for an agent process.
pub fn agent_cwd(def: &AgentDef, project_root: &Path) -> PathBuf {
    match &def.cwd {
        Some(c) if c.is_absolute() => c.clone(),
        Some(c) => project_root.join(c),
        None => project_root.to_path_buf(),
    }
}

/// One record from pi that is not a command response: a session event or an
/// extension-UI record. `kind` is the record's `type`; `value` is the whole object.
#[derive(Debug, Clone)]
pub struct RpcEvent {
    pub kind: String,
    pub value: Value,
}

impl RpcEvent {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.value.get(key)
    }
}

type Pending = HashMap<String, oneshot::Sender<Result<Value>>>;

/// A live `pi --mode rpc` process.
#[derive(Debug)]
pub struct RpcClient {
    writer: mpsc::UnboundedSender<String>,
    pending: Arc<Mutex<Pending>>,
    events: broadcast::Sender<RpcEvent>,
    child: Arc<Mutex<Option<Child>>>,
    next_id: Arc<Mutex<u64>>,
    reader: JoinHandle<()>,
    closed: Arc<AtomicBool>,
}

impl RpcClient {
    /// Spawn pi and start the reader task.
    pub async fn spawn(label: &str, args: &[String], cwd: &Path) -> Result<Self> {
        Self::spawn_with(&pi_binary(), label, args, cwd).await
    }

    /// Spawn an arbitrary binary speaking the pi RPC protocol. Used by tests
    /// with a fake pi.
    pub async fn spawn_with(bin: &str, label: &str, args: &[String], cwd: &Path) -> Result<Self> {
        Self::spawn_with_env(bin, label, args, cwd, &[]).await
    }

    /// `spawn_with` plus extra environment variables for the child.
    pub async fn spawn_with_env(
        bin: &str,
        label: &str,
        args: &[String],
        cwd: &Path,
        env: &[(&str, &str)],
    ) -> Result<Self> {
        Self::spawn_opts(bin, label, args, cwd, env, None).await
    }

    /// `spawn_with_env` plus a file that receives the child's stderr. The TUI
    /// uses this so pi diagnostics never land on the screen.
    pub async fn spawn_opts(
        bin: &str,
        label: &str,
        args: &[String],
        cwd: &Path,
        env: &[(&str, &str)],
        stderr_path: Option<&Path>,
    ) -> Result<Self> {
        let display = format!("{bin} {}", args.join(" "));
        let stderr = match stderr_path {
            Some(p) => {
                if let Some(dir) = p.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let f = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(p)
                    .map_err(|e| Error::PiSpawn {
                        command: format!("open log {}", p.display()),
                        source: e,
                    })?;
                Stdio::from(f)
            }
            None => Stdio::inherit(),
        };
        tracing::debug!(%label, ?args, ?env, "spawning pi");
        let mut command = Command::new(bin);
        command
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .kill_on_drop(true);
        for (k, v) in env {
            command.env(k, v);
        }
        let mut child = command.spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::PiNotFound(bin.to_string()),
            _ => Error::PiSpawn {
                command: display.clone(),
                source: e,
            },
        })?;

        let mut stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        // All writes go through one task so no caller ever holds a lock
        // across an `.await` (that deadlocks concurrent requests).
        let (writer, mut writer_rx) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(mut line) = writer_rx.recv().await {
                line.push('\n');
                if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
            let _ = stdin.shutdown().await;
        });
        let pending: Arc<Mutex<Pending>> = Arc::new(Mutex::new(HashMap::new()));
        let (tx, _rx) = broadcast::channel(4096);
        let tx_for_reader = tx.clone();

        let closed = Arc::new(AtomicBool::new(false));
        let closed_for_reader = closed.clone();
        let pending_for_reader = pending.clone();
        let label = label.to_string();
        let reader = tokio::spawn(async move {
            reader_task(
                label.to_string(),
                BufReader::new(stdout),
                pending_for_reader.clone(),
                tx_for_reader,
            )
            .await;
            closed_for_reader.store(true, Ordering::Release);
            for (_, s) in pending_for_reader.lock().unwrap().drain() {
                let _ = s.send(Err(not_running()));
            }
        });

        Ok(Self {
            writer,
            pending,
            events: tx,
            child: Arc::new(Mutex::new(Some(child))),
            next_id: Arc::new(Mutex::new(0)),
            reader,
            closed,
        })
    }

    /// Send a record that expects no response (extension-UI answers).
    pub async fn notify(&self, value: Value) -> Result<()> {
        let line = serde_json::to_string(&value)?;
        if self.writer.send(line).is_err() {
            return Err(not_running());
        }
        Ok(())
    }

    /// Subscribe to events. Every subscriber sees every event from the moment
    /// it subscribes; subscribe before sending a command whose events you
    /// want to observe.
    pub fn events(&self) -> broadcast::Receiver<RpcEvent> {
        self.events.subscribe()
    }

    /// Send a command and await its response data.
    pub async fn request(&self, command: &str, params: Value) -> Result<Value> {
        if self.closed.load(Ordering::Acquire) {
            return Err(not_running());
        }
        let id = {
            let mut n = self.next_id.lock().unwrap();
            *n += 1;
            format!("req-{n}")
        };
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id.clone(), tx);

        let mut obj = params;
        if !obj.is_object() {
            obj = json!({});
        }
        let obj = obj.as_object_mut().unwrap();
        obj.insert("id".into(), json!(id));
        obj.insert("type".into(), json!(command));

        let line = serde_json::to_string(&obj)?;
        if self.writer.send(line).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err(not_running());
        }

        match rx.await {
            Ok(r) => r,
            // The reader dropped our sender without answering: pi is gone.
            Err(_) => Err(not_running()),
        }
    }

    /// Whether the underlying process is still running.
    pub fn is_alive(&self) -> bool {
        matches!(
            self.child.lock().unwrap().as_mut().map(|c| c.try_wait()),
            Some(Ok(None))
        )
    }

    /// Kill the process and wait for the reader task to drain and finish.
    pub async fn kill(self) {
        let mut child = self.child.lock().unwrap().take();
        if let Some(c) = &mut child {
            let _ = c.kill().await;
            let _ = c.wait().await;
        }
        let _ = self.reader.await;
    }
}

async fn reader_task(
    label: String,
    stdout: BufReader<tokio::process::ChildStdout>,
    pending: Arc<Mutex<Pending>>,
    tx: broadcast::Sender<RpcEvent>,
) {
    let mut lines = stdout.split(b'\n');
    loop {
        let line = match lines.next_segment().await {
            Ok(Some(l)) => bytes_to_string(l),
            Ok(None) => break,
            Err(e) => {
                tracing::error!("[{label}] pi stdout read error: {e}");
                break;
            }
        };
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let value: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("[{label}] non-JSON line from pi: {e}");
                continue;
            }
        };
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if kind == "response" {
            let id = value
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let sender = pending.lock().unwrap().remove(&id);
            let result = if value.get("success").and_then(Value::as_bool) == Some(true) {
                match value.get("data") {
                    Some(d) => Ok(d.clone()),
                    None => Err(Error::RpcMissingData {
                        command: id.clone(),
                    }),
                }
            } else {
                let message = value
                    .get("error")
                    .map(|e| match e {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_else(|| "unknown error".into());
                Err(Error::Rpc {
                    command: id.clone(),
                    message,
                })
            };
            if let Some(s) = sender
                && s.send(result).is_err()
            {
                tracing::debug!("[{label}] response for {id} had no waiter");
            }
            continue;
        }
        // No subscribers is fine (Lagged/Empty on send); keep draining so pi
        // never blocks on a full pipe.
        let _ = tx.send(RpcEvent { kind, value });
    }
}

fn not_running() -> Error {
    Error::PiExited {
        agent: String::new(),
        status: "exited".into(),
    }
}

fn bytes_to_string(b: Vec<u8>) -> String {
    String::from_utf8_lossy(&b).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_enforce_tools_and_session_dir() {
        let def: AgentDef =
            toml::from_str("name='reviewer'\nprompt='review'\ntools=['read','grep']\ncwd='sub'\n")
                .unwrap();
        let root = Path::new("/proj");
        let args = pi_args(&def, root, Path::new("/sess"));
        assert_eq!(args[0..2], ["--mode", "rpc"]);
        let t = args.iter().position(|a| a == "--tools").unwrap();
        assert_eq!(args[t + 1], "read,grep");
        assert!(!args.contains(&"--model".to_string()));
        assert!(args.contains(&"--session-dir".to_string()));
        assert_eq!(agent_cwd(&def, root), PathBuf::from("/proj/sub"));
    }

    #[test]
    fn builtins_map_to_flags() {
        let reviewer = crate::config::builtin_agents().remove(1);
        let args = pi_args(&reviewer, Path::new("."), Path::new("/s"));
        assert!(args.contains(&"read,grep,find,ls,mcp__*".to_string()));
        // can_delegate adds the extension tool to an explicit allowlist.
        let mut d = reviewer.clone();
        d.can_delegate = true;
        let a = pi_args(&d, Path::new("."), Path::new("/s"));
        assert!(a.contains(&"read,grep,find,ls,mcp__*,delegate,convene".to_string()));
    }
}
