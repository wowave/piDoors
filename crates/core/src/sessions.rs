//! Where pi session files live and how to pick the right one.
//!
//! Every agent has its own directory under `~/.local/share/pidoors/sessions/
//! <agent>/`. A session belongs to the project whose working directory is
//! recorded in its header line, so the same agent can have separate histories
//! in different projects.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use serde_json::Value;

pub fn root() -> PathBuf {
    crate::config::data_dir().join("sessions")
}

pub fn agent_dir(agent: &str) -> PathBuf {
    root().join(agent)
}

/// True when the session file at `path` was created in `project_root`.
pub fn belongs_to_project(path: &Path, project_root: &Path) -> bool {
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let mut first = String::new();
    if std::io::BufRead::read_line(&mut std::io::BufReader::new(file), &mut first).is_err()
        || first.is_empty()
    {
        return false;
    }
    let Ok(v) = serde_json::from_str::<Value>(&first) else {
        return false;
    };
    let cwd = v.get("cwd").and_then(Value::as_str).map(PathBuf::from);
    same_dir(cwd.as_deref(), Some(project_root))
}

/// Newest session of `agent` that belongs to `project_root`.
pub fn newest_for(agent: &str, project_root: &Path) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in fs::read_dir(agent_dir(agent)).ok()?.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "jsonl") || !belongs_to_project(&path, project_root)
        {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|m| m.modified()) else {
            continue;
        };
        if best.as_ref().is_none_or(|(t, _)| modified > *t) {
            best = Some((modified, path));
        }
    }
    best.map(|(_, p)| p)
}

/// Every agent's newest session for the project, as it was before chats
/// existed. None when the project has no sessions at all.
pub fn all_for_project(project_root: &Path) -> Option<BTreeMap<String, PathBuf>> {
    let mut out = BTreeMap::new();
    for entry in fs::read_dir(root()).ok()?.flatten() {
        let name = entry.file_name();
        let Some(agent) = name.to_str() else { continue };
        if let Some(p) = newest_for(agent, project_root) {
            out.insert(agent.to_string(), p);
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Compare two directories by canonical path, falling back to lexical equality.
pub fn same_dir(a: Option<&Path>, b: Option<&Path>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            let ca = fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
            let cb = fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
            ca == cb
        }
        (None, None) => true,
        _ => false,
    }
}
