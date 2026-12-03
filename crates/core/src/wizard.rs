//! The team wizard: build a preset team from just its name, in two research
//! passes done by the hidden `scout` agent (web search).
//!
//! 1. **Identify** — "Brooklyn Nine-Nine" → title, kind, years, creators,
//!    setting, mission, leader and members with roles. The user confirms.
//! 2. **Detail** — every member's full persona plus team dynamics; validated
//!    and saved as a YAML team under `~/.config/pidoors/teams/`, where the
//!    teams menu picks it up.

use std::path::PathBuf;

use serde::Serialize;

use crate::{
    Error, Result,
    teams::{Person, Team},
};

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum WizardStep {
    Idle,
    Researching {
        name: String,
        hint: String,
    },
    Confirming {
        name: String,
        profile: Team,
    },
    Detailing {
        profile: Team,
    },
    Done {
        team: Team,
        path: PathBuf,
    },
    Failed {
        name: String,
        message: String,
        /// Set when pass 2 failed: retrying runs the detail pass again.
        profile: Option<Team>,
    },
}

impl WizardStep {
    pub fn busy(&self) -> bool {
        matches!(
            self,
            WizardStep::Researching { .. } | WizardStep::Detailing { .. }
        )
    }
}

/// JSON shape the scout is asked for in pass 1 (mirrors [`Team`] with short lists).
pub fn identify_prompt(name: &str, hint: &str) -> String {
    format!(
        "Identify the team known as \"{name}\"{} and output its profile as JSON.\n\n\
         Method: use web search (several queries if needed) to find the canonical source: \
         a film, TV series, book or game. Prefer official or well-sourced pages. If several \
         teams share the name, pick the best-known one and say so in `creators` only if needed.\n\n\
         Output exactly one ```json fenced block with this shape and nothing after it:\n\
         ```json\n{{
           \"source\": {{ \"title\": \"...\", \"type\": \"film|tv_series|novel|game\", \"creators\": \"...\", \"years\": \"1999-2001\" }},
           \"setting\": \"Where and when, 1-2 sentences.\",
           \"mission\": \"What the team is for, 1-2 sentences.\",
           \"leader\": {{ \"name\": \"Full name\", \"alias\": \"\" or short name they go by\", \"role\": \"...\", \"archetype\": \"...\", \"avatar\": \"one emoji that suits them\" }},
           \"members\": [ {{ \"name\": \"Full name\", \"alias\": \"\", \"role\": \"...\", \"avatar\": \"one emoji\" }} ]
         }}\n```\n\
         Rules: list only the core team (3–10 people); `alias` is the familiar name when it \
         differs from the real one (\"Berlin\" for Andrés de Fonollosa), else \"\"; `avatar` is one emoji that fits the character. No prose \
         outside the JSON block.",
        if hint.trim().is_empty() { String::new() } else { format!(" ({hint})") }
    )
}

/// Pass 2: the full persona sheet for everyone, in the teams-file schema.
pub fn detail_prompt(profile: &Team) -> String {
    let names: Vec<String> = std::iter::once(&profile.leader)
        .chain(profile.members.iter())
        .map(|p| {
            if p.alias.is_empty() {
                p.name.clone()
            } else {
                format!("{} (\"{}\")", p.name, p.alias)
            }
        })
        .collect();
    format!(
        "Now research each member of \"{}\" in depth and output the complete team as JSON.\n\n\
         Method: for every person, search the web (fan wikis, episode guides, interviews are \
         fine) and collect: archetype, expertise (2-4 concrete skills), personality (3-5 single \
         words), quirks (2-4 specific habits or facts), motivation (1-2 sentences), speaking \
         style (1 sentence), a representative line they actually say in canon (sample_line), \
         how they relate to the leader (dynamic_with_leader, 1-2 sentences; \"n/a\" for the \
         leader), and weaknesses (1-3). For the leader also give leadership_style and \
         catchphrases. Then write team_dynamics (how the team works together, its rituals and \
         conflict axes) and agent_notes (what multi-agent use this crew suits).\n\n\
         People, in this order — the first is the leader:\n{}\n\n\
         Output exactly one ```json fenced block with this shape and nothing after it:\n\
         ```json\n{{
           \"source\": {{ \"title\": \"...\", \"type\": \"...\", \"creators\": \"...\", \"years\": \"...\" }},
           \"setting\": \"...\", \"mission\": \"...\",
           \"leader\": {{ \"name\": \"...\", \"alias\": \"...\", \"role\": \"...\", \"archetype\": \"...\", \"avatar\": \"...\",
             \"expertise\": [\"...\"], \"personality\": [\"...\"], \"quirks\": [\"...\"], \"motivation\": \"...\",
             \"speaking_style\": \"...\", \"sample_line\": \"...\", \"dynamic_with_leader\": \"n/a\",
             \"weaknesses\": [\"...\"], \"leadership_style\": \"...\", \"catchphrases\": [\"...\"] }},
           \"members\": [ {{ \"name\": \"...\", \"alias\": \"...\", \"role\": \"...\", \"archetype\": \"...\", \"avatar\": \"...\",
             \"expertise\": [\"...\"], \"personality\": [\"...\"], \"quirks\": [\"...\"], \"motivation\": \"...\",
             \"speaking_style\": \"...\", \"sample_line\": \"...\", \"dynamic_with_leader\": \"...\", \"weaknesses\": [\"...\"] }} ],
           \"team_dynamics\": \"...\", \"agent_notes\": \"...\"
         }}\n```\n\
         Keep every list item short (one line). Keep the same names, aliases and avatars as \
         given. No prose outside the JSON block.",
        profile.source.title,
        names.iter().map(|n| format!("- {n}")).collect::<Vec<_>>().join("\n")
    )
}

/// Extract the first JSON object in the text, preferring a ```json fenced block.
pub fn extract_json(text: &str) -> Option<&str> {
    if let Some(start) = text.find("```json") {
        let rest = &text[start + "```json".len()..];
        let rest = rest.strip_prefix('\n').unwrap_or(rest);
        let end = rest.find("```")?;
        return Some(rest[..end].trim());
    }
    if let Some(start) = text.find("```") {
        let rest = &text[start + 3..];
        let rest = rest.strip_prefix('\n').unwrap_or(rest);
        let end = rest.find("```")?;
        return Some(rest[..end].trim());
    }
    // Bare object: from the first '{' to the matching close.
    let start = text.find('{')?;
    let mut depth = 0usize;
    for (i, c) in text[start..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[start..start + i + 1]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Parse the scout's reply into a team. Pass 1 tolerates missing detail;
/// `full` requires personas.
pub fn parse_team(text: &str, full: bool) -> Result<Team> {
    let json = extract_json(text)
        .ok_or_else(|| Error::Teams("no JSON object found in the reply".into()))?;
    let mut team: Team =
        serde_json::from_str(json).map_err(|e| Error::Teams(format!("invalid team JSON: {e}")))?;
    if team.source.title.trim().is_empty() {
        return Err(Error::Teams("the team has no title".into()));
    }
    if team.leader.name.trim().is_empty() {
        return Err(Error::Teams("the team has no leader".into()));
    }
    if team.members.is_empty() {
        return Err(Error::Teams("the team has no members".into()));
    }
    if full {
        let thin: Vec<&str> = std::iter::once(&team.leader)
            .chain(team.members.iter())
            .filter(|p| {
                p.archetype.trim().is_empty()
                    || p.expertise.is_empty()
                    || p.speaking_style.trim().is_empty()
            })
            .map(|p| {
                if p.alias.is_empty() {
                    p.name.as_str()
                } else {
                    p.alias.as_str()
                }
            })
            .collect();
        if !thin.is_empty() {
            return Err(Error::Teams(format!(
                "these members lack persona details: {}",
                thin.join(", ")
            )));
        }
    }
    team.id = slug(&team.source.title);
    Ok(team)
}

fn slug(s: &str) -> String {
    let out: String = s
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let out = out
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if out.is_empty() { "team".into() } else { out }
}

/// Where user teams live.
pub fn user_teams_dir() -> PathBuf {
    crate::config::global_config_dir().join("teams")
}

/// Write the team as its own YAML file. An existing file with the same id is replaced.
pub fn save(team: &Team) -> Result<PathBuf> {
    let dir = user_teams_dir();
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.yaml", team.id));
    let doc = serde_yaml::to_string(&serde_json::json!({ "teams": [team] }))
        .map_err(|e| Error::Teams(format!("serialize team: {e}")))?;
    std::fs::write(&path, doc)?;
    Ok(path)
}

/// A short human summary of a profile for the confirmation card.
pub fn summary(profile: &Team) -> String {
    format!(
        "{} ({}) — led by {}{} with {} member{}",
        profile.source.title,
        [profile.source.kind.as_str(), profile.source.years.as_str()]
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .join(", "),
        profile.leader.name,
        if profile.leader.alias.is_empty() {
            String::new()
        } else {
            format!(" \"{}\"", profile.leader.alias)
        },
        profile.members.len(),
        if profile.members.len() == 1 { "" } else { "s" }
    )
}

/// A person as the wizard's progress lists it.
pub fn person_label(p: &Person) -> String {
    if p.alias.is_empty() {
        p.name.clone()
    } else {
        format!("{} \"{}\"", p.name, p.alias)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_json_from_fences_and_bare_text() {
        let fenced = "Here you go:\n```json\n{\"a\": {\"b\": 1}}\n```\nHope that helps.";
        assert_eq!(extract_json(fenced), Some("{\"a\": {\"b\": 1}}"));
        let bare = "prefix {\"x\": [1, 2, {\"y\": \"w\"}]} suffix";
        assert_eq!(extract_json(bare), Some("{\"x\": [1, 2, {\"y\": \"w\"}]}"));
        assert!(extract_json("no json here").is_none());
    }

    #[test]
    fn parses_profile_and_full_team() {
        let profile = "```json\n{\"source\":{\"title\":\"Brooklyn Nine-Nine\",\"type\":\"tv_series\"},\"setting\":\"NY\",\"mission\":\"crime\",\"leader\":{\"name\":\"Raymond Holt\",\"role\":\"captain\"},\"members\":[{\"name\":\"Jake Peralta\",\"role\":\"detective\"}]}\n```";
        let t = parse_team(profile, false).unwrap();
        assert_eq!(t.id, "brooklyn-nine-nine");
        assert!(
            parse_team(profile, true).is_err(),
            "full parse needs personas"
        );

        let full = "```json\n{\"source\":{\"title\":\"X\",\"type\":\"film\"},\"leader\":{\"name\":\"A\",\"role\":\"lead\",\"archetype\":\"y\",\"expertise\":[\"e\"],\"speaking_style\":\"s\"},\"members\":[{\"name\":\"B\",\"role\":\"r\",\"archetype\":\"z\",\"expertise\":[\"e\"],\"speaking_style\":\"q\"}]}\n```";
        assert!(parse_team(full, true).is_ok());
        assert!(parse_team("nothing", false).is_err());
    }

    #[test]
    fn saves_yaml_that_the_loader_reads_back() {
        let dir = std::env::temp_dir().join(format!("pidoors-wizard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let t = Team {
            id: "test_crew".into(),
            source: Default::default(),
            setting: "s".into(),
            mission: "m".into(),
            leader: Person {
                name: "L".into(),
                role: "lead".into(),
                ..Default::default()
            },
            members: vec![Person {
                name: "M".into(),
                role: "r".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let doc = serde_yaml::to_string(&serde_json::json!({ "teams": [&t] })).unwrap();
        let path = dir.join("test_crew.yaml");
        std::fs::write(&path, doc).unwrap();
        let loaded = crate::TeamsFile::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(loaded.teams[0].id, "test_crew");
        assert_eq!(loaded.teams[0].members[0].name, "M");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
