//! Turning pi events into what the chat pane shows.
//!
//! Every agent keeps a [`Transcript`]: an ordered list of [`Block`]s. Events
//! are folded into blocks incrementally so text streams in token by token;
//! `message_end` replaces the streamed content with pi's authoritative copy.

use std::collections::HashMap;

use ratatui::text::Line;
use serde_json::Value;

use crate::theme::Theme;

/// Status of a tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warning,
    Error,
}

/// One displayable item in the chat pane.
#[derive(Debug, Clone, PartialEq)]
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

impl Block {
    /// Height in terminal rows at the given width, including the blank row
    /// after each block.
    pub fn height(&self, width: u16, theme: &Theme) -> usize {
        self.render(width, theme).len() + 1
    }

    /// Render into styled lines.
    pub fn render<'a>(&self, width: u16, theme: &Theme) -> Vec<Line<'a>> {
        let width = width.max(8) as usize;
        match self {
            Block::User { text } => {
                let mut lines = Vec::new();
                for (i, para) in text.split('\n').enumerate() {
                    let wrapped = wrap(para, width.saturating_sub(2));
                    for (j, l) in wrapped.into_iter().enumerate() {
                        let prefix = if i == 0 && j == 0 { "▸ " } else { "  " };
                        lines.push(Line::styled(format!("{prefix}{l}"), theme.user));
                    }
                }
                lines
            }
            Block::Assistant { text, streaming } => {
                let mut text = text.clone();
                if *streaming {
                    text.push('▌');
                }
                theme.markdown(&text, width)
            }
            Block::Thinking { text } if text.trim().is_empty() => Vec::new(),
            Block::Thinking { text } => {
                let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
                let budget = width.saturating_sub("  ∙ thinking: ".len());
                let ell = if has_more_width(first, budget) {
                    "…"
                } else {
                    ""
                };
                vec![Line::styled(
                    format!(
                        "  ∙ thinking: {}{ell}",
                        cut_to_width(first, budget.saturating_sub(ell.len()))
                    ),
                    theme.muted,
                )]
            }
            Block::Tool {
                name,
                args,
                status,
                duration_ms,
                result,
                expanded,
                ..
            } => {
                let mut head = format!("  {} {name}", status.glyph());
                if !args.is_empty() {
                    head.push(' ');
                    head.push_str(truncate(
                        args,
                        width.saturating_sub(head.chars().count() + 2),
                    ));
                }
                if let Some(ms) = duration_ms {
                    head.push_str(&format!(" — {}", theme.duration(*ms)));
                }
                let mut lines = vec![Line::styled(head, theme.tool(*status))];
                if *expanded && !result.is_empty() {
                    let cap = 40;
                    for l in result.lines().take(cap) {
                        for w in wrap(l, width.saturating_sub(6)) {
                            lines.push(Line::styled(format!("      {w}"), theme.muted));
                        }
                    }
                    let total = result.lines().count();
                    if total > cap {
                        lines.push(Line::styled(
                            format!("      … {} more lines", total - cap),
                            theme.muted,
                        ));
                    }
                }
                lines
            }
            Block::Notice { level, text } => {
                let style = theme.notice(*level);
                let mut lines = Vec::new();
                for l in text.lines() {
                    for w in wrap(l, width.saturating_sub(6)) {
                        lines.push(Line::styled(format!("  ┆ {w}"), style));
                    }
                }
                lines
            }
        }
    }
}

/// Ordered blocks for one agent plus a lookup from tool-call id to block.
#[derive(Debug, Default)]
pub struct Transcript {
    pub blocks: Vec<Block>,
    tool_index: HashMap<String, usize>,
    /// Index of the assistant block currently streaming, if any.
    streaming: Option<usize>,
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
                            // Thinking goes into its own collapsed block before
                            // the text, created on first delta.
                            let needs_new =
                                !matches!(self.blocks.last(), Some(Block::Thinking { .. }));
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
                            }
                            if let Some(Block::Thinking { text }) = self.blocks.last_mut() {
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
                match role(msg) {
                    Some("assistant") => {
                        // Replace streamed blocks for this message with authoritative content.
                        let start = self.streaming.map(|i| {
                            // Include a thinking block that directly precedes the text.
                            if i > 0 && matches!(self.blocks[i - 1], Block::Thinking { .. }) {
                                i - 1
                            } else {
                                i
                            }
                        });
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
                                        let text = part
                                            .get("thinking")
                                            .and_then(Value::as_str)
                                            .unwrap_or("");
                                        if !text.trim().is_empty() {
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
                        // results are shown on the tool blocks.
                        if !text.trim().is_empty() {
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
                self.notice(Level::Warning, format!("retry {attempt}/{max}: {msg}"));
            }
            "auto_retry_end" if ev.get("success").and_then(Value::as_bool) == Some(false) => {
                let msg = ev
                    .get("finalError")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error");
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
                    if !text.trim().is_empty() {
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

fn cut_to_width(s: &str, width: usize) -> &str {
    &s[..cut_at_width(s, width)]
}

fn has_more_width(s: &str, width: usize) -> bool {
    unicode_width::UnicodeWidthStr::width(s) > width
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
}
