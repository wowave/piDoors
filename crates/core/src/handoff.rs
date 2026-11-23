//! Hand-offs: one agent giving a task to another and getting the reply back.
//!
//! A hand-off is a directed edge `from → to` with a depth. The reply to a
//! hand-off is itself posted into `from`'s session, which (if `from` then
//! delegates again) continues the chain; the chain is cut at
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

/// Hand-offs in flight, per target agent. A target may be busy when a
/// hand-off arrives; the task is queued (follow-up) and completes on the
/// settle of *its* run, so each entry remembers whether its run started.
#[derive(Debug, Default)]
pub struct Tracker {
    queues: std::collections::HashMap<String, Vec<(Handoff, bool)>>,
}

impl Tracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue a hand-off for `to`. `started` is whether its run is already
    /// running (the target was idle).
    pub fn push(&mut self, h: Handoff, started: bool) {
        self.queues
            .entry(h.to.clone())
            .or_default()
            .push((h, started));
    }

    /// A run started for `agent`: the first queued hand-off not yet started
    /// belongs to it.
    pub fn on_start(&mut self, agent: &str) {
        if let Some(q) = self.queues.get_mut(agent)
            && let Some(e) = q.iter_mut().find(|(_, s)| !s)
        {
            e.1 = true;
        }
    }

    /// The run for `agent` settled: complete the first started hand-off.
    pub fn on_settled(&mut self, agent: &str) -> Option<Handoff> {
        let q = self.queues.get_mut(agent)?;
        let idx = q.iter().position(|(_, s)| *s)?;
        Some(q.remove(idx).0)
    }

    pub fn pending(&self, agent: &str) -> usize {
        self.queues.get(agent).map_or(0, Vec::len)
    }

    pub fn is_empty(&self) -> bool {
        self.queues.values().all(Vec::is_empty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn queue_completes_in_order_and_only_started_runs() {
        let mut t = Tracker::new();
        t.push(h("worker", "reviewer", 1), false); // reviewer busy
        t.push(h("worker", "reviewer", 1), false);
        assert_eq!(
            t.on_settled("reviewer"),
            None,
            "the busy run belongs to someone else"
        );
        t.on_start("reviewer");
        t.on_start("reviewer");
        let a = t.on_settled("reviewer").unwrap();
        let b = t.on_settled("reviewer").unwrap();
        assert_ne!(a.id, b.id);
        assert!(t.is_empty());
        assert_eq!(t.pending("reviewer"), 0);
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
}
