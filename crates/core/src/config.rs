//! Agent definitions.
//!
//! An agent is a TOML file. Global definitions live in
//! `~/.config/pidoors/agents/*.toml`; a project may add or override them in
//! `./.agents/*.toml` relative to the project root. A project definition
//! replaces a global one with the same `name`.

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::Deserialize;

use crate::error::{Error, Result};

/// Maximum depth of a hand-off chain (A → B → C).
pub const MAX_HANDOFF_DEPTH: u32 = 3;

/// A single agent definition, parsed from TOML.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentDef {
    /// Unique name, used for the list pane, `/to`, and file overrides.
    pub name: String,
    /// System prompt for the agent.
    pub prompt: String,
    /// Optional model as `provider/id` or a pattern; omit for the user's default.
    #[serde(default)]
    pub model: Option<String>,
    /// Optional tool allowlist. `None` means every tool pi would normally load.
    /// Restrictions are always enforced through pi's `--tools` flag, never by prompt.
    #[serde(default)]
    pub tools: Option<Vec<String>>,
    /// Working directory. Defaults to the project root.
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    /// Whether the agent may hand work to other agents. Off by default.
    #[serde(default)]
    pub can_delegate: bool,
    /// Reserved for isolated worktrees (see ROADMAP.md). Parsed, not yet acted on.
    #[serde(default)]
    pub isolated: bool,
    /// Not shown in agent lists; used by pidoors itself (the team wizard's scout).
    #[serde(default)]
    pub hidden: bool,
    /// Avatar: an emoji shown next to the agent (teams set one per character).
    #[serde(default)]
    pub avatar: Option<String>,
    /// Avatar photo: a 128×128 PNG, relative to `~/.config/pidoors/teams/`.
    #[serde(default)]
    pub avatar_image: Option<String>,
}

/// Where a definition came from; project scope wins over global.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Builtin,
    Global,
    Project,
}

/// A definition plus where it was loaded from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedAgent {
    pub def: AgentDef,
    pub source: Source,
    pub path: Option<PathBuf>,
}

/// Built-in definitions that every project gets: a general `worker` and a
/// read-only `reviewer`.
pub fn builtin_agents() -> Vec<AgentDef> {
    vec![
        AgentDef {
            name: "worker".into(),
            prompt: "You are a general-purpose coding agent working inside a \
                     multi-agent team. Do the task thoroughly, verify your work \
                     (run tests or builds where relevant), and end with a short \
                     summary of what changed."
                .into(),
            model: None,
            tools: None,
            cwd: None,
            can_delegate: true,
            isolated: false,
            hidden: false,
            avatar: Some("🛠️".into()),
            avatar_image: None,
        },
        AgentDef {
            name: "reviewer".into(),
            prompt: "You are a code reviewer. You cannot edit files or run \
                     commands; inspect the code and report concrete problems \
                     with file and line references, ordered by severity. If \
                     there is nothing significant, say so plainly."
                .into(),
            model: None,
            // Read-only and shell-less, but web search and other MCP tools
            // (e.g. the Keenable server) stay available.
            tools: Some(
                ["read", "grep", "find", "ls", "mcp__*"]
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
            ),
            cwd: None,
            can_delegate: false,
            isolated: false,
            hidden: false,
            avatar: Some("📋".into()),
            avatar_image: None,
        },
        AgentDef {
            name: "scout".into(),
            prompt: "You are a researcher. You find facts on the web and report them \
                     precisely and compactly. When asked for JSON, output exactly one \
                     JSON object in a ```json fenced block and nothing else after it."
                .into(),
            model: None,
            tools: Some(
                ["read", "grep", "find", "ls", "mcp__*"]
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
            ),
            cwd: None,
            can_delegate: false,
            isolated: false,
            hidden: true,
            avatar: Some("🔍".into()),
            avatar_image: None,
        },
    ]
}

/// Parse one agent file.
pub fn parse_agent_file(path: &Path) -> Result<AgentDef> {
    let text = fs::read_to_string(path).map_err(|e| Error::AgentDefinition {
        path: path.display().to_string(),
        message: e.to_string(),
    })?;
    let def: AgentDef = toml::from_str(&text).map_err(|e| Error::AgentDefinition {
        path: path.display().to_string(),
        message: e.to_string(),
    })?;
    validate(&def, path)?;
    Ok(def)
}

fn validate(def: &AgentDef, path: &Path) -> Result<()> {
    let bad = |msg: &str| Error::AgentDefinition {
        path: path.display().to_string(),
        message: msg.to_string(),
    };
    let name_ok = !def.name.is_empty()
        && def.name.len() <= 64
        && def
            .name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !def.name.starts_with('-')
        && !def.name.ends_with('-')
        && !def.name.contains("--");
    if !name_ok {
        return Err(bad(
            "`name` must be 1-64 chars of lowercase letters, digits and single hyphens",
        ));
    }
    if def.prompt.trim().is_empty() {
        return Err(bad("`prompt` must not be empty"));
    }
    Ok(())
}

/// Every `*.toml` in a directory, sorted by file name for stable ordering.
fn agent_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .collect();
    files.sort();
    files
}

/// Load all definitions: builtins, then global, then project. Later sources
/// replace earlier ones with the same name. A broken file is skipped with a
/// warning so one typo cannot take the whole team down.
pub fn load_agents(project_root: &Path, global_dir: Option<&Path>) -> Vec<LoadedAgent> {
    let mut by_name: Vec<(String, LoadedAgent)> = Vec::new();
    let mut upsert = |la: LoadedAgent| {
        match by_name.iter_mut().find(|(n, _)| *n == la.def.name) {
            Some((_, slot)) => *slot = la,
            None => by_name.push((la.def.name.clone(), la)),
        };
    };

    for def in builtin_agents() {
        upsert(LoadedAgent {
            def,
            source: Source::Builtin,
            path: None,
        });
    }
    // (With a preset team loaded the generic worker/reviewer step aside
    // below; the internal scout stays.)

    let project_dir = project_root.join(".agents");
    let dirs = [
        (Source::Global, global_dir),
        (Source::Project, Some(&project_dir)),
    ];
    for (source, dir) in dirs.into_iter().filter_map(|(s, d)| d.map(|d| (s, d))) {
        for path in agent_files(dir) {
            match parse_agent_file(&path) {
                Ok(def) => upsert(LoadedAgent {
                    def,
                    source,
                    path: Some(path),
                }),
                Err(e) => tracing::warn!("{e}"),
            }
        }
    }

    // Generic agents step aside while a team is loaded — including global
    // overrides of worker/reviewer. A project-level definition keeps its place.
    if crate::teams::loaded_team(project_root).is_some() {
        by_name.retain(|(name, la)| {
            !(matches!(name.as_str(), "worker" | "reviewer")
                && !matches!(la.source, Source::Project))
        });
    }
    by_name.sort_by(|a, b| a.0.cmp(&b.0));
    by_name.into_iter().map(|(_, la)| la).collect()
}

/// Move data from the earlier `pidors` name to `pidoors`, once. Idempotent;
/// never overwrites an existing `pidoors` directory (merges nothing — if both
/// exist, the old one is left alone). Also drops the old delegate extension.
pub fn migrate_legacy_name() {
    for (old, new) in [
        (
            home_dir().join(".config").join("pidors"),
            home_dir().join(".config").join("pidoors"),
        ),
        (
            home_dir().join(".local").join("share").join("pidors"),
            home_dir().join(".local").join("share").join("pidoors"),
        ),
        (
            home_dir().join(".local").join("state").join("pidors"),
            home_dir().join(".local").join("state").join("pidoors"),
        ),
    ] {
        if old.is_dir() && !new.exists() {
            if let Err(e) = std::fs::rename(&old, &new) {
                tracing::warn!("could not move {} to {}: {e}", old.display(), new.display());
            } else {
                tracing::info!("moved {} → {}", old.display(), new.display());
            }
        }
    }
    let old_ext = home_pi_dir()
        .join("agent")
        .join("extensions")
        .join("pidors-delegate");
    if old_ext.is_dir() {
        let _ = std::fs::remove_dir_all(old_ext);
    }
}

/// `~/.config/pidoors` (or `$XDG_CONFIG_HOME/pidoors`).
pub fn global_config_dir() -> PathBuf {
    if let Some(x) = std::env::var_os("XDG_CONFIG_HOME")
        && !x.is_empty()
    {
        return PathBuf::from(x).join("pidoors");
    }
    home_dir().join(".config").join("pidoors")
}

/// `~/.local/state/pidoors` (or `$XDG_STATE_HOME/pidoors`).
pub fn state_dir() -> PathBuf {
    if let Some(x) = std::env::var_os("XDG_STATE_HOME")
        && !x.is_empty()
    {
        return PathBuf::from(x).join("pidoors");
    }
    home_dir().join(".local").join("state").join("pidoors")
}

/// `~/.local/share/pidoors` (or `$XDG_DATA_HOME/pidoors`).
pub fn data_dir() -> PathBuf {
    if let Some(x) = std::env::var_os("XDG_DATA_HOME")
        && !x.is_empty()
    {
        return PathBuf::from(x).join("pidoors");
    }
    home_dir().join(".local").join("share").join("pidoors")
}

pub fn home_pi_dir() -> PathBuf {
    home_dir().join(".pi")
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pidoors-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn parses_full_definition() {
        let def: AgentDef = toml::from_str(
            r#"
            name = "scout"
            prompt = "Look around"
            model = "openai/gpt-4o"
            tools = ["read", "grep"]
            cwd = "/tmp"
            can_delegate = true
            "#,
        )
        .unwrap();
        assert_eq!(def.name, "scout");
        assert_eq!(
            def.tools.as_deref(),
            Some(&["read".to_string(), "grep".to_string()][..])
        );
        assert!(def.can_delegate);
        assert!(!def.isolated);
    }

    #[test]
    fn rejects_bad_name_and_empty_prompt() {
        let dir = tmp("validate");
        let write = |name: &str, body: &str| {
            let p = dir.join(name);
            fs::write(&p, body).unwrap();
            p
        };
        let bad_name = write("a.toml", "name = 'Bad Name'\nprompt = 'x'");
        let empty = write("b.toml", "name = 'ok'\nprompt = '   '");
        let unknown = write("c.toml", "name = 'ok'\nprompt = 'x'\ncolour = 'red'");
        assert!(parse_agent_file(&bad_name).is_err());
        assert!(parse_agent_file(&empty).is_err());
        assert!(parse_agent_file(&unknown).is_err());
        let hidden: AgentDef = toml::from_str("name='x'\nprompt='p'\nhidden=true\n").unwrap();
        assert!(hidden.hidden);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_overrides_global_and_builtin() {
        let project = tmp("project");
        let global = tmp("global");
        fs::create_dir_all(project.join(".agents")).unwrap();
        fs::create_dir_all(&global).unwrap();
        fs::write(
            global.join("a.toml"),
            "name = 'worker'\nprompt = 'global worker'\n",
        )
        .unwrap();
        fs::write(
            global.join("b.toml"),
            "name = 'extra'\nprompt = 'global only'\n",
        )
        .unwrap();
        fs::write(
            project.join(".agents").join("p.toml"),
            "name = 'worker'\nprompt = 'project worker'\n",
        )
        .unwrap();

        let agents = load_agents(&project, Some(&global));
        let names: Vec<_> = agents.iter().map(|a| a.def.name.as_str()).collect();
        assert_eq!(names, ["extra", "reviewer", "scout", "worker"]);
        let worker = agents.iter().find(|a| a.def.name == "worker").unwrap();
        assert_eq!(worker.def.prompt, "project worker");
        assert_eq!(worker.source, Source::Project);
        let _ = fs::remove_dir_all(&project);
        let _ = fs::remove_dir_all(&global);
    }

    #[test]
    fn broken_file_is_skipped() {
        let project = tmp("broken");
        fs::create_dir_all(project.join(".agents")).unwrap();
        fs::write(project.join(".agents").join("x.toml"), "this is not toml =").unwrap();
        let agents = load_agents(&project, None);
        assert_eq!(agents.len(), 3);
        let _ = fs::remove_dir_all(&project);
    }
}
