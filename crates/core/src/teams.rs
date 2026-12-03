//! Preset teams: fictional crews from a YAML file, each turned into a set of
//! agent definitions ("pre-loading" a project with a team).
//!
//! The bundled file is `assets/fictional_teams.yaml`; users add their own
//! under `~/.config/pidoors/teams/*.yaml` with the same schema:
//!
//! ```yaml
//! teams:
//!   - id: my_crew
//!     source: { title: "My Show" }
//!     setting: "Where and when."
//!     mission: "What the team is for."
//!     leader:    { <persona> , leadership_style: "...", catchphrases: [...] }
//!     members:   [ <persona>, ... ]
//!     extended_network: [ { name, role, profile } ]   # optional
//!     team_dynamics: "..."                             # optional
//!   # <persona> = name, alias?, role, archetype, expertise[], personality[],
//!   #   quirks[], motivation, speaking_style, sample_line, dynamic_with_leader, weaknesses[]?
//! ```

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    config::AgentDef,
    error::{Error, Result},
};

/// Tools preset team members get: no shell or edits (they are personas),
/// but MCP tools such as web search stay available.
pub const TEAM_AGENT_TOOLS: &[&str] = &["read", "grep", "find", "ls", "mcp__*"];
/// Marker file recording which team a project currently has loaded.
pub const TEAM_MARKER: &str = ".team";

pub const BUNDLED_TEAMS: &str = include_str!("../assets/fictional_teams.yaml");

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct TeamsFile {
    pub schema_version: serde_yaml::Value,
    pub description: String,
    pub teams: Vec<Team>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Team {
    pub id: String,
    #[serde(default)]
    pub source: Source,
    #[serde(default)]
    pub setting: String,
    #[serde(default)]
    pub mission: String,
    pub leader: Person,
    #[serde(default)]
    pub members: Vec<Person>,
    #[serde(default)]
    pub extended_network: Vec<Ally>,
    #[serde(default)]
    pub team_dynamics: String,
    #[serde(default)]
    pub agent_notes: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Source {
    pub title: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub creators: String,
    pub years: String,
}

/// Accept either a list of strings or a single string (the bundled file uses
/// both for `weaknesses`).
fn string_or_list<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Vec<String>, D::Error> {
    use serde::de::Error;
    struct V;
    impl<'de> serde::de::Visitor<'de> for V {
        type Value = Vec<String>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a string or a list of strings")
        }
        fn visit_str<E: Error>(self, v: &str) -> std::result::Result<Self::Value, E> {
            Ok(vec![v.to_string()])
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some(item) = seq.next_element::<serde_yaml::Value>()? {
                match item {
                    serde_yaml::Value::String(s) => out.push(s),
                    other => out.push(other.as_str().unwrap_or_default().to_string()),
                }
            }
            Ok(out)
        }
    }
    d.deserialize_any(V)
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Person {
    pub name: String,
    pub alias: String,
    pub role: String,
    pub archetype: String,
    #[serde(deserialize_with = "string_or_list")]
    pub expertise: Vec<String>,
    #[serde(deserialize_with = "string_or_list")]
    pub personality: Vec<String>,
    #[serde(deserialize_with = "string_or_list")]
    pub quirks: Vec<String>,
    pub motivation: String,
    pub speaking_style: String,
    pub sample_line: String,
    pub dynamic_with_leader: String,
    #[serde(deserialize_with = "string_or_list")]
    pub weaknesses: Vec<String>,
    /// One emoji that stands for the character (the avatar).
    #[serde(default)]
    pub avatar: String,
    /// Photo avatar (128×128 PNG under `~/.config/pidoors/teams/`), if one was found.
    #[serde(default)]
    pub avatar_image: String,
    // Leader-only fields.
    pub leadership_style: String,
    #[serde(deserialize_with = "string_or_list")]
    pub catchphrases: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Ally {
    pub name: String,
    pub role: String,
    pub profile: String,
}

impl TeamsFile {
    pub fn parse(text: &str) -> Result<Self> {
        serde_yaml::from_str(text).map_err(|e| Error::Teams(format!("invalid teams file: {e}")))
    }

    /// Bundled teams plus every `*.yaml`/`*.yml` in `~/.config/pidoors/teams`.
    pub fn load_all() -> Result<Self> {
        let mut all = Self::parse(BUNDLED_TEAMS)?;
        let dir = crate::config::global_config_dir().join("teams");
        if let Ok(rd) = fs::read_dir(&dir) {
            let mut files: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    matches!(
                        p.extension().and_then(|e| e.to_str()),
                        Some("yaml") | Some("yml")
                    )
                })
                .collect();
            files.sort();
            for f in files {
                match fs::read_to_string(&f)
                    .map_err(Error::from)
                    .and_then(|t| Self::parse(&t))
                {
                    Ok(extra) => all.teams.extend(extra.teams),
                    Err(e) => tracing::warn!("{}: {e}", f.display()),
                }
            }
        }
        // Later files replace bundled teams with the same id.
        let mut seen = std::collections::HashSet::new();
        all.teams.retain(|t| seen.insert(t.id.clone()));
        Ok(all)
    }

    pub fn get(&self, id: &str) -> Option<&Team> {
        self.teams.iter().find(|t| t.id == id)
    }
}

impl Team {
    /// Agent name from a raw YAML person mapping (used when editing team files).
    pub fn agent_name_person_value(v: &serde_yaml::Value) -> String {
        let name = v
            .get("name")
            .and_then(|n| n.as_str())
            .unwrap_or("")
            .to_string();
        let alias = v
            .get("alias")
            .and_then(|a| a.as_str())
            .unwrap_or("")
            .to_string();
        let p = Person {
            name,
            alias,
            ..Default::default()
        };
        Self::agent_name(&p)
    }

    /// Agent name for a person: the alias when it is a short simple name
    /// ("Berlin", "Aunt Pol"), otherwise the real name.
    pub fn agent_name(p: &Person) -> String {
        // "Berlin" → berlin; "Mal / Captain" → mal (first alias); "Dirtyhands;
        // Bastard of the Barrel" → the real name; "Dr. Gregory House" → name.
        let first_alias = p.alias.split('/').next().unwrap_or("").trim().to_string();
        let pick = if !first_alias.is_empty()
            && !first_alias.contains(';')
            && first_alias.split_whitespace().count() <= 2
        {
            first_alias
        } else {
            p.name.clone()
        };
        slug(&pick)
    }

    /// Everyone on the team as agent definitions: the leader first.
    pub fn to_agent_defs(&self) -> Vec<AgentDef> {
        let people: Vec<&Person> = std::iter::once(&self.leader)
            .chain(self.members.iter())
            .collect();
        let mut used = std::collections::HashSet::new();
        let names: Vec<String> = people
            .iter()
            .map(|p| {
                let base = Self::agent_name(p);
                let mut n = base.clone();
                let mut k = 2;
                while !used.insert(n.clone()) {
                    n = format!("{base}-{k}");
                    k += 1;
                }
                n
            })
            .collect();
        people
            .iter()
            .zip(names.iter())
            .enumerate()
            .map(|(i, (p, name))| {
                let is_leader = i == 0;
                AgentDef {
                    name: name.clone(),
                    prompt: {
                        // Everyone knows the leader in depth (members) and all the
                        // others in detail (leader and members alike).
                        let leader_name = names[0].clone();
                        let roster = roster_text(&people, &names, i);
                        let leader_card = if is_leader {
                            String::new()
                        } else {
                            person_card(&self.leader, &leader_name, true)
                        };
                        self.persona_prompt(p, is_leader, &roster, &leader_card)
                    },
                    model: None,
                    tools: Some(TEAM_AGENT_TOOLS.iter().map(|s| s.to_string()).collect()),
                    cwd: None,
                    // Everyone may hand work out; the prompt says to whom.
                    can_delegate: true,
                    isolated: false,
                    hidden: false,
                    avatar: (!p.avatar.is_empty()).then(|| p.avatar.clone()),
                    avatar_image: (!p.avatar_image.is_empty()).then(|| p.avatar_image.clone()),
                }
            })
            .collect()
    }

    fn persona_prompt(
        &self,
        p: &Person,
        is_leader: bool,
        roster: &str,
        leader_card: &str,
    ) -> String {
        let title = if self.source.title.is_empty() {
            self.id.replace('_', " ")
        } else {
            self.source.title.clone()
        };
        let mut s = String::new();
        s.push_str(&format!(
            "You are {}{}, {} of the team from \"{}\".\n\n",
            p.name,
            if p.alias.is_empty() {
                String::new()
            } else {
                format!(" (\"{}\")", p.alias)
            },
            if is_leader {
                "the leader".to_string()
            } else {
                p.role.clone()
            },
            title
        ));
        if is_leader && !p.role.is_empty() {
            s.push_str(&format!("Your role: {}.\n", p.role));
        }
        if !p.archetype.is_empty() {
            s.push_str(&format!("Archetype: {}.\n", p.archetype));
        }
        if !self.setting.trim().is_empty() {
            s.push_str(&format!("\nSetting: {}\n", fold(&self.setting)));
        }
        if !self.mission.trim().is_empty() {
            s.push_str(&format!("Mission: {}\n", fold(&self.mission)));
        }
        section(&mut s, "Expertise", &p.expertise);
        section(&mut s, "Personality", &p.personality);
        section(&mut s, "Quirks", &p.quirks);
        if !p.motivation.trim().is_empty() {
            s.push_str(&format!("\nMotivation: {}\n", fold(&p.motivation)));
        }
        if !p.speaking_style.is_empty() {
            s.push_str(&format!(
                "Speaking style: {}\n",
                sentence(&fold(&p.speaking_style))
            ));
        }
        if !p.sample_line.is_empty() {
            s.push_str(&format!(
                "A line you would say: \"{}\"\n",
                fold(&p.sample_line)
            ));
        }
        if is_leader {
            if !p.leadership_style.trim().is_empty() {
                s.push_str(&format!(
                    "\nLeadership style: {}\n",
                    fold(&p.leadership_style)
                ));
            }
            section(&mut s, "Catchphrases", &p.catchphrases);
        } else if !p.dynamic_with_leader.trim().is_empty()
            && !p.dynamic_with_leader.eq_ignore_ascii_case("n/a")
        {
            s.push_str(&format!(
                "\nYour relationship with the leader ({}): {}\n",
                self.leader.name,
                fold(&p.dynamic_with_leader)
            ));
        }
        section(&mut s, "Weaknesses", &p.weaknesses);
        if !self.team_dynamics.trim().is_empty() {
            s.push_str(&format!(
                "\nHow the team works: {}\n",
                fold(&self.team_dynamics)
            ));
        }
        if !is_leader && !leader_card.is_empty() {
            s.push_str(&format!("\nYour leader:\n{leader_card}"));
        }
        if !roster.is_empty() {
            s.push_str(&format!(
                "\n{}:\n{roster}",
                if is_leader {
                    "Your team — the people you lead (address them by agent name)"
                } else {
                    "Your teammates — the people you work with (address them by agent name)"
                }
            ));
        }
        s.push_str(if is_leader {
            "\nStay in character. You have read-only tools (read, grep, find, ls), the `delegate` tool to hand a task to one teammate (their reply comes back as the tool result) and the `convene` tool to put a question to the whole team at once and get everyone's take. You are the leader: before answering a substantive question on your own, involve the team — delegate to the teammate whose expertise applies, or convene a round-table when the question concerns everyone. Incorporate what they say; disagree in character where your persona would."
        } else {
            "\nStay in character. You have read-only tools (read, grep, find, ls) and the `delegate` tool to hand a task to a teammate or to report to the leader; their reply comes back as the tool result. Use it when a task genuinely belongs to someone else — your stated partner, rival or the leader — not for everything. Address the user and your teammates as yourself."
        });
        s
    }
}

fn section(out: &mut String, title: &str, items: &[String]) {
    let items: Vec<&String> = items.iter().filter(|i| !i.trim().is_empty()).collect();
    if items.is_empty() {
        return;
    }
    out.push_str(&format!("\n{title}:\n"));
    for i in items {
        out.push_str(&format!("- {}\n", fold(i)));
    }
}

/// A person as a teammate should know them: who, what they do, what they are
/// like, what they are good and bad at, how they relate to the leader.
fn person_card(p: &Person, agent: &str, is_leader: bool) -> String {
    let mut s = format!(
        "- `{agent}` — {}{}, {}",
        p.name,
        if p.alias.is_empty() {
            String::new()
        } else {
            format!(" (\"{}\")", p.alias)
        },
        if is_leader {
            "the leader".to_string()
        } else {
            p.role.clone()
        }
    );
    if !p.archetype.is_empty() {
        s.push_str(&format!("\n  Archetype: {}", sentence(&fold(&p.archetype))));
    }
    let line = |title: &str, items: &[String]| -> Option<String> {
        let items: Vec<&String> = items.iter().filter(|i| !i.trim().is_empty()).collect();
        (!items.is_empty()).then(|| {
            format!(
                "\n  {title}: {}",
                items.iter().map(|i| fold(i)).collect::<Vec<_>>().join("; ")
            )
        })
    };
    for (title, items) in [
        ("Good at", &p.expertise),
        ("Personality", &p.personality),
        ("Quirks", &p.quirks),
        ("Weaknesses", &p.weaknesses),
    ] {
        if let Some(l) = line(title, items) {
            s.push_str(&l);
        }
    }
    if !p.motivation.trim().is_empty() {
        s.push_str(&format!("\n  Wants: {}", sentence(&fold(&p.motivation))));
    }
    if !p.speaking_style.is_empty() {
        s.push_str(&format!(
            "\n  Speaks: {}",
            sentence(&fold(&p.speaking_style))
        ));
    }
    if !is_leader
        && !p.dynamic_with_leader.trim().is_empty()
        && !p.dynamic_with_leader.eq_ignore_ascii_case("n/a")
    {
        s.push_str(&format!(
            "\n  With the leader: {}",
            sentence(&fold(&p.dynamic_with_leader))
        ));
    }
    if is_leader && !p.leadership_style.trim().is_empty() {
        s.push_str(&format!(
            "\n  Leads by: {}",
            sentence(&fold(&p.leadership_style))
        ));
    }
    s
}

/// Everyone on the team except the person at `reader`, in detail.
fn roster_text(people: &[&Person], names: &[String], reader: usize) -> String {
    people
        .iter()
        .zip(names)
        .enumerate()
        .filter(|(i, _)| *i != reader)
        .map(|(i, (p, n))| person_card(p, n, i == 0))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Ensure a sentence ends with exactly one full stop.
fn sentence(s: &str) -> String {
    let t = s.trim_end_matches('.');
    if t.ends_with(['!', '?']) {
        t.to_string()
    } else {
        format!("{t}.")
    }
}

/// Collapse folded YAML scalars (`>`/`|`) into one line.
fn fold(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Strip common Latin accents so `Zoë` → `zoe`, `Ágata` → `agata`.
fn deaccent(c: char) -> char {
    const MAP: &[(char, char)] = &[
        ('à', 'a'),
        ('á', 'a'),
        ('â', 'a'),
        ('ã', 'a'),
        ('ä', 'a'),
        ('å', 'a'),
        ('è', 'e'),
        ('é', 'e'),
        ('ê', 'e'),
        ('ë', 'e'),
        ('ì', 'i'),
        ('í', 'i'),
        ('î', 'i'),
        ('ï', 'i'),
        ('ò', 'o'),
        ('ó', 'o'),
        ('ô', 'o'),
        ('õ', 'o'),
        ('ö', 'o'),
        ('ù', 'u'),
        ('ú', 'u'),
        ('û', 'u'),
        ('ü', 'u'),
        ('ñ', 'n'),
        ('ç', 'c'),
        ('ß', 's'),
    ];
    let lower = c.to_lowercase().next().unwrap_or(c);
    MAP.iter()
        .find(|(k, _)| *k == lower)
        .map(|(_, v)| *v)
        .unwrap_or(lower)
}

/// `lowercase-with-hyphens`, ASCII only; non-ASCII characters are dropped
/// unless that would leave nothing, in which case they are kept as-is.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in s.chars() {
        let c = deaccent(c);
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if !out.is_empty() && !dash {
            out.push('-');
            dash = true;
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        s.trim().to_lowercase()
    } else {
        out
    }
}

/// Where a loaded team's agent files live in a project.
pub fn agents_dir(project_root: &Path) -> PathBuf {
    project_root.join(".agents")
}

fn marker_path(project_root: &Path) -> PathBuf {
    agents_dir(project_root).join(TEAM_MARKER)
}

/// The team id currently loaded in `project_root`, if any.
pub fn loaded_team(project_root: &Path) -> Option<String> {
    fs::read_to_string(marker_path(project_root))
        .ok()
        .map(|s| s.trim().to_string())
}

/// Write the team's agents into `<project>/.agents/`, replacing a previously
/// loaded team. Returns the agent names written. `force` keeps agents of the
/// same name that the user wrote by hand (they are overwritten otherwise).
pub fn load_team(project_root: &Path, team: &Team) -> Result<Vec<String>> {
    let dir = agents_dir(project_root);
    fs::create_dir_all(&dir)?;
    if let Some(prev) = loaded_team(project_root) {
        unload_team(project_root, &prev)?;
    }
    let defs = team.to_agent_defs();
    for def in &defs {
        let path = dir.join(format!("{}.toml", def.name));
        let text = toml_text(def, &team.id);
        fs::write(&path, text)?;
    }
    fs::write(marker_path(project_root), format!("{}\n", team.id))?;
    Ok(defs.into_iter().map(|d| d.name).collect())
}

/// Remove the agents of a loaded team. Only files pidoors wrote (they carry
/// its header) are removed, so hand-edited copies survive.
pub fn unload_team(project_root: &Path, team_id: &str) -> Result<Vec<String>> {
    let dir = agents_dir(project_root);
    let mut removed = Vec::new();
    let marker = marker_path(project_root);
    let current = loaded_team(project_root);
    for entry in fs::read_dir(&dir)?.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        if text.starts_with(&format!("{HEADER} team={team_id} ")) {
            let _ = fs::remove_file(&path);
            removed.push(
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_string(),
            );
        }
    }
    if current.as_deref() == Some(team_id) {
        let _ = fs::remove_file(&marker);
    }
    Ok(removed)
}

const HEADER: &str = "# pidoors team agent";
/// Model preset team agents are generated with; edit the file to change it.
pub const TEAM_MODEL: &str = "zai-coding-cn/glm-5.4";

/// TOML for a team agent, with a header that marks it as generated.
fn toml_text(def: &AgentDef, team_id: &str) -> String {
    let mut tools = String::new();
    tools.push('[');
    for (i, t) in def.tools.iter().flatten().enumerate() {
        if i > 0 {
            tools.push_str(", ");
        }
        tools.push_str(&format!("\"{t}\""));
    }
    tools.push(']');
    let mut out = String::new();
    out.push_str(&format!(
        "{HEADER} team={team_id} — edit freely; `/team off` or loading another team removes files with this header.\n"
    ));
    out.push_str(&format!("name = {}\n", toml_string(&def.name)));
    if let Some(a) = &def.avatar {
        out.push_str(&format!("avatar = {}\n", toml_string(a)));
    }
    if let Some(a) = &def.avatar_image {
        out.push_str(&format!("avatar_image = {}\n", toml_string(a)));
    }
    out.push_str(&format!(
        "model = \"{}\"\n",
        def.model.as_deref().unwrap_or(TEAM_MODEL)
    ));
    out.push_str(&format!(
        "prompt = \"\"\"\n{}\n\"\"\"\n",
        def.prompt.trim_end()
    ));
    out.push_str(&format!("tools = {tools}\n"));
    out.push_str(&format!("can_delegate = {}\n", def.can_delegate));
    out
}

/// Escape a string for a TOML basic string / multiline block.
fn toml_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_file_parses_and_has_ten_teams() {
        let f = TeamsFile::parse(BUNDLED_TEAMS).unwrap();
        assert_eq!(f.teams.len(), 10);
        assert!(f.get("money_heist_crew").is_some());
        for t in &f.teams {
            assert!(!t.leader.name.is_empty(), "{}", t.id);
            assert!(!t.members.is_empty(), "{}", t.id);
        }
    }

    #[test]
    fn team_becomes_agents_with_unique_readable_names() {
        let f = TeamsFile::parse(BUNDLED_TEAMS).unwrap();
        let t = f.get("money_heist_crew").unwrap();
        let defs = t.to_agent_defs();
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names[0], "the-professor");
        assert!(names.contains(&"berlin"));
        assert!(names.contains(&"nairobi"));
        assert!(defs[0].can_delegate);
        assert!(defs[1].can_delegate);
        assert!(defs[0].prompt.contains("convene"));
        assert!(defs[1].prompt.contains("delegate"));
        let tools: Vec<String> = TEAM_AGENT_TOOLS.iter().map(|s| s.to_string()).collect();
        assert_eq!(defs[1].tools.as_deref(), Some(&tools[..]));
        assert!(defs[1].prompt.contains("the Professor"));
        assert!(defs[1].prompt.contains("`nairobi`"));
        assert!(defs[0].prompt.contains("Leadership style"));
        // The leader knows each member in depth; members know the leader and each other.
        assert!(
            defs[0]
                .prompt
                .contains("`berlin` — Andrés de Fonollosa (\"Berlin\")")
        );
        assert!(
            defs[0]
                .prompt
                .contains("Weaknesses: Megalomania endangers the no-kill rule")
        );
        assert!(defs[1].prompt.contains("Your leader:\n- `the-professor`"));
        assert!(defs[1].prompt.contains("Leads by:"));
        assert!(defs[1].prompt.contains("Your teammates"));
        assert!(
            !defs[1].prompt.contains("- `berlin` —"),
            "a member is not listed as its own teammate"
        );
        assert!(!defs[0].prompt.contains("Your leader:"));
        // Every name is a valid agent name.
        for n in &names {
            assert!(
                n.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "{n}"
            );
        }
        let serenity = f.get("serenity_crew").unwrap().to_agent_defs();
        let sn: Vec<_> = serenity.iter().map(|d| d.name.as_str()).collect();
        assert!(sn.contains(&"mal"));
        assert!(sn.contains(&"zoe-alleyne-washburne"));
        assert!(sn.contains(&"jayne-cobb"));
    }

    #[test]
    fn generated_toml_round_trips() {
        let f = TeamsFile::parse(BUNDLED_TEAMS).unwrap();
        for t in &f.teams {
            for d in t.to_agent_defs() {
                let text = toml_text(&d, &t.id);
                let back: AgentDef =
                    toml::from_str(&text).unwrap_or_else(|e| panic!("{} {}: {e}", t.id, d.name));
                assert_eq!(back.name, d.name);
                assert_eq!(back.prompt.trim_end(), d.prompt.trim_end());
            }
        }
    }

    #[test]
    fn load_and_unload_in_a_project() {
        let root = std::env::temp_dir().join(format!("pidoors-team-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let f = TeamsFile::parse(BUNDLED_TEAMS).unwrap();
        let names = load_team(&root, f.get("the_crows").unwrap()).unwrap();
        assert_eq!(loaded_team(&root).as_deref(), Some("the_crows"));
        assert!(root.join(".agents").join("kaz-brekker.toml").exists());
        // A user's own file is untouched by unload.
        fs::write(
            root.join(".agents").join("mine.toml"),
            "name='mine'\nprompt='x'\n",
        )
        .unwrap();
        // Loading another team replaces the first.
        let names2 = load_team(&root, f.get("rocinante_crew").unwrap()).unwrap();
        assert_eq!(loaded_team(&root).as_deref(), Some("rocinante_crew"));
        assert!(!root.join(".agents").join("kaz-brekker.toml").exists());
        let removed = unload_team(&root, "rocinante_crew").unwrap();
        assert_eq!(removed.len(), names2.len());
        assert!(root.join(".agents").join("mine.toml").exists());
        assert!(loaded_team(&root).is_none());
        assert!(names.len() == 6);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn slug_rules() {
        assert_eq!(slug("The Professor"), "the-professor");
        assert_eq!(slug("Zoë Alleyne Washburne"), "zoe-alleyne-washburne");
        assert_eq!(slug("Dr. Gregory House"), "dr-gregory-house");
        assert_eq!(slug("Ágata"), "agata");
    }
}
