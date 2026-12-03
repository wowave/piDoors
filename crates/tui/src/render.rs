//! Drawing one transcript block as terminal lines (Markdown via the theme).

use ratatui::text::Line;
use unicode_width::UnicodeWidthStr;

use pidoors_core::transcript::{Block, truncate, wrap};

use crate::theme::Theme;

/// Height in rows, including the blank row after the block.
pub fn height(block: &Block, width: u16, theme: &Theme) -> usize {
    render(block, width, theme).len() + 1
}

/// Render one block into styled lines.
pub fn render<'a>(block: &Block, width: u16, theme: &Theme) -> Vec<Line<'a>> {
    let width = width.max(8) as usize;
    match block {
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

fn cut_to_width(s: &str, width: usize) -> &str {
    &s[..cut_at_width(s, width)]
}

fn has_more_width(s: &str, width: usize) -> bool {
    UnicodeWidthStr::width(s) > width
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
