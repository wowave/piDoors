//! Parsing a line typed into the input box into a command or a prompt.
//! Shared knowledge between the shells (the web GUI uses it server-side).

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    Prompt,
    Help,
    Quit,
    New,
    Reload,
    Agents,
    Teams,
    TeamLoad {
        id: String,
    },
    TeamOff,
    Handoff {
        to: String,
        task: String,
    },
    /// `/round <topic>`: convene a round-table from the leader's chat.
    Round {
        topic: String,
    },
    /// `/newchat`: start a fresh chat (every agent starts a fresh session).
    NewChat,
    /// `/chats`: list this project's chats.
    Chats,
    /// `/chat <n or id>`: switch to a chat.
    ChatSwitch {
        id: String,
    },
    Unknown(String),
}

pub const COMMANDS: &[(&str, &str)] = &[
    (
        "/to",
        "/to <agent> <task>  hand a task to another agent; its reply is posted back here",
    ),
    (
        "/newchat",
        "/newchat            start a new chat: every agent starts a fresh session",
    ),
    (
        "/chats",
        "/chats [n]          list this project's chats, or switch with /chats <n>",
    ),
    (
        "/round",
        "/round <topic>      put a question to every teammate at once (from the leader's chat)",
    ),
    (
        "/new",
        "/new               start a fresh session for this agent",
    ),
    (
        "/team",
        "/team [id]         list preset teams, or load one as this project's agents; /team off",
    ),
    ("/agents", "/agents            where agent definitions live"),
    ("/reload", "/reload            re-read agent files"),
    ("/help", "/help              show keys and commands"),
    ("/quit", "/quit              stop the pidoors server"),
];

pub const KEYS: &[(&str, &str)] = &[
    ("Enter", "send (queued as a follow-up if the agent is busy)"),
    ("Shift+Enter", "new line"),
    ("Ctrl+Enter", "steer a running agent"),
    ("Esc Esc", "abort the running agent"),
    ("Alt+↑ / Alt+↓", "previous / next agent"),
    (
        "Tab",
        "next agent with unread output (completes while you type a /command)",
    ),
    ("Ctrl+K", "command list"),
    ("click a tool line", "expand or collapse its output"),
];

pub fn parse(text: &str) -> Parsed {
    let text = text.trim();
    let mut parts = text.splitn(3, ' ');
    match parts.next() {
        Some("/help") => Parsed::Help,
        Some("/quit") | Some("/exit") => Parsed::Quit,
        Some("/new") => Parsed::New,
        Some("/reload") => Parsed::Reload,
        Some("/agents") => Parsed::Agents,
        Some("/team") => match parts.next() {
            None => Parsed::Teams,
            Some(id) if id == "off" || id == "none" => Parsed::TeamOff,
            Some(id) => Parsed::TeamLoad { id: id.to_string() },
        },
        Some("/to") => match (parts.next(), parts.next()) {
            (Some(to), Some(task)) if !task.trim().is_empty() => Parsed::Handoff {
                to: to.to_string(),
                task: task.trim().to_string(),
            },
            _ => Parsed::Unknown("/to <agent> <task>".into()),
        },
        // The topic is everything after the command (the splitn(3) already cut
        // it into a first word and the rest; rejoin them).
        Some("/newchat") => Parsed::NewChat,
        Some("/chats") => match parts.next() {
            Some(n) if !n.trim().is_empty() => Parsed::ChatSwitch {
                id: n.trim().to_string(),
            },
            _ => Parsed::Chats,
        },
        Some("/round") => match (parts.next(), parts.next()) {
            (Some(first), rest) => Parsed::Round {
                topic: std::iter::once(first)
                    .chain(rest)
                    .collect::<Vec<_>>()
                    .join(" ")
                    .trim()
                    .to_string(),
            },
            _ => Parsed::Unknown("/round <topic>".into()),
        },
        Some(c) if c.starts_with('/') => Parsed::Unknown(c.to_string()),
        _ => Parsed::Prompt,
    }
}

pub fn help_text() -> String {
    let mut s = String::from("keys\n");
    for (k, d) in KEYS {
        s.push_str(&format!("  {k:<22} {d}\n"));
    }
    s.push_str("\ncommands\n");
    for (_, d) in COMMANDS {
        s.push_str(&format!("  {d}\n"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_commands_and_prompts() {
        assert_eq!(parse("/help"), Parsed::Help);
        assert_eq!(parse("/team off"), Parsed::TeamOff);
        assert_eq!(
            parse("/team the_crows"),
            Parsed::TeamLoad {
                id: "the_crows".into()
            }
        );
        assert_eq!(parse("/team"), Parsed::Teams);
        assert_eq!(
            parse("/to reviewer check auth"),
            Parsed::Handoff {
                to: "reviewer".into(),
                task: "check auth".into()
            }
        );
        assert_eq!(
            parse("/to reviewer"),
            Parsed::Unknown("/to <agent> <task>".into())
        );
        assert_eq!(
            parse("/round dx?"),
            Parsed::Round {
                topic: "dx?".into()
            }
        );
        assert_eq!(parse("/nope x"), Parsed::Unknown("/nope".into()));
        assert_eq!(parse("fix the bug /to in a comment"), Parsed::Prompt);
    }
}
