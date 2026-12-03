# AGENTS.md — working on pidoors

Guidance for coding agents (and humans) changing this repository.

## What this is

pidoors orchestrates several `pi --mode rpc` processes (one per agent) and
presents them in a TUI: agent list left, chat right. `crates/core` is the
whole system; every front-end is a thin shell over it.

## Non-negotiable design rules

1. **`core` is UI-agnostic.** `core::transcript` (events → blocks) and `core::command` (input line → command) are shared by the TUI and the web GUI; keep shells to rendering and I/O. No ratatui, crossterm, axum or platform types in
   `crates/core`. Front-ends consume `Registry` and the event bus.
2. **Only `core/src/rpc.rs` knows the pi wire format.** If the RPC protocol
   changes, the change is confined there. Everything else uses
   `RpcClient::request`, `RpcEvent`, and `Registry`.
3. **Tool restrictions are enforced by process flags, never by prompts.**
   `AgentDef.tools` becomes pi's `--tools` argument in `rpc::pi_args`.
4. **Never hold a `std::sync::Mutex` across an `.await`.** It deadlocks
   concurrent requests on a current-thread runtime (see the writer task in
   `rpc.rs`). Use a task plus a channel, or `tokio::sync::Mutex`.
5. **Events are not replayed.** Subscribe with `Registry::events()` *before*
   sending a prompt. On `RecvError::Lagged`, re-fetch with
   `Registry::messages()`.
6. **Agents inherit `~/.pi` as-is.** Do not add a parallel config system for
   extensions, MCP servers, skills or credentials. Agent files carry only:
   `name`, `prompt`, `model`, `tools`, `cwd`, `can_delegate`, `isolated`.
7. **The TUI never does async work in `App`.** `App` is plain state: it takes
   keys and events and returns an `Effect`; `run.rs` performs the effects. Keep
   it that way so every interaction is unit-testable without a terminal.
8. **Rendered lines are cached per block.** `AgentView::lines` re-renders only
   blocks whose content changed; never assemble the whole transcript per frame
   without the cache.
9. **Pi children write stderr to a log file, never the terminal.** The TUI owns
   the screen; `Registry::ensure_started` passes the log path.
10. **Hand-offs are tracked in `core::handoff::Tracker`, not in the TUI.**
    `Registry::handoff` starts one, `Registry::settle` (called on
    `agent_settled`) posts the reply back. A reply posted back is itself a
    hand-off one level deeper, which is what makes the depth limit work.
    Tool-initiated hand-offs (`via_tool`) return the reply as the tool result
    and are never posted back, so they cannot ping-pong.
11. **The delegate extension is data.** Its source lives in
    `core/assets/pidoors-delegate.ts` and is written to the user's pi dir at
    TUI start; edit the asset, never the installed copy. It must stay inert
    without `PIDOORS_SOCKET` and `PIDOORS_CAN_DELEGATE=1`.
12. **Team agents are ordinary agent files.** `core::teams` turns a team into
    `AgentDef`s and writes them to `<project>/.agents/`; nothing about a team
    is special after that. An explicit `tools` allowlist must name `delegate`
    too (see `rpc::pi_args`), otherwise pi hides the extension tool.
13. **New GUIs use `core::engine::Engine`.** It owns the registry, transcripts, rows and parked `delegate` calls and turns pi events into `Push`es; the desktop GUI is the reference. The TUI and web GUI predate it and still carry their own copy — migrate them when you touch them.
14. **Never call a function that locks the registry while holding the lock.** tokio's mutex is not reentrant; the web GUI's `send_prompt` deadlocked on exactly this once.
15. **Use the installed `pi`.** Check its major version at startup
   (`rpc::check_pi_version`); do not pin or vendor it.

## Testing

- Unit tests live next to the code (`#[cfg(test)]`).
- `crates/core/tests/fake_pi.rs` runs a fake pi as a child process (the test
  binary re-executes itself with `PIDOORS_FAKE_PI=1`). Extend the fake's
  `match` when you need a new command; never make a test call a real model.
- The fake writes to fd 1 directly because libtest captures `std::io::stdout`.
- Real-model runs are manual smoke tests: `cargo run -- send worker "..."`.

## Conventions

- Rust 2024 edition, `cargo fmt` before committing, warnings are errors in
  review.
- Errors: `crate::error::Error` with thiserror; `anyhow` only in the binary.
- Keep the CLI subcommands in `crates/pidoors/src/main.rs` working; the TUI is
  added as the default command, not by deleting them.

## Milestones

1. Core: spawn one agent, prompt it, stream events. **Done.**
2. Two-pane TUI over `core`. **Done.**
3. `/to` hand-offs, unread markers, session resume. **Done.**
4. Web shell; mac app.
