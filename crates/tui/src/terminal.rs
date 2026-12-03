//! Raw mode and the alternate screen, entered and left exactly once. Errors
//! on entry are reported with a hint, since the usual cause is a missing
//! cursor-position reply from a terminal that is not really a terminal.

use std::io::IsTerminal;

use anyhow::{Context, Result, bail};
use crossterm::{execute, terminal::*};
use ratatui::{Terminal, prelude::CrosstermBackend};

pub type Term = Terminal<CrosstermBackend<std::io::Stderr>>;

/// Enter raw mode and the alternate screen.
pub fn enter() -> Result<Term> {
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        bail!("pidoors needs a terminal on stdin and stderr");
    }
    enable_raw_mode().context("enable raw mode")?;
    let mut out = std::io::stderr();
    if let Err(e) = execute!(out, EnterAlternateScreen, EnableLineWrap) {
        let _ = disable_raw_mode();
        return Err(e).context("enter alternate screen");
    }
    Terminal::new(CrosstermBackend::new(out)).context("terminal backend")
}

/// Always call this on exit, even after an error.
pub fn leave(term: &mut Term) {
    let _ = execute!(term.backend_mut(), LeaveAlternateScreen, DisableLineWrap);
    let _ = disable_raw_mode();
    let _ = term.show_cursor();
}
