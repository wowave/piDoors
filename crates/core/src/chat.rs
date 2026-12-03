//! Chats: a named conversation for a project, one pi session per agent,
//! created together and tied to the team that was loaded.
//!
//! Manifests live in `~/.local/share/pidoors/chats/<project-key>/<id>.json`.
//! The registry starts agents with the session recorded for them in the
//! active chat (and fresh if the chat has none for that agent yet), so
//! switching chats switches every agent at once.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Chat {
    pub id: String,
    /// First user message, or "Chat N" until then.
    pub title: String,
    /// Creation time, milliseconds since the epoch.
    pub created: u64,
    /// Team loaded when the chat was created, if any.
    #[serde(default)]
    pub team: Option<String>,
    /// Session file per agent, recorded after the agent's first message.
    #[serde(default)]
    pub sessions: BTreeMap<String, PathBuf>,
}

impl Chat {
    pub fn new(team: Option<String>) -> Self {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let created = now_ms();
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self {
            id: format!("{created}-{seq:x}"),
            title: String::new(),
            created,
            team,
            sessions: BTreeMap::new(),
        }
    }
}

#[derive(Debug)]
pub struct ChatStore {
    dir: PathBuf,
}

impl ChatStore {
    /// Store for `project_root`; one directory per project, keyed by its path.
    pub fn open(project_root: &Path) -> Result<Self> {
        let key = project_key(project_root);
        Self::open_in(&crate::config::data_dir().join("chats").join(key))
    }

    pub fn open_in(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir)?;
        Ok(Self {
            dir: dir.to_path_buf(),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// All chats of the project, newest first.
    pub fn load_all(&self) -> Vec<Chat> {
        let Ok(rd) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut chats: Vec<Chat> = rd
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| fs::read_to_string(e.path()).ok())
            .filter_map(|t| serde_json::from_str::<Chat>(&t).ok())
            .collect();
        chats.sort_by_key(|c| std::cmp::Reverse(c.created));
        chats
    }

    pub fn get(&self, id: &str) -> Option<Chat> {
        let text = fs::read_to_string(self.dir.join(format!("{id}.json"))).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn save(&self, chat: &Chat) -> Result<()> {
        let text = serde_json::to_string_pretty(chat)?;
        fs::write(self.dir.join(format!("{}.json", chat.id)), text)?;
        Ok(())
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let path = self.dir.join(format!("{id}.json"));
        if !path.exists() {
            return Err(Error::Chat(format!("no chat {id}")));
        }
        fs::remove_file(path)?;
        Ok(())
    }

    /// Adopt existing per-agent sessions (from before chats existed) into a
    /// first chat, so nothing already on disk is lost. Returns None when the
    /// project already has chats.
    pub fn adopt_existing(&self, project_root: &Path) -> Option<Chat> {
        if !self.load_all().is_empty() {
            return None;
        }
        let sessions = crate::sessions::all_for_project(project_root)?;
        let team = crate::teams::loaded_team(project_root);
        let mut chat = Chat::new(team);
        chat.title = "Earlier conversations".into();
        chat.sessions = sessions;
        let _ = self.save(&chat);
        Some(chat)
    }
}

/// Stable, filesystem-safe key for a project path.
pub fn project_key(project_root: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let canonical = fs::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf());
    let mut h = std::collections::hash_map::DefaultHasher::new();
    canonical.hash(&mut h);
    let name = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("project")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(32)
        .collect::<String>();
    format!("{name}-{:016x}", h.finish())
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Human date for lists.
pub fn fmt_date(ms: u64) -> String {
    let secs = ms / 1000;
    let days = secs / 86_400;
    let (y, m, d) = crate::eventlog::civil_from_days(days as i64);
    format!(
        "{:04}-{m:02}-{d:02} {:02}:{:02}",
        y,
        (secs % 86_400) / 3600,
        (secs % 3600) / 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("pidoors-chat-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn store_round_trips_and_orders_newest_first() {
        let root = tmp();
        let store = ChatStore::open_in(&root.join("chats")).unwrap();
        let mut a = Chat::new(Some("axe_capital".into()));
        a.title = "first".into();
        a.created -= 10_000;
        a.sessions
            .insert("axe".into(), PathBuf::from("/tmp/a.jsonl"));
        store.save(&a).unwrap();
        let b = Chat::new(None);
        store.save(&b).unwrap();
        let all = store.load_all();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, b.id, "newest first");
        assert_eq!(
            all[1].sessions.get("axe").unwrap(),
            &PathBuf::from("/tmp/a.jsonl")
        );
        assert!(store.get(&a.id).is_some());
        store.delete(&a.id).unwrap();
        assert_eq!(store.load_all().len(), 1);
        assert!(store.delete("nope").is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn project_key_is_stable_and_safe() {
        let k1 = project_key(Path::new("/tmp/pidoors-smoke"));
        let k2 = project_key(Path::new("/tmp/pidoors-smoke"));
        assert_eq!(k1, k2);
        assert!(k1.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
        assert!(k1.starts_with("pidoors-smoke-"));
    }
}
