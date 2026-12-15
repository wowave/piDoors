//! Hand-offs: one agent giving a task to another and getting the reply back.
//!
//! A hand-off is a directed edge `from → to` with a depth. The reply to a
//! hand-off is itself posted into `from`'s session, which (if `from` then
//! delegates again) continues the chain; a `delegate` call made while
//! working on a hand-off is one level deeper. Chains are cut at
//! [`MAX_HANDOFF_DEPTH`](crate::config::MAX_HANDOFF_DEPTH).

use serde::{Deserialize, Serialize};

use crate::{Error, Result, config::MAX_HANDOFF_DEPTH};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handoff {
    pub id: String,
    pub from: String,
    pub to: String,
    /// 1 for a fresh hand-off, +1 for each reply posted back.
    pub depth: u32,
    pub task: String,
    /// Started by an agent's `delegate` tool: the reply is returned as the
    /// tool result and is *not* posted into the sender's session.
    #[serde(default)]
    pub via_tool: bool,
}

impl Handoff {
    pub fn via_tool(mut self, yes: bool) -> Self {
        self.via_tool = yes;
        self
    }

    /// True when this hand-off was started by the user rather than an agent.
    pub fn from_user(&self) -> bool {
        self.from == USER
    }
}

/// Pseudo-sender for hand-offs the user starts with `/to`; replies go to the
/// agent whose chat the user typed in, which is `from` in that case too, so
/// this is only used for logging.
pub const USER: &str = "<user>";

/// Validate and create a hand-off. `can_delegate` is whether `from` is
/// allowed to hand work out.
pub fn create(from: &str, to: &str, task: &str, depth: u32, can_delegate: bool) -> Result<Handoff> {
    if from == to {
        return Err(Error::Handoff(format!(
            "`{from}` cannot hand work to itself"
        )));
    }
    if task.trim().is_empty() {
        return Err(Error::Handoff("a hand-off needs a task".into()));
    }
    if depth > MAX_HANDOFF_DEPTH {
        return Err(Error::Handoff(format!(
            "hand-off chain too deep (limit {MAX_HANDOFF_DEPTH}); not sending"
        )));
    }
    if !can_delegate {
        return Err(Error::Handoff(format!(
            "`{from}` is not allowed to delegate (set can_delegate = true in its definition)"
        )));
    }
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let id = format!("h{seq}");
    Ok(Handoff {
        id,
        from: from.to_string(),
        to: to.to_string(),
        depth,
        task: task.trim().to_string(),
        via_tool: false,
    })
}

/// Prefix that tells the receiving agent where the task came from.
pub fn task_message(h: &Handoff) -> String {
    format!(
        "[hand-off from {} · {}/{}] {}\n\nWhen you are done, your final reply will be sent back to {}.",
        h.from, h.depth, MAX_HANDOFF_DEPTH, h.task, h.from
    )
}

/// Prefix for the reply posted back into the sender's session.
pub fn reply_message(h: &Handoff, reply: &str) -> String {
    format!(
        "[reply from {} · {}/{}] {}",
        h.to,
        h.depth,
        MAX_HANDOFF_DEPTH,
        reply.trim()
    )
}

/// A round-table: one topic sent to every member; when all have replied,
/// the replies are posted to the leader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Round {
    pub id: u64,
    pub leader: String,
    pub topic: String,
    /// Members still working.
    pub pending: Vec<String>,
    /// Replies so far, in arrival order.
    pub replies: Vec<(String, String)>,
}

impl Round {
    pub fn message(leader: &str, topic: &str) -> String {
        format!(
            "[round-table convened by {leader}] {topic}\n\nGive your own take, in character and in a few sentences. All replies go back to {leader}, who synthesises."
        )
    }

    /// Record a reply; `Some(summary)` when the round is complete.
    pub fn reply(&mut self, member: &str, text: &str) -> Option<String> {
        if !self.pending.iter().any(|p| p == member) {
            return None;
        }
        self.pending.retain(|p| p != member);
        self.replies
            .push((member.to_string(), text.trim().to_string()));
        if !self.pending.is_empty() {
            return None;
        }
        let mut s = format!(
            "[round-table on: {}] {} replies:",
            self.topic,
            self.replies.len()
        );
        for (who, text) in &self.replies {
            s.push_str(&format!("\n\n— {} said:\n{}", who, text));
        }
        s.push_str("\n\nSynthesise the round-table for the user, in character.");
        Some(s)
    }
}

/// Something an agent was asked to do on another's behalf.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobKind {
    Handoff(Handoff),
    /// A take for the round-table with this id.
    Round(u64),
}

/// One message piDoors delivered to an agent and is waiting on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub kind: JobKind,
    /// The exact text sent, used to find the agent's answer to it.
    pub message: String,
}

/// Work in flight, per target agent.
///
/// pi handles a message that arrives while it is busy as a follow-up inside
/// the same run, and emits a single `agent_settled` when it has nothing left
/// to do. So a settle completes *every* job delivered to that agent, and each
/// job's reply is the agent's last answer after that job's own message (see
/// [`reply_after`]), not the run's final text.
#[derive(Debug, Default)]
pub struct Tracker {
    queues: std::collections::HashMap<String, Vec<Job>>,
    pub rounds: Vec<Round>,
    next_round: u64,
}

impl Tracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Remember a hand-off delivered to `h.to` as `message`.
    pub fn push(&mut self, h: Handoff, message: String) {
        self.queues.entry(h.to.clone()).or_default().push(Job {
            kind: JobKind::Handoff(h),
            message,
        });
    }

    /// Start tracking a round-table; returns its id.
    pub fn add_round(&mut self, leader: &str, topic: &str, members: Vec<String>) -> u64 {
        let id = self.next_round;
        self.next_round += 1;
        self.rounds.push(Round {
            id,
            leader: leader.to_string(),
            topic: topic.trim().to_string(),
            pending: members,
            replies: Vec::new(),
        });
        id
    }

    /// Remember a round-table question delivered to `member` as `message`.
    pub fn push_round(&mut self, member: &str, id: u64, message: String) {
        self.queues
            .entry(member.to_string())
            .or_default()
            .push(Job {
                kind: JobKind::Round(id),
                message,
            });
    }

    /// Jobs waiting on `agent`, in delivery order.
    pub fn jobs(&self, agent: &str) -> &[Job] {
        self.queues.get(agent).map_or(&[], Vec::as_slice)
    }

    /// Remove and return the jobs of `agent` selected by `done`.
    pub fn take(&mut self, agent: &str, done: &[bool]) -> Vec<Job> {
        let Some(q) = self.queues.get_mut(agent) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut i = 0;
        q.retain(|j| {
            let take = done.get(i).copied().unwrap_or(false);
            i += 1;
            if take {
                out.push(j.clone());
            }
            !take
        });
        out
    }

    pub fn pending(&self, agent: &str) -> usize {
        self.queues.get(agent).map_or(0, Vec::len)
    }

    pub fn is_empty(&self) -> bool {
        self.queues.values().all(Vec::is_empty) && self.rounds.is_empty()
    }

    /// Depth of the deepest hand-off `agent` is working on, if any. A
    /// hand-off `agent` starts from there is one level deeper.
    pub fn depth_of(&self, agent: &str) -> Option<u32> {
        self.jobs(agent)
            .iter()
            .filter_map(|j| match &j.kind {
                JobKind::Handoff(h) => Some(h.depth),
                JobKind::Round(_) => None,
            })
            .max()
    }

    /// Would `from` delegating to `to` deadlock? An agent whose `delegate`
    /// call is waiting cannot take new work until that call returns, so a
    /// chain of waits leading from `to` back to `from` never finishes.
    pub fn would_cycle(&self, from: &str, to: &str) -> bool {
        // `a` waits on `b` for every tool hand-off a → b still open.
        let waits: Vec<(&str, &str)> = self
            .queues
            .values()
            .flatten()
            .filter_map(|j| match &j.kind {
                JobKind::Handoff(h) if h.via_tool => Some((h.from.as_str(), h.to.as_str())),
                _ => None,
            })
            .collect();
        let mut seen = vec![to];
        let mut stack = vec![to];
        while let Some(a) = stack.pop() {
            for &(x, y) in &waits {
                if x == a {
                    if y == from {
                        return true;
                    }
                    if !seen.contains(&y) {
                        seen.push(y);
                        stack.push(y);
                    }
                }
            }
        }
        false
    }

    /// Record `member`'s take for round `id`. Returns `(leader, summary)`
    /// once every member has answered; the round is then dropped.
    pub fn round_reply(&mut self, id: u64, member: &str, text: &str) -> Option<(String, String)> {
        let idx = self.rounds.iter().position(|r| r.id == id)?;
        let summary = self.rounds[idx].reply(member, text)?;
        let r = self.rounds.remove(idx);
        Some((r.leader, summary))
    }
}

/// Text of a pi message: a plain string or the text parts of its content.
fn message_text(m: &serde_json::Value) -> String {
    match m.get("content") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(parts)) => parts
            .iter()
            .filter(|p| p.get("type").and_then(serde_json::Value::as_str) == Some("text"))
            .filter_map(|p| p.get("text").and_then(serde_json::Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// What pidoors sends an agent whose turn was cut off by a rate limit, after
/// waiting. It is not shown in the chat and does not end the answer to the
/// message before it.
pub const RETRY_NUDGE: &str = "[pidoors] The model provider was rate-limiting requests, so your last turn was cut off. Carry on from where you stopped.";

/// The agent's answer to the user message `sent`: the last non-empty
/// assistant text after the last occurrence of `sent` and before the next
/// user message. `None` when `sent` is not in the transcript (pi has not
/// delivered it yet); `Some("")` when it was delivered but got no text.
pub fn reply_after(messages: &[serde_json::Value], sent: &str) -> Option<String> {
    let role = |m: &serde_json::Value| {
        m.get("role")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let sent = sent.trim();
    let start = messages
        .iter()
        .rposition(|m| role(m) == "user" && message_text(m).trim() == sent)?;
    let mut reply = String::new();
    for m in &messages[start + 1..] {
        match role(m).as_str() {
            "user" if message_text(m).trim() == RETRY_NUDGE => {}
            "user" => break,
            "assistant" => {
                let t = message_text(m);
                if !t.trim().is_empty() {
                    reply = t;
                }
            }
            _ => {}
        }
    }
    Some(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn h(from: &str, to: &str, depth: u32) -> Handoff {
        create(from, to, "do it", depth, true).unwrap()
    }

    #[test]
    fn validates_depth_and_permissions() {
        assert!(create("worker", "worker", "x", 1, true).is_err());
        assert!(create("worker", "reviewer", "   ", 1, true).is_err());
        assert!(create("worker", "reviewer", "x", MAX_HANDOFF_DEPTH + 1, true).is_err());
        assert!(create("reviewer", "worker", "x", 1, false).is_err());
        assert!(create("worker", "reviewer", "x", MAX_HANDOFF_DEPTH, true).is_ok());
    }

    #[test]
    fn take_removes_only_selected_jobs() {
        let mut t = Tracker::new();
        t.push(h("worker", "reviewer", 1), "a".into());
        t.push(h("house", "reviewer", 1), "b".into());
        let done = t.take("reviewer", &[false, true]);
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].message, "b");
        assert_eq!(t.pending("reviewer"), 1);
        assert_eq!(t.jobs("reviewer")[0].message, "a");
    }

    #[test]
    fn depth_carries_over() {
        let mut t = Tracker::new();
        assert_eq!(t.depth_of("b"), None);
        t.push(h("a", "b", 1), "x".into());
        t.push(h("c", "b", 2), "y".into());
        assert_eq!(t.depth_of("b"), Some(2));
    }

    #[test]
    fn detects_delegate_cycles() {
        let mut t = Tracker::new();
        // a is waiting on b (tool), b on c (tool).
        t.push(h("a", "b", 1).via_tool(true), "x".into());
        t.push(h("b", "c", 2).via_tool(true), "y".into());
        assert!(t.would_cycle("b", "a"), "b → a while a waits on b");
        assert!(t.would_cycle("c", "a"), "c → a → b → c");
        assert!(!t.would_cycle("d", "a"), "d is not in the chain");
        // A `/to` hand-off does not block its sender.
        let mut t = Tracker::new();
        t.push(h("a", "b", 1), "x".into());
        assert!(!t.would_cycle("b", "a"));
    }

    #[test]
    fn round_table_collects_and_completes() {
        let mut t = Tracker::new();
        let id = t.add_round(
            "house",
            "diagnosis?",
            vec!["cameron".into(), "foreman".into()],
        );
        assert_eq!(t.round_reply(id, "cameron", " lupus? "), None);
        assert_eq!(
            t.round_reply(id, "chase", "x"),
            None,
            "not part of the round"
        );
        let (leader, summary) = t.round_reply(id, "foreman", "vasculitis").unwrap();
        assert_eq!(leader, "house");
        assert!(summary.starts_with("[round-table on: diagnosis?] 2 replies:"));
        assert!(summary.contains("— cameron said:\nlupus?"));
        assert!(summary.contains("vasculitis"));
        assert!(t.rounds.is_empty());
    }

    #[test]
    fn reply_is_the_answer_to_that_message() {
        let msgs = vec![
            json!({"role": "user", "content": "own task"}),
            json!({"role": "assistant", "content": [{"type": "text", "text": "working"}]}),
            json!({"role": "toolResult", "content": [{"type": "text", "text": "tool out"}]}),
            json!({"role": "assistant", "content": [{"type": "text", "text": "own answer"}]}),
            json!({"role": "user", "content": [{"type": "text", "text": "[round-table] q"}]}),
            json!({"role": "assistant", "content": [{"type": "text", "text": "my take"}]}),
            json!({"role": "assistant", "content": [{"type": "toolCall", "name": "x"}]}),
        ];
        assert_eq!(
            reply_after(&msgs, "own task").as_deref(),
            Some("own answer")
        );
        assert_eq!(
            reply_after(&msgs, "[round-table] q").as_deref(),
            Some("my take")
        );
        assert_eq!(reply_after(&msgs, "never sent"), None);
        let aborted = vec![json!({"role": "user", "content": "q"})];
        assert_eq!(reply_after(&aborted, "q").as_deref(), Some(""));
    }

    #[test]
    fn messages_carry_depth() {
        let h = h("worker", "reviewer", 2);
        assert!(task_message(&h).starts_with("[hand-off from worker · 2/3] do it"));
        assert!(
            reply_message(&h, "  looks fine ")
                .starts_with("[reply from reviewer · 2/3] looks fine")
        );
    }

    #[test]
    fn reply_after_reads_past_the_rate_limit_nudge() {
        let msgs = vec![
            json!({"role": "user", "content": "task"}),
            json!({"role": "user", "content": RETRY_NUDGE}),
            json!({"role": "assistant", "content": [{"type": "text", "text": "done"}]}),
            json!({"role": "user", "content": "next"}),
            json!({"role": "assistant", "content": [{"type": "text", "text": "other"}]}),
        ];
        assert_eq!(reply_after(&msgs, "task").as_deref(), Some("done"));
    }
}
