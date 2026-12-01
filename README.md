# pidors

A multi-agent system on top of [pi](https://pi.dev): persistent, named agents
you talk to individually and that hand work to each other — your own coding
agents, or preset teams of fictional characters. Two interfaces, one model:
a **terminal UI** and a **web GUI**, both with the agent list on the left and
the selected agent's chat on the right.

```
┌ 260 ─────────────────┬──────────────────────────────────────────────────────────┐
│ pidors   pi 1.6.0    │  axe   ⟳ running      glm-5.4 · 1.7k tokens · 1% ctx     │
│                      │  Billions · team axe_capital · 6 agents led by Bobby …    │
│ ▸ axe           ⟳     │──────────────────────────────────────────────────────────│
│   glm-5.4 ·1.7k      │  ▸ What does the team think about a chipmaker position?   │
│   dollar-bill  ●     │                                                        │
│   glm-5.4            │  ✅ convene topic="chipmaker position"  — 1.2 s          │
│   mafee              │  ┆ → round-table with dollar-bill, mafee, taylor, …       │
│   taylor-mason       │                                                        │
│   wags               │  **War council, synthesized.** Wags is right about the   │
│   wendy-rhoades      │  clock…                                                 │
│                      │                                                        │
│ teams  help   6 agents · 2 started · 1 running                               │
└──────────────────────┴──────────────────────────────────────────────────────────┘
```

## Contents

- [Quick start on a new machine](#quick-start-on-a-new-machine)
- [How it works](#how-it-works)
- [Use](#use) — TUI, web GUI, keys, commands
- [Agents](#agents) — definitions, models, tools
- [Team interaction](#team-interaction) — hand-offs, delegation, round-tables
- [Preset teams](#preset-teams) — the ten bundled crews, your own
- [Sessions](#sessions)
- [CLI reference](#cli-reference)
- [Files on disk](#files-on-disk)
- [Troubleshooting](#troubleshooting)
- [Development](#development)

## Quick start on a new machine

**1. Prerequisites**

- [Rust](https://rustup.rs) 1.88+ (`rustup update stable`) — edition 2024.
- `pi` 1.x on your `PATH` (`pi --version`). pidors drives the installed pi; it
  does not bundle it. Log in to a model provider once with `pi` (`/login`),
  or set the provider's API key in the environment — agents inherit pi's
  credentials.
- Optional: a terminal that reports 24-bit colour and `COLORFGBG` (iTerm2,
  Ghostty, WezTerm, kitty, Terminal.app all do) for dark/light in the TUI.

**2. Build and install**

```sh
git clone <this repo> && cd pidors
cargo install --path crates/pidors      # puts `pidors` in ~/.cargo/bin
pidors --help
```

(Without installing: `cargo run --release --` instead of `pidors`.)

For the **native desktop GUI** (experimental, see below) also:
`cargo install --path crates/desktop`.

**3. Check**

```sh
mkdir -p /tmp/demo && cd /tmp/demo
pidors agents        # lists the built-in worker and reviewer, and your pi version
pidors gui           # http://127.0.0.1:7373 opens in your browser
```

Type something to `worker`. Then try a team: `teams` → *House M.D.* → the
dialogue opens on `house` — ask *"differential for a 32-year-old woman with
recurrent fainting and low sodium"* and watch him convene his team.

**4. Update / uninstall**

```sh
git pull && cargo install --path crates/pidors   # update
cargo uninstall pidors; rm -rf ~/.config/pidors ~/.local/share/pidors ~/.local/state/pidors ~/.pi/agent/extensions/pidors-delegate
```

## How it works

Each agent is a long-lived `pi --mode rpc` process, started lazily on first
use and kept alive until you quit. Agents inherit your normal `~/.pi`
setup: settings, extensions, MCP servers, skills and credentials. pidors
adds one small pi extension (the `delegate`/`convene` tools) that is inert
outside pidors.

```
crates/core   agent definitions, registry, pi RPC client, hand-offs, teams   (UI-agnostic)
crates/tui    terminal UI: ratatui, same agent list / chat layout
crates/web    web GUI: one static page + JSON API + server-sent events
crates/pidors the binary: TUI by default, `gui`, `team …`, debugging CLI
```

## Use

```sh
cd your-project
pidors                           # TUI: agent list left, chat right
pidors gui                       # web GUI in your browser (--port N, --no-open)
pidors-desktop                   # native desktop GUI (egui, no browser)
pidors --team money_heist_crew   # preload a team, then start the TUI
```

Both interfaces share one model: agents on the left (state, model, tokens),
the selected agent's chat on the right, a composer with `agent ›`, and slash
commands. The web GUI adds Markdown chat, click-to-expand tool output and
reasoning, unread badges, an autocomplete menu when you type `/`, a command
palette (`Ctrl+K`) and a team picker. `docs/INTERFACE.md` describes every
screen for designers.

### Web GUI keys

| Key | Does |
|---|---|
| `Enter` | send (queued as a follow-up if the agent is busy) |
| `Shift+Enter` | new line |
| `Ctrl+Enter` | steer a running agent |
| `Esc` `Esc` | abort the running agent |
| `Alt+↑` / `Alt+↓`, `Ctrl+P` / `Ctrl+N` | previous / next agent |
| `Tab` | accept an autocomplete item; otherwise next agent with unread output |
| `Ctrl+K` | command palette |
| click a tool or thinking line | expand / collapse it |

### Desktop GUI (egui) — experimental

> Work in progress: it launches but the first build renders only the empty
> panels (text/widgets missing) on egui 0.37; not yet usable. Parked for now.

The same layout as the web GUI — agents left, chat right, composer at the
bottom — rendered natively (no browser, no webview), following the system
dark/light theme. Same keys as the web GUI (`Enter` send, `Ctrl+Enter`
steer, `Esc Esc` abort, `Alt+↑/↓` switch agent, `/` autocomplete, `teams`
and `help` links, team picker with filter). Markdown chat, expandable tool
lines and reasoning, the working agent's name breathes gently.

### TUI keys

`Enter` send · `Alt+Enter` steer · `Esc Esc` abort · `↑/↓` (empty input),
`Ctrl+P/N`, `Shift+↑/↓` switch agent · `Tab` next unread (completes while
typing a `/command`) · `PgUp/PgDn/Home/End` scroll · `Ctrl+↑/↓` select a
block, `Ctrl+Enter` expand it. Colours follow `PIDORS_THEME=light|dark`, then
`COLORFGBG`, then dark.

### Slash commands (both)

| Command | Does |
|---|---|
| `/to <agent> <task>` | hand a task to another agent; its reply is posted back into this chat |
| `/round <topic>` | put a question to every teammate at once (from the leader's chat) |
| `/team [id]` · `/team off` | list / load a preset team, or remove the loaded one |
| `/agents [name]` | (TUI) create or edit an agent definition in `$EDITOR`; where they live |
| `/new` | fresh session for this agent |
| `/newchat` · `/chats [n]` | start a new chat · list chats or switch to the n-th |
| `/reload` | re-read agent files |
| `/help` · `/quit` | help · leave |

## Agents

Agents are TOML files. Global definitions live in
`~/.config/pidors/agents/*.toml`; a project adds or overrides them in
`./.agents/*.toml` (project wins by name). `/reload` picks up changes.

```toml
name = "scout"
prompt = "You find things quickly and report compressed context."
avatar = "🔭"                   # optional: an emoji shown as the agent's avatar
model = "provider/model-id"      # optional; omit for your pi default
tools = ["read", "grep", "find", "mcp__*"]  # optional; omit for every tool
cwd = "."                        # optional; relative to the project root
can_delegate = true              # gets the `delegate` and `convene` tools
```

Two agents are built in: `worker` (all tools, may delegate) and `reviewer`
(read-only, cannot delegate). To change a built-in — e.g. its model — create
a file with the same name; the file wins:

```toml
# ~/.config/pidors/agents/worker.toml
name = "worker"
prompt = "You are a general-purpose coding agent working inside a multi-agent team."
model = "your-provider/your-model"
can_delegate = true
```

**Models.** `model = "provider/id"` per agent, as pi names them
(`pi --list-models`). Omitted → pi's default. Preset teams are generated
with `zai-coding-cn/glm-5.4`; edit the generated files or `TEAM_MODEL` in
`crates/core/src/teams.rs` to change that.

**Tools and MCP.** Agents inherit your pi MCP servers (web search, fetch, …)
automatically. The one way to lose them is an explicit `tools` list: pi then
hides everything not named. Keep them with the pattern `"mcp__*"` in the
list — that is what `reviewer` and the preset teams use: no shell, no edits,
but web search works.

## Team interaction

- **You → agent:** just talk to it. **You → agent, from another agent's
  chat:** `/to reviewer check the auth code` sends the task (queued if the
  agent is busy); when it finishes, its reply is posted back into the chat
  you typed in, so that agent can act on it.
- **Agent → agent:** agents with `can_delegate = true` get a `delegate` tool
  (reply comes back as the tool result) and a `convene` tool (puts a
  question to the whole team in parallel; all takes are delivered together
  for the leader to synthesise). `/round <topic>` does the same from your
  keyboard.
- **Leaders consult by default**; members delegate when a task genuinely
  belongs to someone else (partner, rival, leader).
- A chain of replies is cut after **3 hops**; the refusal appears as a notice.
- Every hand-off, reply, round-table and process start/stop is appended to
  `~/.local/state/pidors/events.jsonl`.

## Preset teams

`fictional_teams.yaml` ships ten fictional crews — House's diagnostic team,
Bobby Axelrod's Axe Capital, The Bear's kitchen, Leverage, Ocean's Eleven,
the Money Heist crew, the Rocinante, Serenity, the Shelby Company, Kaz
Brekker's Crows. Loading a team turns every character into an agent: the
prompt is built from their role, archetype, expertise, personality, quirks,
motivation, speaking style, sample line, relationship to the leader and
weaknesses, plus the team's setting, mission and dynamics. Each agent also
gets a detailed card of every teammate; members get the leader's card.

```sh
pidors team list                   # the catalogue
pidors team load money_heist_crew  # writes .agents/*.toml, opens on the leader
pidors --team the_crows            # load, then start the TUI
pidors team off                    # remove the generated files (sessions stay)
```

or in the GUI's team picker (`teams` button), or `/team` in the TUI.
Loading writes one editable TOML per person into the project's `.agents/`
(tracked in `.agents/.team`); loading another team replaces the previous
one, and only files pidors generated. While a team is loaded, `worker` and
`reviewer` step aside; `/team off` brings them back.

**Make a team from its name — the wizard.** In the web GUI: **teams → New
team…** (or describe it in chat). Name a team from a film, series, book or
game; a hidden researcher agent (`scout`) searches the web and shows you a
short profile — title, source, setting, mission, leader and members — to
confirm (or correct with a hint and try again). After you confirm it
researches every member in depth — archetype, expertise, personality,
quirks, motivation, voice, a canonical line, relationship to the leader,
weaknesses — plus team dynamics, validates the result and saves it under
`~/.config/pidors/teams/<id>.yaml`, where the teams menu picks it up. The
second pass takes a few minutes for a large cast; you can keep chatting
meanwhile. Example: *"Brooklyn Nine-Nine"* → 9 agents, led by `captain-holt`.

**Your own teams by hand:** `~/.config/pidors/teams/*.yaml`, same schema
(documented at the top of `crates/core/src/teams.rs`; later files override
bundled teams with the same `id`). Every person may carry an `avatar`: one
emoji. pidors renders it as a 128×128 avatar (the emoji on a colour pair
derived from the name; initials when there is none) in the sidebar, the
chat header, team cards and messages. All bundled teams have one; the
wizard picks one per character.

**Real photos.** **teams → Find real avatars** (for the loaded team; or
`pidors team avatars [id]`) has the scout find each character's actor on
Wikipedia/Wikimedia Commons — freely licensed, and the only image host
that allows downloads (Fandom and studios block them) — then pidors
downloads each photo, **locates the face** (skin-tone detection, falling
back to an upper-centre crop), crops a square around it with headroom so
the circular mask keeps the whole head, and stores it under
`~/.config/pidors/teams/avatars/<agent>.png` (the original is kept in
`avatars/raw/`; `pidors team recrop` re-crops them all). The photo replaces the emoji
everywhere (the emoji stays as fallback); the team file records
`avatar_image` so the team travels with its photos. Photos of actors are
best-effort: check them, and rerun or delete a file if one is wrong.

## Chats and history

A **chat** is one conversation with the project's team — every agent's
session in it — created together and tied to the team that was loaded. It is
saved automatically as you talk and named after your first message.

- **chats** in the GUI sidebar (or `/chats`) lists this project's chats:
  title, date, team, agents involved; the current one is marked. Click one
  to switch back to it — every agent resumes its session from that chat,
  and the chat's team is loaded if it differs.
- **New chat** (or `/newchat`) starts fresh: every agent begins a new
  session; the old chat stays in the list.
- `/chats <n>` switches to the n-th chat from the command line.
- Sessions that existed before chats were introduced are kept as
  "Earlier conversations".

## Sessions

Each agent keeps its own pi sessions under
`~/.local/share/pidors/sessions/<agent>/`, and pidors resumes the latest one
**for the current project** on startup (matched by the working directory
recorded in the session), so yesterday's `worker` remembers yesterday's
context — and a team you come back to resumes where it left off. `/new`
starts a fresh session for the selected agent. Team agents keep their
sessions across `/team off`.

## CLI reference

```sh
pidors                                  # TUI (default); `pidors tui` is the same
pidors gui [--port N] [--no-open]       # web GUI on 127.0.0.1 (default 7373)
pidors team list | load <id> | off      # preset teams
pidors --team <id>                      # load a team, then start the TUI
pidors agents                           # list agents and their definitions
pidors send <agent> <message>           # prompt an agent, stream its run
pidors steer <agent> <message>          # steer a running agent
pidors abort <agent>                    # abort an agent's run
pidors state <agent>                    # pi state as JSON
pidors messages <agent>                 # transcript as JSON
```

Global options: `-C <dir>` project root (default: current directory),
`--no-stream` (with `send`) return once the prompt is accepted.

## Files on disk

| Path | Holds |
|---|---|
| `~/.config/pidors/agents/*.toml` | your global agent definitions (override built-ins by name) |
| `~/.config/pidors/teams/*.yaml` | your own preset teams |
| `<project>/.agents/*.toml`, `.agents/.team` | project agents and the loaded team (committable) |
| `~/.local/share/pidors/sessions/<agent>/` | one pi session directory per agent |
| `~/.local/state/pidors/events.jsonl` | hand-offs, round-tables, process events |
| `~/.local/state/pidors/logs/<agent>.log`, `pidors.log` | each pi process's stderr; pidors' own log |
| `~/.local/state/pidors/pidors-*.sock` | the per-project `delegate` socket (one pidors per project) |
| `~/.pi/agent/extensions/pidors-delegate/` | the `delegate`/`convene` extension pidors installs (inert outside pidors) |

## Troubleshooting

- **`unsupported pi version`** — pidors checks `pi --version` at start; it
  needs pi major version 1. `rustup`-style managed pi is fine as long as
  `pi` is on `PATH` (override with `PIDORS_PI=/path/to/pi`).
- **An agent cannot use web search / MCP** — its `tools` list omits
  `"mcp__*"`. Regenerate the team (`/team off`, `/team <id>`) or add it.
- **`delegate socket unavailable: Address already in use`** — another pidors
  is already running for the same project (one per project).
- **Port 7373 in use** — `pidors gui --port 7400`.
- **Empty sidebar or stale UI in the browser** — reload; if it persists,
  check `~/.local/state/pidors/logs/pidors.log`.
- **A resumed agent "remembers" something wrong** — it is continuing its
  own earlier session (in-character agents are stubborn about their past
  statements). `/new` starts clean.
- **Chrome cannot run headless for screenshots** — unrelated to pidors; the
  headless checks use jsdom (`scripts/gui_smoke.mjs`).

## Development

```sh
cargo test                                  # 49 tests: unit + fake-pi integration; no model calls
cargo run -- agents
python3 scripts/tui_smoke.py <dir> target/debug/pidors 'hello\r' 20 '/quit\r' 1   # drive the TUI in a pty
node scripts/gui_smoke.mjs                  # drive the web page in jsdom (needs a gui on :7391)
node scripts/gui_sidebar_probe.mjs          # count sidebar DOM mutations during a run (healthy: < 10/min)
```

`crates/core/tests/fake_pi.rs` is a fake `pi --mode rpc` speaking the same
JSONL protocol. `AGENTS.md` lists the design rules for anyone (or any agent)
changing the code; `ROADMAP.md` what is deliberately not built yet.

The interface is documented for designers in `docs/INTERFACE.md`.
