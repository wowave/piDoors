//! Milestone 1 front-end: a plain CLI that proves the core — spawn one agent,
//! send a prompt, stream its events to stdout. The TUI (M2) replaces this as
//! the default command; these stay as debugging aids.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use pidoors_core::{Registry, registry::AgentEvent};
use serde_json::Value;

#[derive(Debug, Clone)]
enum Cmd {
    Tui,
    Agents,
    Send {
        agent: String,
        message: String,
        no_stream: bool,
    },
    Steer {
        agent: String,
        message: String,
    },
    Abort {
        agent: String,
    },
    State {
        agent: String,
    },
    Messages {
        agent: String,
    },
    TeamList,
    TeamLoad {
        id: String,
    },
    /// `--team <id>`: load the team, then start the TUI.
    TeamLoadThenTui {
        id: String,
    },
    TeamOff,
    /// `pidoors team avatars [id]`: find real portrait photos for a team.
    TeamAvatars {
        id: Option<String>,
    },
    /// `pidoors team recrop`: re-crop every stored original with the current algorithm.
    TeamRecrop,
    Gui {
        port: u16,
        open: bool,
        lan: bool,
    },
}

fn usage() -> &'static str {
    "piDoors — multi-agent orchestration on top of pi

USAGE:
    pidoors                              Start the TUI (default)
    pidoors tui                          Same as above
    pidoors gui [--port N] [--no-open]  Web GUI in your browser (default port 7373)
    pidoors gui --lan                    Also reachable from your phone on the same
                                         network, behind a password (printed at start,
                                         or set PIDOORS_PASSWORD)
    pidoors agents                       List agents and their definitions
    pidoors send <agent> <message>       Prompt an agent and stream its run
    pidoors steer <agent> <message>      Steer a running agent
    pidoors abort <agent>                Abort an agent's run
    pidoors state <agent>                Print the agent's pi state as JSON
    pidoors messages <agent>             Print the agent's transcript as JSON

TEAMS:
    pidoors team list                   List preset teams (fictional_teams.yaml)
    pidoors team load <id>              Write a team's agents into ./.agents/
    pidoors team off                    Remove the loaded team's agents
    pidoors team avatars [id]           Find portrait photos for a team's characters (web)
    pidoors team recrop                 Re-crop stored photos with the current algorithm
    pidoors --team <id>                 Start the TUI with a team preloaded

OPTIONS:
    -C, --cwd <dir>     Project root (default: current directory)
    --no-stream         (send) return after the prompt is accepted
    -h, --help          This help"
}

fn parse(args: &[String]) -> Result<(PathBuf, Cmd)> {
    let mut cwd = std::env::current_dir()?;
    let mut rest: Vec<String> = Vec::new();
    let mut no_stream = false;
    let mut team: Option<String> = None;
    let mut port: u16 = 7373;
    let mut open = true;
    let mut lan = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--port" => port = it.next().context("--port needs a number")?.parse()?,
            "--no-open" => open = false,
            "--lan" => lan = true,
            "--team" => team = Some(it.next().context("--team needs an id")?.clone()),
            "-C" | "--cwd" => {
                cwd = PathBuf::from(it.next().context("--cwd needs a value")?);
            }
            "--no-stream" => no_stream = true,
            "-h" | "--help" => {
                println!("{}", usage());
                std::process::exit(0);
            }
            _ => rest.push(a.clone()),
        }
    }
    let cmd = match rest.as_slice() {
        [] if team.is_some() => Cmd::TeamLoadThenTui {
            id: team.clone().expect("checked"),
        },
        [c] if c == "team" => Cmd::TeamList,
        [c, sub] if c == "team" && (sub == "list" || sub == "ls") => Cmd::TeamList,
        [c, sub] if c == "team" && (sub == "off" || sub == "none") => Cmd::TeamOff,
        [c, sub] if c == "team" && sub == "avatars" => Cmd::TeamAvatars { id: None },
        [c, sub, id] if c == "team" && sub == "avatars" => Cmd::TeamAvatars {
            id: Some(id.clone()),
        },
        [c, sub] if c == "team" && sub == "recrop" => Cmd::TeamRecrop,
        [c, sub, id] if c == "team" && sub == "load" => Cmd::TeamLoad { id: id.clone() },
        [c, id] if c == "team" => Cmd::TeamLoad { id: id.clone() },
        [c] if c == "gui" => Cmd::Gui { port, open, lan },
        [] => Cmd::Tui,
        [c] if c == "tui" => Cmd::Tui,
        [c] if c == "agents" => Cmd::Agents,
        [c, agent, message] if c == "send" || c == "steer" => {
            if c == "send" {
                Cmd::Send {
                    agent: agent.clone(),
                    message: message.clone(),
                    no_stream,
                }
            } else {
                Cmd::Steer {
                    agent: agent.clone(),
                    message: message.clone(),
                }
            }
        }
        [c, agent] if c == "abort" => Cmd::Abort {
            agent: agent.clone(),
        },
        [c, agent] if c == "state" => Cmd::State {
            agent: agent.clone(),
        },
        [c, agent] if c == "messages" => Cmd::Messages {
            agent: agent.clone(),
        },
        _ => bail!("unknown command\n\n{}", usage()),
    };
    if !cwd.is_dir() {
        bail!("project root {} is not a directory", cwd.display());
    }
    if team.is_some() && !matches!(cmd, Cmd::TeamLoadThenTui { .. }) {
        bail!("--team cannot be combined with a subcommand; use `pidoors team load <id>`");
    }
    Ok((cwd, cmd))
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (cwd, cmd) = parse(&args)?;
    if let Cmd::TeamLoadThenTui { id } = &cmd
        && let Err(e) = load_team(&cwd, id)
    {
        eprintln!("pidoors --team {id}: {e}");
        std::process::exit(1);
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    if let Cmd::Gui { port, open, lan } = cmd {
        // A GUI: logs go to a file, not the terminal the server was started from.
        let log_dir = pidoors_core::config::state_dir().join("logs");
        let _ = std::fs::create_dir_all(&log_dir);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_dir.join("pidoors.log"))
            .expect("open pidoors.log");
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
            )
            .with_writer(move || file.try_clone().expect("clone log"))
            .init();
        return rt.block_on(pidoors_web::run(
            cwd,
            pidoors_web::Options { port, open, lan },
        ));
    }
    if matches!(cmd, Cmd::Tui | Cmd::TeamLoadThenTui { .. }) {
        // The TUI owns the terminal: logs go to a file, never stderr.
        let log_dir = pidoors_core::config::state_dir().join("logs");
        let _ = std::fs::create_dir_all(&log_dir);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_dir.join("pidoors.log"))
            .expect("open pidoors.log");
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
            )
            .with_writer(move || file.try_clone().expect("clone log"))
            .init();
        return rt.block_on(pidoors_tui::run::run(cwd));
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .init();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run(cwd, cmd))
}

async fn run(cwd: PathBuf, cmd: Cmd) -> Result<()> {
    let mut reg = Registry::load(&cwd).await.context("loading agents")?;
    let result = match cmd {
        Cmd::Tui | Cmd::TeamLoadThenTui { .. } | Cmd::Gui { .. } => unreachable!(),
        Cmd::TeamList => {
            println!("pi {}", reg.pi_version());
            let teams = pidoors_core::TeamsFile::load_all()?;
            let loaded = pidoors_core::teams::loaded_team(&cwd);
            for t in &teams.teams {
                let mark = if loaded.as_deref() == Some(t.id.as_str()) {
                    " ● loaded"
                } else {
                    ""
                };
                println!(
                    "{:<22} {:<44} {} agents, led by {}{mark}",
                    t.id,
                    if t.source.title.is_empty() {
                        t.id.replace('_', " ")
                    } else {
                        t.source.title.clone()
                    },
                    1 + t.members.len(),
                    t.leader.name
                );
            }
            println!("\npidoors team load <id>  ·  pidoors team off  ·  /team inside the TUI");
            Ok(())
        }
        Cmd::TeamLoad { id } => {
            let names = load_team(&cwd, &id)?;
            println!("loaded team {id}: {}", names.join(", "));
            Ok(())
        }
        Cmd::TeamRecrop => {
            let (done, failed) = pidoors_core::avatars::recrop_all();
            println!("re-cropped {done} avatars");
            for f in failed {
                eprintln!("  {f}");
            }
            Ok(())
        }
        Cmd::TeamAvatars { id } => {
            let mut engine = pidoors_core::Engine::load(&cwd).await?;
            engine.avatars_start(id).await?;
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                match engine.avatars() {
                    pidoors_core::engine::AvatarsJob::Done { found, failed, .. } => {
                        println!("found {found} photos");
                        for f in failed {
                            eprintln!("  {f}");
                        }
                        break;
                    }
                    pidoors_core::engine::AvatarsJob::Failed { message } => {
                        anyhow::bail!("{message}")
                    }
                    pidoors_core::engine::AvatarsJob::Downloading { done, total, .. } => {
                        eprint!("\rdownloading {done}/{total}…")
                    }
                    _ => eprint!("\rsearching…"),
                }
            }
            engine.shutdown().await;
            Ok(())
        }
        Cmd::TeamOff => {
            let Some(id) = pidoors_core::teams::loaded_team(&cwd) else {
                println!("no team loaded in {}", cwd.display());
                return Ok(());
            };
            let removed = pidoors_core::teams::unload_team(&cwd, &id)?;
            println!("removed team {id}: {}", removed.join(", "));
            Ok(())
        }
        Cmd::Agents => {
            println!("pi {}", reg.pi_version());
            for a in reg.agents() {
                let tools = a
                    .def
                    .tools
                    .as_ref()
                    .map(|t| t.join(","))
                    .unwrap_or_else(|| "all".into());
                println!(
                    "{:<10} {:<8} model={:<24} tools={} delegate={}",
                    a.def.name,
                    format!("{:?}", a.source).to_lowercase(),
                    a.def.model.as_deref().unwrap_or("default"),
                    tools,
                    a.def.can_delegate
                );
            }
            Ok(())
        }
        Cmd::Send {
            agent,
            message,
            no_stream,
        } => {
            let d = reg.prompt(&agent, &message).await?;
            eprintln!("→ {agent}: {d:?}");
            if no_stream {
                return Ok(());
            }
            stream_until_settled(&mut reg, &agent).await
        }
        Cmd::Steer { agent, message } => {
            let d = reg.steer(&agent, &message).await?;
            eprintln!("→ {agent}: {d:?}");
            stream_until_settled(&mut reg, &agent).await
        }
        Cmd::Abort { agent } => {
            reg.abort(&agent).await?;
            eprintln!("aborted {agent}");
            Ok(())
        }
        Cmd::State { agent } => {
            let state = reg.refresh_state(&agent).await?;
            println!("{}", serde_json::to_string_pretty(&state)?);
            Ok(())
        }
        Cmd::Messages { agent } => {
            let msgs = reg.messages(&agent).await?;
            println!("{}", serde_json::to_string_pretty(&msgs)?);
            Ok(())
        }
    };
    reg.shutdown().await;
    result
}

/// Load a preset team into `cwd` and return the agent names written.
fn load_team(cwd: &std::path::Path, id: &str) -> Result<Vec<String>> {
    let teams = pidoors_core::TeamsFile::load_all()?;
    let team = teams
        .get(id)
        .cloned()
        .with_context(|| format!("no team named {id}; see `pidoors team list`"))?;
    Ok(pidoors_core::teams::load_team(cwd, &team)?)
}

/// Print events for `agent` until pi reports it has settled.
async fn stream_until_settled(reg: &mut Registry, agent: &str) -> Result<()> {
    let mut rx = reg.events();
    let mut in_run = false;
    loop {
        let ev = rx
            .recv()
            .await
            .map_err(|e| anyhow::anyhow!("event bus: {e}"))?;
        if ev.agent != agent {
            continue;
        }
        reg.observe(&ev);
        render(&ev);
        match ev.event.kind.as_str() {
            "agent_start" => in_run = true,
            "agent_settled" if in_run => return Ok(()),
            _ => {}
        }
    }
}

fn render(ev: &AgentEvent) {
    let v = &ev.event.value;
    match ev.event.kind.as_str() {
        "message_start" => {
            let role = v
                .pointer("/message/role")
                .and_then(Value::as_str)
                .unwrap_or("");
            if role == "assistant" {
                println!();
            }
        }
        "message_update" => {
            if let Some(d) = v
                .pointer("/assistantMessageEvent/delta")
                .and_then(Value::as_str)
            {
                print!("{d}");
                use std::io::Write;
                let _ = std::io::stdout().flush();
            }
        }
        "tool_execution_start" => {
            let name = v.get("toolName").and_then(Value::as_str).unwrap_or("?");
            let args = v.get("args").map(summarise_args).unwrap_or_default();
            println!("\n  ⏳ {name} {args}");
        }
        "tool_execution_end" => {
            let name = v.get("toolName").and_then(Value::as_str).unwrap_or("?");
            let ms = v.get("durationMs").and_then(Value::as_u64).unwrap_or(0);
            let err = v.get("isError").and_then(Value::as_bool).unwrap_or(false);
            let status = if err { "error" } else { "ok" };
            println!(
                "  {} {name} — {status}, {ms} ms",
                if err { "❌" } else { "✅" }
            );
        }
        "message_end" => {
            let role = v
                .pointer("/message/role")
                .and_then(Value::as_str)
                .unwrap_or("");
            if role == "assistant" {
                println!();
            }
        }
        "auto_retry_start" => {
            let attempt = v.get("attempt").and_then(Value::as_u64).unwrap_or(0);
            let msg = v.get("errorMessage").and_then(Value::as_str).unwrap_or("");
            eprintln!("  (retry #{attempt}: {msg})");
        }
        "extension_error" => {
            eprintln!(
                "  (extension error: {})",
                v.get("error").map(|v| v.to_string()).unwrap_or_default()
            );
        }
        _ => {}
    }
}

fn summarise_args(args: &Value) -> String {
    match args {
        Value::String(s) => format!("{:?}", truncate(s, 80)),
        Value::Object(o) => {
            let mut parts: Vec<String> = o
                .iter()
                .filter_map(|(k, v)| match v {
                    Value::String(s) => Some(format!("{k}={:?}", truncate(s, 60))),
                    Value::Number(n) => Some(format!("{k}={n}")),
                    Value::Bool(b) => Some(format!("{k}={b}")),
                    _ => None,
                })
                .collect();
            parts.truncate(3);
            parts.join(" ")
        }
        other => truncate(&other.to_string(), 80).to_string(),
    }
}

fn truncate(s: &str, n: usize) -> &str {
    if s.chars().count() <= n {
        s
    } else {
        let end = s.char_indices().nth(n).map(|(i, _)| i).unwrap_or(s.len());
        &s[..end]
    }
}
