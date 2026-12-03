# Roadmap

Decided up front so nothing is silently dropped. Items in **MVP** are
committed scope; items under **Later** are intentionally not built until the
TUI is in daily use.

## MVP

- [x] **M1 — Core.** Agent files, registry, pi RPC client, debugging CLI,
  fake-pi integration tests.
- [x] **M2 — TUI.** 30/70 split (agent list left, chat right). Markdown chat,
  one-line collapsible tool calls, streaming cursor, `PgUp/PgDn` scrollback
  that auto-follows only at the bottom, footer with model / tokens / context %.
  Left pane: name, running state, model, unread marker; `↑/↓` or `h/l` to
  switch, `Tab` to next unread. Dark/light follows the terminal. No mouse.
  Enter = prompt (follow-up if busy), `Alt+Enter` = steer, `Esc` = abort
  (confirm on first press). Commands: `/to`, `/new`, `/agents`, `/help`,
  `/quit`, `/reload`, with `Tab` autocomplete.
- [x] **M3 — Hand-offs and persistence.**
- [x] **Preset teams** — load fictional crews from `fictional_teams.yaml` as project agents (`/team`, `pidoors team …`, `--team`). `/to <agent> <task>`; the target
  gets the task as a message and its final reply is posted back into the
  sender's chat. A `delegate` tool for agents with `can_delegate = true`,
  provided by a small pi extension over `$PIDOORS_SOCKET` (inert when the
  variable is absent). Depth limit 3. Resume each agent's last session for
  the project on startup; `/new` resets only the active agent. Append-only
  event log at `~/.local/state/pidoors/events.jsonl`.

## Later

- `isolated = true`: one git worktree per agent so parallel edits never collide.
- [x] `crates/web`: axum + server-sent events, same `core`, no separate logic.
- [ ] **Native desktop GUI (egui, `crates/desktop`)** — scaffolded on `core::engine`; renders empty panels on egui 0.37 (text missing). Diagnose, then finish.
- mac app: Tauri webview around the web GUI's page (already served by `crates/web`), plus a native menu; no new logic.
- Budgets / cost caps per agent.
- Agent-to-agent negotiation beyond a single hand-off.
- Mouse support in the TUI.
- Auto-delegation from a lead agent.
