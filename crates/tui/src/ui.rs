//! Drawing: agent list on the left, chat on the right, input and footer below.

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, ListState, Padding, Paragraph},
};
use unicode_width::UnicodeWidthStr;

use crate::{
    app::{AgentRow, App},
    theme::Theme,
};

/// Left pane width in columns (spec: ~30/70 split at 80–100 cols).
pub const LEFT_WIDTH: u16 = 26;

pub fn draw(app: &mut App, frame: &mut Frame<'_>) {
    let area = frame.area();
    let theme = app.theme.clone();

    let help_h = if app.help_visible {
        (app.help_lines().len() as u16 + 2).min(area.height.saturating_sub(8))
    } else {
        0
    };
    let v = Layout::vertical([
        Constraint::Min(6),
        Constraint::Length(help_h),
        Constraint::Length(3),
        Constraint::Length(1),
    ])
    .split(area);
    let (main, help, input, footer) = (v[0], v[1], v[2], v[3]);

    let left_w = LEFT_WIDTH.min(main.width.saturating_sub(30));
    let h = Layout::horizontal([Constraint::Length(left_w), Constraint::Min(10)]).split(main);
    let (left, right) = (h[0], h[1]);

    draw_agents(app, frame, left, &theme);
    let toast = draw_chat(app, frame, right, &theme);
    if help_h > 0 {
        draw_help(app, frame, help, &theme);
    }
    draw_input(app, frame, input, &theme, toast);
    draw_footer(app, frame, footer, &theme);
}

fn draw_agents(app: &mut App, frame: &mut Frame<'_>, area: Rect, theme: &Theme) {
    let rows: Vec<AgentRow> = app.rows.clone();
    let mut items: Vec<ListItem<'static>> = Vec::with_capacity(rows.len() * 2);
    for r in &rows {
        let marker = if r.unread {
            Span::styled("● ", theme.unread)
        } else if r.running {
            Span::styled("▸ ", theme.running)
        } else {
            Span::raw("  ")
        };
        let avatar = r
            .avatar
            .as_deref()
            .map(|a| format!("{a} "))
            .unwrap_or_default();
        let name = Span::styled(
            format!("{avatar}{:<12}", r.name),
            theme.text.add_modifier(Modifier::BOLD),
        );
        let state = if r.running {
            Span::styled("⟳", theme.running)
        } else {
            Span::raw(" ")
        };
        items.push(ListItem::from(Line::from(vec![marker, name, state])));
        let meta = Span::styled(
            format!(
                "  {}{}",
                shorten_model(r.model.as_deref().unwrap_or("default")),
                r.total_tokens
                    .map(|t| format!(" ·{}", compact(t)))
                    .unwrap_or_default()
            ),
            theme.muted,
        );
        items.push(ListItem::from(Line::from(vec![meta])));
    }
    // No border on the right: the chat pane's own left border is the one
    // column that separates the panes. One column of padding instead.
    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::NONE)
                .padding(Padding::new(0, 1, 0, 0))
                .title(Span::styled(" agents ", theme.muted)),
        )
        .highlight_style(Style::default().bg(theme.selected_bg))
        .highlight_symbol(">");
    let mut state = ListState::default().with_selected(Some(app.selected * 2));
    frame.render_stateful_widget(list, area, &mut state);
}

fn shorten_model(m: &str) -> String {
    let name = m.rsplit('/').next().unwrap_or(m);
    if name.chars().count() > 16 {
        format!("{}…", name.chars().take(15).collect::<String>())
    } else {
        name.to_string()
    }
}

/// Draw the chat pane; returns a toast line to show in the input area.
fn draw_chat(app: &mut App, frame: &mut Frame<'_>, area: Rect, theme: &Theme) -> Option<String> {
    let name = app.selected_name().to_string();
    let row = app.rows[app.selected].clone();
    let team = app
        .team_title
        .as_ref()
        .map(|t| Span::styled(format!(" · {t} "), theme.muted))
        .unwrap_or_default();
    let title = Line::from(vec![
        Span::styled(format!(" {name} "), theme.selected),
        team,
        Span::styled(
            if row.running { " ⟳" } else { "" },
            theme.running.add_modifier(Modifier::SLOW_BLINK),
        ),
        Span::styled(format!("  {}", footer_status(&row)), theme.muted),
    ]);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(theme.border_focus)
        .title(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let (lines, map) = app
        .views
        .get_mut(&name)
        .expect("view")
        .lines(inner.width, theme);
    app.clamp_scroll(lines.len(), inner.height as usize);
    let scroll = app.views[&name].scroll;
    let (total, h) = (lines.len(), inner.height as usize);

    let mut start = if scroll.from_bottom == 0 {
        total.saturating_sub(h)
    } else {
        total
            .saturating_sub(scroll.from_bottom)
            .max(h)
            .saturating_sub(h)
    };
    if let Some(sel) = scroll.selected
        && let Some((_, bs, bh)) = map.get(sel)
    {
        let (bs, bh) = (*bs, (*bh).max(1));
        if bs < start || bs + bh > start + h {
            start = bs.saturating_sub(h / 3).min(total.saturating_sub(h));
        }
    }
    let end = (start + h).min(total);
    let mut window: Vec<Line<'static>> = lines[start..end].to_vec();
    if let Some(sel) = scroll.selected
        && let Some((_, bs, bh)) = map.get(sel)
    {
        let sel_style = Style::default().bg(theme.selected_bg);
        let (lo, hi) = (*bs, bs + (*bh).max(1));
        for (i, l) in window.iter_mut().enumerate() {
            if (lo..hi).contains(&(start + i)) {
                for sp in l.spans.iter_mut() {
                    sp.style = sp.style.patch(sel_style);
                }
            }
        }
    }
    frame.render_widget(Paragraph::new(window), inner);

    let following = scroll.from_bottom == 0 || total <= h;
    if let Some((t, since)) = &app.toast
        && since.elapsed() < std::time::Duration::from_secs(4)
    {
        return Some(t.clone());
    }
    if !following {
        return Some(format!("↑ {}/{} · End to follow", start + 1, total));
    }
    None
}

fn footer_status(r: &AgentRow) -> String {
    let mut parts = vec![shorten_model(r.model.as_deref().unwrap_or("default"))];
    match r.total_tokens {
        Some(t) => {
            let mut s = format!("{} tokens", compact(t));
            if let Some(p) = r.context_pct() {
                s.push_str(&format!(" · {p}% ctx"));
            }
            parts.push(s);
        }
        None => parts.push("fresh".into()),
    }
    if let Some(c) = r.cost_usd
        && c > 0.0
    {
        parts.push(format!("${c:.3}"));
    }
    parts.join(" · ")
}

fn compact(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 10_000 {
        format!("{}k", n / 1000)
    } else if n >= 1000 {
        format!("{:.1}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

fn draw_help(app: &App, frame: &mut Frame<'_>, area: Rect, theme: &Theme) {
    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(theme.border)
        .title(Span::styled(" help · /help to close ", theme.muted));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let lines: Vec<Line<'static>> = app
        .help_lines()
        .into_iter()
        .take(inner.height as usize)
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_input(app: &App, frame: &mut Frame<'_>, area: Rect, theme: &Theme, toast: Option<String>) {
    let name = app.selected_name().to_string();
    let editor = &app.views[&name].editor;
    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(theme.border);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if let Some(t) = toast {
        let l = Line::from(vec![Span::raw("  "), Span::styled(t, theme.warning)]);
        frame.render_widget(Paragraph::new(l), Rect { height: 1, ..inner });
    }
    let prompt = format!("{name} › ");
    let line = Line::from(vec![
        Span::styled(prompt.clone(), theme.input_prompt),
        Span::styled(editor.text().to_string(), theme.text),
    ]);
    let input_area = Rect {
        y: inner.y + inner.height.saturating_sub(1),
        height: 1,
        ..inner
    };
    frame.render_widget(Paragraph::new(line), input_area);
    let before = &editor.text()[..editor.cursor.min(editor.text().len())];
    let cx = inner.x
        + UnicodeWidthStr::width(prompt.as_str()) as u16
        + UnicodeWidthStr::width(before) as u16;
    frame.set_cursor_position((cx.min(inner.right().saturating_sub(1)), input_area.y));
}

fn draw_footer(app: &App, frame: &mut Frame<'_>, area: Rect, theme: &Theme) {
    let running = app.rows.iter().filter(|r| r.running).count();
    let started = app.rows.iter().filter(|r| r.started).count();
    let line = Line::from(vec![
        Span::styled(
            format!(
                " {} agents · {started} started · {running} running ",
                app.rows.len()
            ),
            theme.muted,
        ),
        Span::styled(
            "  ↑/↓ agents · Tab unread · Esc ×2 abort · Ctrl+↑/↓ block · /help ",
            theme.dim,
        ),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_numbers() {
        assert_eq!(compact(999), "999");
        assert_eq!(compact(1500), "1.5k");
        assert_eq!(compact(12_345), "12k");
        assert_eq!(compact(2_500_000), "2.5M");
    }

    #[test]
    fn shortens_long_model_names() {
        assert_eq!(shorten_model("openai/gpt-4o"), "gpt-4o");
        assert!(shorten_model("a-very-long-model-name-indeed").ends_with('…'));
    }
}
