//! Colours. Follows the terminal: `PIDOORS_THEME=light|dark` wins, then the
//! `COLORFGBG` variable many terminals set (`fg;bg`), then dark.

use ratatui::style::{Color, Modifier, Style};
use tui_markdown::{Options, StyleSheet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Dark,
    Light,
}

impl Mode {
    /// Detect from the environment.
    pub fn detect() -> Self {
        if let Ok(v) = std::env::var("PIDOORS_THEME") {
            return match v.trim().to_ascii_lowercase().as_str() {
                "light" => Mode::Light,
                "dark" => Mode::Dark,
                _ => Mode::Dark,
            };
        }
        // e.g. "15;0" or "0;15" (foreground;background), background may be 0-255.
        if let Ok(v) = std::env::var("COLORFGBG")
            && let Some(bg) = v.rsplit(';').next().and_then(|b| b.parse::<u8>().ok())
        {
            let light = matches!(bg, 7 | 15) || (bg >= 224 && bg != 236);
            return if light { Mode::Light } else { Mode::Dark };
        }
        Mode::Dark
    }
}

/// All colours the UI uses, in one place.
#[derive(Debug, Clone)]
pub struct Theme {
    pub mode: Mode,
    pub text: Style,
    pub muted: Style,
    pub dim: Style,
    pub accent: Style,
    pub user: Style,
    pub border: Style,
    pub border_focus: Style,
    pub selected: Style,
    pub selected_bg: Color,
    pub running: Style,
    pub unread: Style,
    pub input_prompt: Style,
    pub error: Style,
    pub warning: Style,
    pub ok: Style,
    pub bg: Option<Color>,
    sheet: Sheet,
}

#[derive(Debug, Clone)]
struct Sheet {
    base: tui_markdown::DefaultStyleSheet,
    heading: Style,
    code: Style,
    link: Style,
    muted: Color,
}

impl StyleSheet for Sheet {
    fn heading(&self, level: u8) -> Style {
        self.base.heading(level).patch(self.heading)
    }
    fn code(&self) -> Style {
        self.base.code().patch(self.code)
    }
    fn link(&self) -> Style {
        self.base.link().patch(self.link)
    }
    fn blockquote(&self) -> Style {
        self.base.blockquote().fg(self.muted)
    }
    fn metadata_block(&self) -> Style {
        self.base.metadata_block().fg(self.muted)
    }
    fn list_marker(&self) -> Style {
        self.base.list_marker().fg(self.muted)
    }
    fn html(&self) -> Style {
        self.base.html().fg(self.muted)
    }
    fn table_border(&self) -> Style {
        self.base.table_border().fg(self.muted)
    }
    fn code_block_fence(&self) -> &str {
        self.base.code_block_fence()
    }
    fn heading_marker(&self, level: u8) -> &str {
        self.base.heading_marker(level)
    }
}

impl Theme {
    pub fn new(mode: Mode) -> Self {
        let (text, muted, accent, border, selected_bg, code, link) = match mode {
            Mode::Dark => (
                Color::Gray,
                Color::DarkGray,
                Color::Cyan,
                Color::DarkGray,
                Color::Indexed(236),
                Color::Indexed(212),
                Color::Indexed(75),
            ),
            Mode::Light => (
                Color::Indexed(238),
                Color::Indexed(245),
                Color::Indexed(24),
                Color::Indexed(250),
                Color::Indexed(251),
                Color::Indexed(162),
                Color::Indexed(25),
            ),
        };
        let heading_fg = match mode {
            Mode::Dark => Color::White,
            Mode::Light => Color::Black,
        };
        let sheet = Sheet {
            base: tui_markdown::DefaultStyleSheet,
            heading: Style::default().fg(heading_fg),
            code: code.into(),
            link: link.into(),
            muted,
        };
        Self {
            mode,
            text: Style::default().fg(text),
            muted: Style::default().fg(muted),
            dim: Style::default().fg(muted).add_modifier(Modifier::DIM),
            accent: Style::default().fg(accent),
            user: Style::default().fg(accent),
            border: Style::default().fg(border),
            border_focus: Style::default().fg(accent),
            selected: Style::default().fg(heading_fg).add_modifier(Modifier::BOLD),
            selected_bg,
            running: Style::default().fg(accent),
            unread: Style::default()
                .fg(Color::Indexed(214))
                .add_modifier(Modifier::BOLD),
            input_prompt: Style::default().fg(accent).add_modifier(Modifier::BOLD),
            error: Style::default().fg(Color::Indexed(203)),
            warning: Style::default().fg(Color::Indexed(214)),
            ok: Style::default().fg(Color::Indexed(114)),
            bg: None,
            sheet,
        }
    }

    pub fn detect() -> Self {
        Self::new(Mode::detect())
    }

    /// Render Markdown into owned, styled lines for the given width.
    pub fn markdown(&self, text: &str, width: usize) -> Vec<ratatui::text::Line<'static>> {
        let opts = Options::new(self.sheet.clone()).table_width(width.max(10) as u16);
        let t = tui_markdown::from_str_with_options(text, &opts);
        t.into_iter()
            .map(|l| {
                let spans: Vec<ratatui::text::Span<'static>> = l
                    .into_iter()
                    .map(|s| ratatui::text::Span::<'static> {
                        content: std::borrow::Cow::Owned(s.content.to_string()),
                        style: s.style,
                    })
                    .collect();
                ratatui::text::Line::from(spans)
            })
            .collect()
    }

    pub fn tool(&self, status: pidoors_core::transcript::ToolStatus) -> Style {
        use T::*;
        use pidoors_core::transcript::ToolStatus as T;
        let style = match status {
            Running => self.running,
            Ok => self.muted,
            Error => self.error,
            Skipped => self.dim,
        };
        Style::default().patch(style)
    }

    pub fn notice(&self, level: pidoors_core::transcript::Level) -> Style {
        use L::*;
        use pidoors_core::transcript::Level as L;
        match level {
            Info => self.accent,
            Warning => self.warning,
            Error => self.error,
        }
    }

    /// Human duration for a tool line.
    pub fn duration(&self, ms: u64) -> String {
        if ms < 1000 {
            format!("{ms} ms")
        } else if ms < 60_000 {
            format!("{:.1} s", ms as f64 / 1000.0)
        } else {
            format!("{}m {:02}s", ms / 60_000, (ms % 60_000) / 1000)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_renders_to_owned_lines() {
        let t = Theme::new(Mode::Dark);
        let lines = t.markdown("# Hi\n\n- a\n- b", 40);
        assert!(lines.len() >= 3);
        assert_eq!(t.duration(12), "12 ms");
        assert_eq!(t.duration(1500), "1.5 s");
    }
}
