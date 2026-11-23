# pidors

A multi-agent system on top of [pi](https://pi.dev): persistent, named coding
agents you talk to individually, which can hand work to each other. The
interface is a terminal UI with the **agent list on the left** and the
**selected agent's chat on the right**.

> Status: **Milestone 3** — MVP complete: TUI, `/to` hand-offs, the agents' `delegate` tool, session resume, event log.

## How it works

Each agent is a long-lived `pi --mode rpc` process, started lazily on first use
and kept alive until you quit. Agents inherit your normal `~/.pi` setup:
settings, extensions, MCP servers, skills and credentials.

```
┌──────────────┬──────────────────────────────────────────┐
│ agents       │ worker                                    │
│              │                                          │
│ ▸ worker  ●  │  Read note.txt and tell me what it says   │
│   reviewer   │                                          │
│              │  ⏳ read note.txt                         │
│              │  ✅ read — ok, 4 ms                       │
│              │  The file contains "hello".               │
│              │                                          │
│              ├──────────────────────────────────────────┤
│              │ glm-5.3 · 12.3k tokens · 6% context       │
└──────────────┴──────────────────────────────────────────┘
```

## Install

Requires `pi` on your `PATH` (major version 1) and a Rust toolchain.

```sh
cargo install --path crates/pidors
```

## Agents

Agents are TOML files. Global definitions live in
`~/.config/pidors/agents/*.toml`; a project can add or override them in
`./.agents/*.toml` (project wins by name).

```toml
name = "scout"
prompt = "You find things quickly and report compressed context."
model = "openai/gpt-4o"          # optional; omit for your default
tools = ["read", "grep", "find"] # optional; omit for all tools
cwd = "."                        # optional; relative to the project root
can_delegate = false             # may this agent hand work to others?
```

Two agents are built in: `worker` (all tools, may delegate) and `reviewer`
(read-only: `read,grep,find,ls`, enforced on the pi command line, cannot
delegate).

## Use

```sh
cd your-project
pidors                           # the TUI
```

| Key | Does |
|---|---|
| type + `Enter` | send to the selected agent (queued as a follow-up if it is busy) |
| `Alt+Enter` | steer a running agent |
| `Esc` `Esc` | abort the running agent |
| `↑` / `↓` (input empty), `Ctrl+P`/`Ctrl+N`, `Shift+↑/↓` | previous / next agent |
| `Tab` | next agent with unread output (completes while you type a `/command`) |
| `PgUp` `PgDn` `Home` `End` | scroll chat; follows the bottom unless you scrolled up |
| `Ctrl+↑/↓`, `Ctrl+Enter` | select a block, expand/collapse a tool call's output |
| `/to <agent> <task>` | hand work to another agent; its reply is posted back into this chat |
| `/agents [name]` | create or edit an agent definition in `$EDITOR` |
| `/team [id]` / `/team off` | list or load a preset team, or remove the loaded one |
| `/new`, `/reload`, `/help`, `/quit` | fresh session for this agent, re-read agent files, help, leave |

The left pane shows each agent's state (`▸` running, `●` unread output), model
and token count; the right pane is the selected agent's chat: your messages
with `▸`, assistant text as Markdown, tool calls as one line
(`✅ bash command="ls" — 11 ms`) expandable with `Ctrl+Enter`. The title bar
shows model, tokens, context-usage % and cost for the agent.

Colours follow `PIDORS_THEME=light|dark`, then the terminal's `COLORFGBG`,
then dark. Logs never touch the screen: each agent's pi stderr goes to
`~/.local/state/pidors/logs/<agent>.log`, pidors' own to `logs/pidors.log`.

## Hand-offs between agents

- **You:** `/to reviewer review the auth changes` in any chat. The task is
  sent to `reviewer` (queued if it is busy); when it finishes, its reply is
  posted back into the chat you typed in, so that agent can act on it.
- **Agents:** an agent whose definition has `can_delegate = true` gets a
  `delegate` tool (installed by pidors as a pi extension, inert outside
  pidors). It hands a task to another agent and receives the reply as the
  tool result. `worker` can delegate; `reviewer` cannot.
- A chain of replies is cut after **3 hops**; the refusal appears as a notice.
- Every hand-off, reply, and process start/stop is appended to
  `~/.local/state/pidors/events.jsonl`.

## Preset teams

`fictional_teams.yaml` ships ten fictional crews (House's diagnostic team,
Bobby Axelrod's Axe Capital, The Bear's kitchen, Leverage, Ocean's Eleven,
the Money Heist crew, the Rocinante, Serenity, the Shelby Company, Kaz
Brekker's Crows). Each person becomes an agent whose prompt is built from
their role, archetype, expertise, personality, quirks, motivation, speaking
style, sample line, relationship to the leader and weaknesses, plus the
team's setting, mission, dynamics and roster — so they know who to hand
work to.

```
pidors team list                 # the catalogue
pidors team load money_heist_crew
pidors --team the_crows          # load, then start the TUI
pidors team off
```

or inside the TUI: `/team` to list, `/team <id>` to load, `/team off` to
remove. Loading writes one editable TOML per person into the project's
`.agents/` (tracked in `.agents/.team`; loading another team replaces the
previous one, and only files pidors generated). The leader may delegate;
everyone has read-only tools. Your own teams go in
`~/.config/pidors/teams/*.yaml` with the same schema (see `core/src/teams.rs`).

## Sessions

Each agent keeps its own pi sessions, and pidors resumes the latest one
**for this project** on startup (matched by the working directory recorded in
the session), so yesterday's `worker` remembers yesterday's context. `/new`
starts a fresh session for the selected agent.

## Commands (debugging CLI)

These stay useful from scripts; the TUI is the default when run without a
subcommand.

```sh
pidors agents                    # list agents
pidors send <agent> <message>    # prompt an agent, stream its run
pidors steer <agent> <message>   # steer a running agent
pidors abort <agent>             # abort an agent's run
pidors state <agent>             # pi state as JSON
pidors messages <agent>          # transcript as JSON
```

`-C <dir>` sets the project root (default: current directory).

## Development

```sh
cargo test                                   # unit + fake-pi integration tests, no model calls
cargo run -- agents
python3 scripts/tui_smoke.py <dir> target/debug/pidors 'hello\r' 20 '/quit\r' 1   # drive the TUI in a pty
```

No test needs a model call. `crates/core/tests/fake_pi.rs` contains a fake
`pi --mode rpc` that speaks the same JSONL protocol.

## Layout

| Crate | Role |
|---|---|
| `crates/core` | Agent definitions, registry, pi RPC client. UI-agnostic. |
| `crates/tui` | ratatui front-end: transcript model, app state, drawing, event loop. |
| `crates/pidors` | Binary: TUI by default, plus the debugging CLI subcommands. |
| `crates/web` (planned) | Thin web shell over `core`. |
| mac app (planned) | Thin native shell over `core`. |

See `ROADMAP.md` for what is deliberately not built yet.
