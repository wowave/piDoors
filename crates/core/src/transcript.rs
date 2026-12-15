//! Turning pi events into what a chat view shows.
//!
//! Every agent keeps a [`Transcript`]: an ordered list of [`Block`]s. Events
//! are folded into blocks incrementally so text streams in token by token;
//! `message_end` replaces the streamed content with pi's authoritative copy.
//! Pure data: the TUI and the web GUI both render these blocks their own way.

use std::collections::HashMap;

use serde::Serialize;
use serde_json::Value;

/// Status of a tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Running,
    Ok,
    Error,
    Skipped,
}

impl ToolStatus {
    pub fn glyph(self) -> &'static str {
        match self {
            ToolStatus::Running => "⏳",
            ToolStatus::Ok => "✅",
            ToolStatus::Error => "❌",
            ToolStatus::Skipped => "⏭️",
        }
    }
}

/// Severity of a system notice (hand-offs, errors, retries).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Info,
    Warning,
    Error,
}

/// Whether a provider error says "too many requests".
pub fn is_rate_limit(error: &str) -> bool {
    let e = error.to_lowercase();
    e.contains("429")
        || e.contains("rate limit")
        || e.contains("rate_limit")
        || e.contains("too many requests")
        || e.contains("速率限制")
}

/// A provider error in plain words where pidoors knows what it means.
pub fn friendly_error(error: &str) -> String {
    if is_rate_limit(error) {
        "the model provider is rate-limiting this account (too many requests at once)".into()
    } else {
        error.to_string()
    }
}

/// One displayable item in the chat pane.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    /// What the user typed.
    User { text: String },
    /// Assistant prose, rendered as Markdown. `streaming` while deltas arrive.
    Assistant { text: String, streaming: bool },
    /// Assistant reasoning; shown collapsed unless expanded.
    Thinking { text: String },
    /// One tool call: a single line unless expanded.
    Tool {
        id: String,
        name: String,
        args: String,
        status: ToolStatus,
        duration_ms: Option<u64>,
        result: String,
        expanded: bool,
    },
    /// Orchestrator-level message: errors, retries, hand-offs.
    Notice { level: Level, text: String },
}

/// Ordered blocks for one agent plus a lookup from tool-call id to block.
#[derive(Debug, Default)]
pub struct Transcript {
    pub blocks: Vec<Block>,
    tool_index: HashMap<String, usize>,
    /// Index of the assistant block currently streaming, if any.
    streaming: Option<usize>,
    /// Final text of the last finished assistant message: the reply to a
    /// hand-off.
    pub last_reply: Option<String>,
    /// The run's single thinking block: all reasoning of one run (which may
    /// span many LLM calls) is folded into it instead of one block per step.
    run_thinking: Option<usize>,
}

impl Transcript {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, block: Block) {
        self.blocks.push(block);
    }

    pub fn notice(&mut self, level: Level, text: impl Into<String>) {
        self.blocks.push(Block::Notice {
            level,
            text: text.into(),
        });
    }

    /// Fold one pi session event into the transcript.
    pub fn apply(&mut self, ev: &Value) {
        let kind = ev.get("type").and_then(Value::as_str).unwrap_or("");
        if kind == "agent_start" {
            self.run_thinking = None;
        }
        match kind {
            "message_start" => {
                let msg = ev.get("message");
                if role(msg) == Some("assistant") {
                    // A new assistant message begins; previous streaming one is
                    // already final (multi-turn runs emit one per LLM call).
                    if let Some(i) = self.streaming.take()
                        && let Block::Assistant { streaming, .. } = &mut self.blocks[i]
                    {
                        *streaming = false;
                    }
                    self.blocks.push(Block::Assistant {
                        text: String::new(),
                        streaming: true,
                    });
                    self.streaming = Some(self.blocks.len() - 1);
                }
            }
            "message_update" => {
                let inner = ev.get("assistantMessageEvent").unwrap_or(&Value::Null);
                let t = inner.get("type").and_then(Value::as_str).unwrap_or("");
                match t {
                    "text_delta" | "thinking_delta" => {
                        let delta = inner.get("delta").and_then(Value::as_str).unwrap_or("");
                        if t == "text_delta" {
                            if let Some(i) = self.streaming
                                && let Block::Assistant { text, .. } = &mut self.blocks[i]
                            {
                                text.push_str(delta);
                            }
                        } else {
                            // All thinking of a run goes into one collapsed block,
                            // created on the first delta of the run and placed
                            // before the run's first text.
                            let existing = self.run_thinking.filter(|&i| {
                                matches!(self.blocks.get(i), Some(Block::Thinking { .. }))
                            });
                            let needs_new = existing.is_none();
                            if needs_new {
                                // Keep it ahead of the (possibly empty) streaming text block.
                                let at = self.streaming.unwrap_or(self.blocks.len());
                                self.blocks.insert(
                                    at,
                                    Block::Thinking {
                                        text: String::new(),
                                    },
                                );
                                if let Some(s) = &mut self.streaming {
                                    *s += 1;
                                }
                                self.reindex_tools_from(at);
                                self.run_thinking = Some(at);
                            }
                            let i = self.run_thinking.expect("set above");
                            if let Some(Block::Thinking { text }) = self.blocks.get_mut(i) {
                                if !text.is_empty() && !text.ends_with('\n') {
                                    text.push('\n');
                                }
                                text.push_str(delta);
                            }
                        }
                    }
                    "toolcall_end" | "toolcall_start" => {
                        let tc = inner.get("toolCall");
                        let id = tc
                            .and_then(|t| t.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if id.is_empty() {
                            return;
                        }
                        if self.tool_index.contains_key(&id) {
                            return;
                        }
                        let name = tc
                            .and_then(|t| t.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("?")
                            .to_string();
                        let args = summarize_args(tc.and_then(|t| t.get("arguments")));
                        self.blocks.push(Block::Tool {
                            id: id.clone(),
                            name,
                            args,
                            status: ToolStatus::Running,
                            duration_ms: None,
                            result: String::new(),
                            expanded: false,
                        });
                        self.tool_index.insert(id, self.blocks.len() - 1);
                    }
                    _ => {}
                }
            }
            "message_end" => {
                let msg = ev.get("message");
                if role(msg) == Some("assistant") {
                    let text = msg
                        .and_then(|m| m.get("content"))
                        .and_then(Value::as_array)
                        .map(|parts| {
                            parts
                                .iter()
                                .filter(|p| p.get("type").and_then(Value::as_str) == Some("text"))
                                .filter_map(|p| p.get("text").and_then(Value::as_str))
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                        .unwrap_or_default();
                    if !text.trim().is_empty() {
                        self.last_reply = Some(text);
                    }
                }
                match role(msg) {
                    Some("assistant") => {
                        // Replace streamed blocks for this message with authoritative content.
                        let start = self.streaming;
                        if let Some(s) = start {
                            let end = self.blocks.len();
                            // Preserve tool blocks (they may still be executing) by keeping them.
                            let kept: Vec<Block> = self
                                .blocks
                                .drain(..)
                                .take(end)
                                .enumerate()
                                .filter(|(i, b)| *i < s || matches!(b, Block::Tool { .. }))
                                .map(|(_, b)| b)
                                .collect();
                            self.blocks = kept;
                        }
                        let content = msg.and_then(|m| m.get("content")).and_then(Value::as_array);
                        if let Some(content) = content {
                            for part in content {
                                match part.get("type").and_then(Value::as_str) {
                                    Some("text") => {
                                        let text =
                                            part.get("text").and_then(Value::as_str).unwrap_or("");
                                        if !text.trim().is_empty() {
                                            self.blocks.push(Block::Assistant {
                                                text: text.to_string(),
                                                streaming: false,
                                            });
                                        }
                                    }
                                    Some("thinking") => {
                                        // Reasoning was streamed into the run's thinking
                                        // block already; a late subscriber (resume) has none.
                                        let text = part
                                            .get("thinking")
                                            .and_then(Value::as_str)
                                            .unwrap_or("");
                                        if !text.trim().is_empty() && self.run_thinking.is_none() {
                                            self.blocks.push(Block::Thinking {
                                                text: text.to_string(),
                                            });
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        self.streaming = None;
                        self.reindex_tools();
                    }
                    Some("user") => {
                        let text = msg
                            .and_then(|m| m.get("content"))
                            .map(content_text)
                            .unwrap_or_default();
                        // Skip empty tool-result-only user messages; their
                        // results are shown on the tool blocks. A shell may
                        // have shown the user's line already (the web GUI
                        // does, for immediacy); the echo must not duplicate it.
                        if !text.trim().is_empty()
                            && text.trim() != crate::handoff::RETRY_NUDGE
                            && !matches!(self.blocks.last(), Some(Block::User { text: t }) if *t == text)
                        {
                            self.push(Block::User { text });
                        }
                    }
                    _ => {}
                }
            }
            "tool_execution_start" => {
                if let Some(i) = self.tool_index.get(id_of(ev, "toolCallId")).copied()
                    && let Block::Tool { status, .. } = &mut self.blocks[i]
                {
                    *status = ToolStatus::Running;
                }
            }
            "tool_execution_end" => {
                if let Some(i) = self.tool_index.get(id_of(ev, "toolCallId")).copied() {
                    let ms = ev.get("durationMs").and_then(Value::as_u64);
                    let is_err = ev.get("isError").and_then(Value::as_bool).unwrap_or(false);
                    let result = summarize_result(ev.get("result"));
                    if let Block::Tool {
                        status,
                        duration_ms,
                        result: r,
                        ..
                    } = &mut self.blocks[i]
                    {
                        *status = if is_err {
                            ToolStatus::Error
                        } else {
                            ToolStatus::Ok
                        };
                        *duration_ms = ms;
                        *r = result;
                    }
                }
            }
            "auto_retry_start" => {
                let attempt = ev.get("attempt").and_then(Value::as_u64).unwrap_or(0);
                let max = ev.get("maxAttempts").and_then(Value::as_u64).unwrap_or(0);
                let msg = ev.get("errorMessage").and_then(Value::as_str).unwrap_or("");
                let msg = friendly_error(msg);
                self.notice(Level::Warning, format!("retry {attempt}/{max}: {msg}"));
            }
            "auto_retry_end" if ev.get("success").and_then(Value::as_bool) == Some(false) => {
                let msg = ev
                    .get("finalError")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error");
                let msg = friendly_error(msg);
                self.notice(Level::Error, format!("gave up after retries: {msg}"));
            }
            "extension_error" => {
                let msg = ev.get("error").map(|v| v.to_string()).unwrap_or_default();
                self.notice(Level::Error, format!("extension error: {msg}"));
            }
            _ => {}
        }
    }

    fn reindex_tools(&mut self) {
        self.tool_index.clear();
        for (i, b) in self.blocks.iter().enumerate() {
            if let Block::Tool { id, .. } = b {
                self.tool_index.insert(id.clone(), i);
            }
        }
    }

    fn reindex_tools_from(&mut self, at: usize) {
        let mut map: Vec<(String, usize)> = self
            .tool_index
            .drain()
            .map(|(k, i)| (k, if i >= at { i + 1 } else { i }))
            .collect();
        map.sort();
        self.tool_index = map.into_iter().collect();
    }

    /// Rebuild from a `get_messages` transcript (used after a Lagged error or
    /// on session resume). Historical content only; no streaming state.
    pub fn from_messages(messages: &[Value]) -> Self {
        let mut t = Transcript::new();
        // Tool results arrive in the *next* user message; collect them first.
        let mut results: HashMap<String, (bool, String)> = HashMap::new();
        for m in messages {
            if role(Some(m)) != Some("user") {
                continue;
            }
            if let Some(Value::Array(parts)) = m.get("content") {
                for p in parts {
                    if p.get("type").and_then(Value::as_str) == Some("toolResult") {
                        let id = p
                            .get("toolCallId")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let is_err = p.get("isError").and_then(Value::as_bool).unwrap_or(false);
                        results.insert(id, (!is_err, summarize_result(p.get("content"))));
                    }
                }
            }
        }
        for m in messages {
            let content = m.get("content");
            match role(Some(m)) {
                Some("user") => {
                    let text = content.map(content_text).unwrap_or_default();
                    if !text.trim().is_empty() && text.trim() != crate::handoff::RETRY_NUDGE {
                        t.push(Block::User { text });
                    }
                }
                Some("assistant") => {
                    if let Some(Value::Array(parts)) = content {
                        for part in parts {
                            match part.get("type").and_then(Value::as_str) {
                                Some("text") => {
                                    let text =
                                        part.get("text").and_then(Value::as_str).unwrap_or("");
                                    if !text.trim().is_empty() {
                                        t.push(Block::Assistant {
                                            text: text.to_string(),
                                            streaming: false,
                                        });
                                    }
                                }
                                Some("thinking") => {
                                    let text =
                                        part.get("thinking").and_then(Value::as_str).unwrap_or("");
                                    if !text.trim().is_empty() {
                                        t.push(Block::Thinking {
                                            text: text.to_string(),
                                        });
                                    }
                                }
                                Some("toolCall") => {
                                    let id = part
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_string();
                                    let name = part
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .unwrap_or("?")
                                        .to_string();
                                    let args = summarize_args(part.get("arguments"));
                                    let (ok, result) =
                                        results.get(&id).cloned().unwrap_or((true, String::new()));
                                    t.push(Block::Tool {
                                        id,
                                        name,
                                        args,
                                        status: if ok {
                                            ToolStatus::Ok
                                        } else {
                                            ToolStatus::Error
                                        },
                                        duration_ms: None,
                                        result,
                                        expanded: false,
                                    });
                                }
                                _ => {}
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        // One thinking block per run when rebuilding from history too.
        let mut merged: Vec<Block> = Vec::new();
        for b in t.blocks {
            match (merged.last_mut(), b) {
                (Some(Block::Thinking { text: prev }), Block::Thinking { text }) => {
                    prev.push('\n');
                    prev.push_str(&text);
                }
                (_, b) => merged.push(b),
            }
        }
        t.blocks = merged;
        t.reindex_tools();
        t
    }

    /// Toggle expansion of the tool block at `idx`, if it is one.
    pub fn toggle_expand(&mut self, idx: usize) -> bool {
        if let Some(Block::Tool { expanded, .. }) = self.blocks.get_mut(idx) {
            *expanded = !*expanded;
            true
        } else {
            false
        }
    }
}

fn role(msg: Option<&Value>) -> Option<&str> {
    msg.and_then(|m| m.get("role")).and_then(Value::as_str)
}

fn id_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// User-message content is a string or an array of parts.
fn content_text(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Short one-line summary of tool arguments: up to three scalar key/values.
pub fn summarize_args(args: Option<&Value>) -> String {
    let Some(args) = args else {
        return String::new();
    };
    match args {
        Value::String(s) => truncate(s, 80).to_string(),
        Value::Object(o) => {
            let mut parts: Vec<String> = o
                .iter()
                .filter_map(|(k, v)| match v {
                    Value::String(s) => Some(format!("{k}={:?}", truncate(s.trim(), 60))),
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

/// Result text for the expanded view: the text content of a tool result.
pub fn summarize_result(result: Option<&Value>) -> String {
    let Some(r) = result else {
        return String::new();
    };
    match r {
        Value::String(s) => truncate(s, 4000).to_string(),
        Value::Object(_) => r
            .get("content")
            .and_then(Value::as_array)
            .map(|parts| {
                parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_else(|| truncate(&r.to_string(), 2000).to_string()),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    }
}

pub fn truncate(s: &str, n: usize) -> &str {
    if s.chars().count() <= n {
        s
    } else {
        let end = s
            .char_indices()
            .nth(n.saturating_sub(1))
            .map(|(i, _)| i)
            .unwrap_or(s.len());
        &s[..end]
    }
}

/// Greedy wrap on a display-width budget. Respects wide characters; breaks
/// long words at the budget.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![text.to_string()];
    }
    let mut out = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        let mut used = 0usize;
        for word in para.split(' ') {
            if word.is_empty() && line.is_empty() {
                continue;
            }
            let w = unicode_width::UnicodeWidthStr::width(word);
            // A word on its own line that is still too wide: hard-break it.
            if w > width && line.is_empty() {
                let mut rest = word;
                while unicode_width::UnicodeWidthStr::width(rest) > width {
                    let cut = cut_at_width(rest, width);
                    out.push(rest[..cut].to_string());
                    rest = &rest[cut..];
                }
                line.push_str(rest);
                used = unicode_width::UnicodeWidthStr::width(rest);
                continue;
            }
            let sep = usize::from(!line.is_empty());
            if used + sep + w > width && !line.is_empty() {
                out.push(std::mem::take(&mut line));
                // Word longer than a line: hard-break it.
                let mut rest = word;
                while unicode_width::UnicodeWidthStr::width(rest) > width {
                    let cut = cut_at_width(rest, width);
                    out.push(rest[..cut].to_string());
                    rest = &rest[cut..];
                }
                line.push_str(rest);
                used = unicode_width::UnicodeWidthStr::width(rest);
                continue;
            }
            if sep == 1 {
                line.push(' ');
            }
            line.push_str(word);
            used += sep + w;
        }
        out.push(line);
    }
    out
}

fn cut_at_width(s: &str, width: usize) -> usize {
    let mut used = 0;
    for (i, ch) in s.char_indices() {
        let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > width {
            return i;
        }
        used += w;
    }
    s.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(v: Value) -> Value {
        v
    }

    #[test]
    fn streams_then_finalizes_assistant_message() {
        let mut t = Transcript::new();
        t.apply(&ev(
            json!({"type":"message_start","message":{"role":"user","content":"hi"}}),
        ));
        t.apply(&ev(
            json!({"type":"message_end","message":{"role":"user","content":"hi"}}),
        ));
        t.apply(&ev(
            json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
        ));
        t.apply(&ev(json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"Hel"}})));
        t.apply(&ev(json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"lo **world**"}})));
        assert!(
            matches!(&t.blocks[1], Block::Assistant{text, streaming:true} if text == "Hello **world**")
        );
        t.apply(&ev(json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"Hello **world**!"}]}})));
        assert!(
            matches!(&t.blocks[1], Block::Assistant{text, streaming:false} if text == "Hello **world**!")
        );
        assert_eq!(t.blocks.len(), 2);
    }

    #[test]
    fn tool_call_lifecycle_and_expansion() {
        let mut t = Transcript::new();
        t.apply(&ev(json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_end","toolCall":{"id":"c1","name":"read","arguments":{"path":"a.rs"}}}})));
        t.apply(&ev(json!({"type":"tool_execution_end","toolCallId":"c1","toolName":"read","result":{"content":[{"type":"text","text":"line1\nline2"}]},"isError":false,"durationMs":12})));
        let Block::Tool {
            status,
            duration_ms,
            result,
            expanded,
            ..
        } = &t.blocks[0]
        else {
            panic!("expected tool block: {:?}", t.blocks);
        };
        assert_eq!(*status, ToolStatus::Ok);
        assert_eq!(*duration_ms, Some(12));
        assert!(result.contains("line1"));
        assert!(!*expanded);
        assert!(t.toggle_expand(0));
        assert!(matches!(&t.blocks[0], Block::Tool { expanded: true, .. }));
        // A duplicate toolcall_start must not add a second block.
        t.apply(&ev(json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_start","toolCall":{"id":"c1","name":"read"}}})));
        assert_eq!(t.blocks.len(), 1);
    }

    #[test]
    fn user_message_with_only_tool_results_is_hidden() {
        let mut t = Transcript::new();
        t.apply(&ev(json!({"type":"message_end","message":{"role":"user","content":[{"type":"toolResult","toolCallId":"c1","content":[]}]}})));
        assert!(t.blocks.is_empty());
    }

    #[test]
    fn thinking_is_folded_into_one_block_per_run() {
        let mut t = Transcript::new();
        t.apply(&ev(json!({"type":"agent_start"})));
        // Three LLM calls in one run, each with reasoning and a tool call.
        for n in 0..3 {
            t.apply(&ev(
                json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
            ));
            t.apply(&ev(json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","delta":format!("step {n}")}})));
            t.apply(&ev(json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_end","toolCall":{"id":format!("c{n}"),"name":"bash","arguments":{"command":"ls"}}}})));
            t.apply(&ev(json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"thinking","thinking":format!("step {n}")},{"type":"toolCall","id":format!("c{n}"),"name":"bash","arguments":{"command":"ls"}}]}})));
            t.apply(&ev(json!({"type":"message_end","message":{"role":"user","content":[{"type":"toolResult","toolCallId":format!("c{n}"),"content":[]}]}})));
        }
        let thinking = t
            .blocks
            .iter()
            .filter(|b| matches!(b, Block::Thinking { .. }))
            .count();
        assert_eq!(thinking, 1, "{:?}", t.blocks);
        let Block::Thinking { text } = &t.blocks[0] else {
            panic!()
        };
        assert_eq!(text, "step 0\nstep 1\nstep 2");
        assert_eq!(
            t.blocks
                .iter()
                .filter(|b| matches!(b, Block::Tool { .. }))
                .count(),
            3
        );
        // A new run gets its own block.
        t.apply(&ev(json!({"type":"agent_start"})));
        t.apply(&ev(
            json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
        ));
        t.apply(&ev(json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","delta":"again"}})));
        assert_eq!(
            t.blocks
                .iter()
                .filter(|b| matches!(b, Block::Thinking { .. }))
                .count(),
            2
        );
    }

    #[test]
    fn from_messages_merges_consecutive_thinking() {
        let msgs = vec![
            json!({"role":"user","content":"go"}),
            json!({"role":"assistant","content":[{"type":"thinking","thinking":"a"}]}),
            json!({"role":"assistant","content":[{"type":"thinking","thinking":"b"},{"type":"text","text":"done"}]}),
        ];
        let t = Transcript::from_messages(&msgs);
        assert_eq!(
            t.blocks
                .iter()
                .filter(|b| matches!(b, Block::Thinking { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn thinking_precedes_text() {
        let mut t = Transcript::new();
        t.apply(&ev(
            json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
        ));
        t.apply(&ev(json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","delta":"hmm"}})));
        t.apply(&ev(json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"answer"}})));
        assert!(matches!(t.blocks[0], Block::Thinking { .. }));
        assert!(matches!(t.blocks[1], Block::Assistant { .. }));
    }

    #[test]
    fn rebuilds_from_messages() {
        let msgs = vec![
            json!({"role":"user","content":"read it"}),
            json!({"role":"assistant","content":[{"type":"toolCall","id":"c1","name":"read","arguments":{"path":"x"}}]}),
            json!({"role":"user","content":[{"type":"toolResult","toolCallId":"c1","content":[{"type":"text","text":"body"}],"isError":false}]}),
            json!({"role":"assistant","content":[{"type":"text","text":"done"}]}),
        ];
        let t = Transcript::from_messages(&msgs);
        assert_eq!(t.blocks.len(), 3);
        assert!(
            matches!(&t.blocks[1], Block::Tool{status: ToolStatus::Ok, result, ..} if result == "body")
        );
    }

    #[test]
    fn wrap_respects_width() {
        assert_eq!(wrap("aaa bbb c", 7), ["aaa bbb", "c"]);
        assert_eq!(
            wrap("abcdefghijklmnop", 5),
            ["abcde", "fghij", "klmno", "p"]
        );
        assert_eq!(wrap("", 10), [""]);
    }

    #[test]
    fn rate_limit_errors_are_recognised_and_reworded() {
        let zhipu = r#"429: {"code":"1302","message":"您的账户已达到速率限制，请您控制请求频率"}"#;
        assert!(is_rate_limit(zhipu));
        assert!(is_rate_limit("Rate limit exceeded"));
        assert!(!is_rate_limit("500 internal error"));
        assert!(friendly_error(zhipu).contains("rate-limiting"));
        assert_eq!(friendly_error("boom"), "boom");
    }
}
