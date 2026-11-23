//! The event loop: terminal in, pi events in, one owner of the app state.

use std::{path::PathBuf, time::Duration};

use anyhow::{Context, Result};
use crossterm::event::{Event, EventStream, KeyEventKind};
use futures_lite::StreamExt;
use pidors_core::Registry;
use ratatui::{Terminal, prelude::CrosstermBackend};
use tokio::sync::broadcast;

use crate::{
    app::{App, Effect},
    terminal,
    theme::Theme,
    transcript::Transcript,
    ui,
};

/// Frame interval: how often streaming text is re-rendered (≈30 fps).
const FRAME: Duration = Duration::from_millis(33);

pub async fn run(cwd: PathBuf) -> Result<()> {
    let mut reg = Registry::load(&cwd).await.context("loading agents")?;
    let mut rx = reg.events();
    let mut app = App::new(reg.statuses(), Theme::detect());

    let mut term = terminal::enter()?;
    let result = match term.clear() {
        Ok(()) => drive(&mut app, &mut reg, &mut rx, &mut term).await,
        Err(e) => Err(e.into()),
    };
    terminal::leave(&mut term);
    reg.shutdown().await;
    result
}

async fn drive(
    app: &mut App,
    reg: &mut Registry,
    rx: &mut broadcast::Receiver<pidors_core::AgentEvent>,
    term: &mut Terminal<CrosstermBackend<std::io::Stderr>>,
) -> Result<()> {
    let mut term_events = EventStream::new();
    let mut dirty = true;
    loop {
        if dirty {
            term.draw(|f| ui::draw(app, f))?;
            dirty = false;
        }
        tokio::select! {
            ev = term_events.next() => {
                let Some(ev) = ev else { break };
                let ev = ev?;
                match ev {
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        let h = crossterm::terminal::size().map(|(_, h)| h).unwrap_or(24).saturating_sub(4) as usize;
                        let effect = app.handle_key(key, h);
                        dirty = true;
                        if perform(effect, reg, app).await? {
                            break;
                        }
                    }
                    Event::Resize(_, _) => dirty = true,
                    _ => {}
                }
            }
            ev = rx.recv() => {
                match ev {
                    Ok(ev) => {
                        let effect = app.apply(&ev);
                        dirty = true;
                        if perform(effect, reg, app).await? {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        // We fell behind: rebuild every started agent's transcript from pi.
                        for r in app.rows.clone() {
                            if r.started
                                && let Ok(msgs) = reg.messages(&r.name).await
                            {
                                let name = r.name.clone();
                                if let Some(v) = app.views.get_mut(&name) {
                                    v.transcript = Transcript::from_messages(&msgs);
                                    v.invalidate();
                                }
                            }
                        }
                        dirty = true;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            _ = tokio::time::sleep(FRAME) => {
                // Streaming cursor blink / toast expiry.
                if app.rows.iter().any(|r| r.running) || app.toast.is_some() {
                    dirty = true;
                }
            }
        }
        if app.quit {
            break;
        }
    }
    Ok(())
}

/// Perform an effect. Returns `true` when the loop should exit.
async fn perform(effect: Effect, reg: &mut Registry, app: &mut App) -> Result<bool> {
    match effect {
        Effect::None => {}
        Effect::Quit => return Ok(true),
        Effect::Prompt { agent, text, steer } => {
            let res = if steer {
                reg.steer(&agent, &text).await
            } else {
                reg.prompt(&agent, &text).await
            };
            match res {
                Ok(_) => {
                    if reg.refresh_state(&agent).await.is_ok() {
                        let mut st = reg
                            .statuses()
                            .into_iter()
                            .find(|s| s.name == agent)
                            .expect("agent");
                        // refresh_state does not carry the streaming flag into
                        // the status in the same way; pi's answer is authoritative.
                        st.running = true;
                        st.started = true;
                        st.unread = false;
                        app.sync_status(&st);
                    }
                    // The transcript shows the user's message once pi echoes it
                    // back via message_end; if steering mid-run it arrives later.
                    if let Some(r) = app.rows.iter_mut().find(|r| r.name == agent) {
                        r.running = true;
                        r.started = true;
                        r.unread = false;
                    }
                }
                Err(e) => {
                    if let Some(v) = app.views.get_mut(&agent) {
                        v.transcript
                            .notice(crate::transcript::Level::Error, format!("pi: {e}"));
                    }
                }
            }
        }
        Effect::Abort { agent } => {
            if let Err(e) = reg.abort(&agent).await
                && let Some(v) = app.views.get_mut(&agent)
            {
                v.transcript
                    .notice(crate::transcript::Level::Error, format!("abort: {e}"));
            }
            if let Some(r) = app.rows.iter_mut().find(|r| r.name == agent) {
                r.running = false;
            }
        }
        Effect::NewSession { agent } => {
            if let Err(e) = reg.new_session(&agent).await {
                if let Some(v) = app.views.get_mut(&agent) {
                    v.transcript
                        .notice(crate::transcript::Level::Error, format!("new session: {e}"));
                }
            } else if let Some(r) = app.rows.iter_mut().find(|r| r.name == agent) {
                r.total_tokens = None;
                r.cost_usd = None;
                r.running = false;
            }
        }
        Effect::Reload => {
            let removed = reg.reload();
            let theme = app.theme.clone();
            let mut fresh = App::new(reg.statuses(), theme);
            for (name, v) in app.views.drain() {
                if fresh.views.contains_key(&name) {
                    fresh.views.insert(name, v);
                }
            }
            fresh.selected = 0;
            if let Some(sel) = app.rows.get(app.selected).map(|r| r.name.clone())
                && let Some(i) = fresh.rows.iter().position(|r| r.name == sel)
            {
                fresh.selected = i;
            }
            fresh.toast(if removed.is_empty() {
                "reloaded agent definitions".to_string()
            } else {
                format!("reloaded; removed {}", removed.join(", "))
            });
            *app = fresh;
        }
        Effect::CancelUi { id } => {
            // The registry owns the client; route through it.
            reg.broadcast_notify(
                serde_json::json!({"type": "extension_ui_response", "id": id, "cancelled": true}),
            )
            .await;
        }
    }
    Ok(false)
}
