# piDoors

A multi-agent system on top of [pi](https://pi.dev): persistent, named agents
you talk to individually and that hand work to each other — your own coding
agents, or preset teams of fictional characters. Two interfaces, one model:
a **terminal UI** and a **web GUI**, both with the agent list on the left and
the selected agent's chat on the right.

```
┌ 260 ─────────────────┬──────────────────────────────────────────────────────────┐
│ pidoors   pi 1.6.0    │  axe   ⟳ running      glm-5.4 · 1.7k tokens · 1% ctx     │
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

> Formerly called **pidors**. On first start, piDoors moves the old
> `~/.config/pidors`, `~/.local/share/pidors` and `~/.local/state/pidors`
> directories to the new name (only when the new ones don't exist yet) and
> removes the old `pidors-delegate` pi extension.

## Quick start on a new machine

**1. Prerequisites**

- **OS:** macOS or Linux (developed and tested on macOS). Windows is
  untested — the TUI needs a POSIX terminal and the web GUI is untested there.
- **Rust** 1.95 or newer ([rustup](https://rustup.rs): `rustup update stable`).
- **pi** 1.x on your `PATH` (`pi --version`). piDoors drives the installed
  pi and does not bundle it. Log in to a model provider once with `pi`
  (`/login` inside pi), or set the provider's API key in the environment —
  agents inherit pi's credentials and use pi's default model unless an agent
  file says otherwise (`pi --list-models` shows what is available).
- **Optional — web search and other tools:** agents inherit every MCP
  server configured in `~/.pi/agent/mcp.json`. For web search, add one (for
  example Keenable's keyless server: `pi mcp add keenable --url
  https://api.keenable.ai/mcp`). Without it, agents simply have no web tool.
- **Optional:** a terminal with 24-bit colour and `COLORFGBG` (iTerm2,
  Ghostty, WezTerm, kitty, Terminal.app) for dark/light in the TUI.

**2. Build and install**

```sh
git clone https://github.com/wowave/piDoors.git && cd piDoors
cargo install --path crates/pidoors      # puts `pidoors` in ~/.cargo/bin
pidoors --help
```

(Without installing: `cargo run --release -p pidoors -- gui` etc.)

**3. Check**

```sh
mkdir -p /tmp/demo && cd /tmp/demo
pidoors agents        # lists the built-in worker, reviewer and scout, and your pi version
pidoors send worker "Reply with the single word PONG."   # one real model call through pi
pidoors gui           # http://127.0.0.1:7373 opens in your browser
```

Type something to `worker`. Then try a team: `teams` → *House M.D.* → the
dialogue opens on `house` — ask *"differential for a 32-year-old woman with
recurrent fainting and low sodium"* and watch him convene his team.

**4. Bring your settings along** (optional)

Copy `~/.config/pidoors/agents/*.toml` (model overrides etc.),
`~/.config/pidoors/teams/` (your own teams, with `avatars/`) and, if you
want the history, `~/.local/share/pidoors/` (sessions and chats). Nothing
in the repository is machine-specific.

**5. Update / uninstall**

```sh
cd piDoors && git pull && cargo install --path crates/pidoors   # update
cargo uninstall pidoors; rm -rf ~/.config/pidoors ~/.local/share/pidoors ~/.local/state/pidoors ~/.pi/agent/extensions/pidoors-delegate
```

## How it works

Each agent is a long-lived `pi --mode rpc` process, started lazily on first
use and kept alive until you quit. Agents inherit your normal `~/.pi`
setup: settings, extensions, MCP servers, skills and credentials. pidoors
adds one small pi extension (the `delegate`/`convene` tools) that is inert
outside pidoors.

```
crates/core   agent definitions, registry, pi RPC client, hand-offs, teams   (UI-agnostic)
crates/tui    terminal UI: ratatui, same agent list / chat layout
crates/web    web GUI: one static page + JSON API + server-sent events
crates/pidoors the binary: TUI by default, `gui`, `team …`, debugging CLI
```

## Use

```sh
cd your-project
pidoors                           # TUI: agent list left, chat right
pidoors gui                       # web GUI in your browser (--port N, --no-open)
pidoors --team money_heist_crew   # preload a team, then start the TUI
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

### Share an answer as a web page

Hover one of your messages in the web GUI and click **Share** (on a phone
the button is always visible). piDoors turns that request and the full
answer into one clean page and publishes it to GitHub Pages:

```
https://<you>.github.io/pidoors-pages/2026-12-08-what-should-we-test-first-3fa2c/
```

- **Preview** shows the page before anything is published.
- The page is public: anyone with the link can read it, and it is listed on
  the site's front page.
- By default the page has your request and the agent's answers only. Tick
  the box to add reasoning, tool output and teammates' replies, collapsed.
- It needs the GitHub CLI, signed in (`brew install gh`, `gh auth login`).
  The first share creates a public `pidoors-pages` repository in your
  account and turns Pages on; a new page takes about a minute to appear.
- The pages live in `~/.local/share/pidoors/pages`. To take one down, delete
  its folder there and its entry in `exports.json`, then commit and push.

### From your phone

```sh
pidoors gui --lan
```

Opens the web GUI to other devices on the same Wi-Fi and prints the address
to type into the phone's browser, with a password:

```
on your network: http://192.168.0.135:7373
password:        k3vq-m8ts-x2bn
```

- The password is new on every start. To choose your own (8 characters or
  more), set `PIDOORS_PASSWORD` before starting.
- The phone stays signed in until you restart piDoors. This computer never
  needs the password.
- Eight wrong passwords block sign-in for five minutes.
- The connection is plain HTTP, not encrypted. Use it on your home network,
  not on public Wi-Fi. Agents can run commands on this computer, so treat
  the password like a key to it.

### TUI keys

`Enter` send · `Alt+Enter` steer · `Esc Esc` abort · `↑/↓` (empty input),
`Ctrl+P/N`, `Shift+↑/↓` switch agent · `Tab` next unread (completes while
typing a `/command`) · `PgUp/PgDn/Home/End` scroll · `Ctrl+↑/↓` select a
block, `Ctrl+Enter` expand it. Colours follow `PIDOORS_THEME=light|dark`, then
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
`~/.config/pidoors/agents/*.toml`; a project adds or overrides them in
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
# ~/.config/pidoors/agents/worker.toml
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
  `~/.local/state/pidoors/events.jsonl`.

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
pidoors team list                   # the catalogue
pidoors team load money_heist_crew  # writes .agents/*.toml, opens on the leader
pidoors --team the_crows            # load, then start the TUI
pidoors team off                    # remove the generated files (sessions stay)
```

or in the GUI's team picker (`teams` button), or `/team` in the TUI.
Loading writes one editable TOML per person into the project's `.agents/`
(tracked in `.agents/.team`); loading another team replaces the previous
one, and only files pidoors generated. While a team is loaded, `worker` and
`reviewer` step aside; `/team off` brings them back.

**Make a team from its name — the wizard.** In the web GUI: **teams → New
team…** (or describe it in chat). Name a team from a film, series, book or
game; a hidden researcher agent (`scout`) searches the web and shows you a
short profile — title, source, setting, mission, leader and members — to
confirm (or correct with a hint and try again). After you confirm it
researches every member in depth — archetype, expertise, personality,
quirks, motivation, voice, a canonical line, relationship to the leader,
weaknesses — plus team dynamics, validates the result and saves it under
`~/.config/pidoors/teams/<id>.yaml`, where the teams menu picks it up. The
second pass takes a few minutes for a large cast; you can keep chatting
meanwhile. Example: *"Brooklyn Nine-Nine"* → 9 agents, led by `captain-holt`.

**Your own teams by hand:** `~/.config/pidoors/teams/*.yaml`, same schema
(documented at the top of `crates/core/src/teams.rs`; later files override
bundled teams with the same `id`). Every person may carry an `avatar`: one
emoji. pidoors renders it as a 128×128 avatar (the emoji on a colour pair
derived from the name; initials when there is none) in the sidebar, the
chat header, team cards and messages. All bundled teams have one; the
wizard picks one per character.

**Real photos.** **teams → Find real avatars** (for the loaded team; or
`pidoors team avatars [id]`) has the scout find each character's actor on
Wikipedia/Wikimedia Commons — freely licensed, and the only image host
that allows downloads (Fandom and studios block them) — then pidoors
downloads each photo, **locates the face** (skin-tone detection, falling
back to an upper-centre crop), crops a square around it with headroom so
the circular mask keeps the whole head, and stores it under
`~/.config/pidoors/teams/avatars/<agent>.png` (the original is kept in
`avatars/raw/`; `pidoors team recrop` re-crops them all). The photo replaces the emoji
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
`~/.local/share/pidoors/sessions/<agent>/`, and pidoors resumes the latest one
**for the current project** on startup (matched by the working directory
recorded in the session), so yesterday's `worker` remembers yesterday's
context — and a team you come back to resumes where it left off. `/new`
starts a fresh session for the selected agent. Team agents keep their
sessions across `/team off`.

## CLI reference

```sh
pidoors                                  # TUI (default); `pidoors tui` is the same
pidoors gui [--port N] [--no-open]       # web GUI on 127.0.0.1 (default 7373)
pidoors gui --lan                        # also reachable from your phone, with a password
pidoors team list | load <id> | off      # preset teams
pidoors --team <id>                      # load a team, then start the TUI
pidoors agents                           # list agents and their definitions
pidoors send <agent> <message>           # prompt an agent, stream its run
pidoors steer <agent> <message>          # steer a running agent
pidoors abort <agent>                    # abort an agent's run
pidoors state <agent>                    # pi state as JSON
pidoors messages <agent>                 # transcript as JSON
```

Global options: `-C <dir>` project root (default: current directory),
`--no-stream` (with `send`) return once the prompt is accepted.

## Files on disk

| Path | Holds |
|---|---|
| `~/.config/pidoors/agents/*.toml` | your global agent definitions (override built-ins by name) |
| `~/.config/pidoors/teams/*.yaml` | your own preset teams |
| `<project>/.agents/*.toml`, `.agents/.team` | project agents and the loaded team (committable) |
| `~/.local/share/pidoors/sessions/<agent>/` | one pi session directory per agent |
| `~/.local/state/pidoors/events.jsonl` | hand-offs, round-tables, process events |
| `~/.local/state/pidoors/logs/<agent>.log`, `pidoors.log` | each pi process's stderr; pidoors' own log |
| `~/.local/state/pidoors/pidoors-*.sock` | the per-project `delegate` socket (one pidoors per project) |
| `~/.pi/agent/extensions/pidoors-delegate/` | the `delegate`/`convene` extension pidoors installs (inert outside pidoors) |

## Troubleshooting

- **`unsupported pi version`** — pidoors checks `pi --version` at start; it
  needs pi major version 1. `rustup`-style managed pi is fine as long as
  `pi` is on `PATH` (override with `PIDOORS_PI=/path/to/pi`).
- **An agent cannot use web search / MCP** — its `tools` list omits
  `"mcp__*"`. Regenerate the team (`/team off`, `/team <id>`) or add it.
- **`delegate socket unavailable: Address already in use`** — another pidoors
  is already running for the same project (one per project).
- **Port 7373 in use** — `pidoors gui --port 7400`.
- **Empty sidebar or stale UI in the browser** — reload; if it persists,
  check `~/.local/state/pidoors/logs/pidoors.log`.
- **A resumed agent "remembers" something wrong** — it is continuing its
  own earlier session (in-character agents are stubborn about their past
  statements). `/new` starts clean.
- **Chrome cannot run headless for screenshots** — unrelated to pidoors; the
  headless checks use jsdom (`scripts/gui_smoke.mjs`).

## Development

```sh
cargo test                                  # 49 tests: unit + fake-pi integration; no model calls
cargo run -- agents
python3 scripts/tui_smoke.py <dir> target/debug/pidoors 'hello\r' 20 '/quit\r' 1   # drive the TUI in a pty (needs Python 3)
node scripts/gui_smoke.mjs                  # drive the web page in jsdom (needs a gui on :7391)
node scripts/gui_sidebar_probe.mjs          # count sidebar DOM mutations during a run (healthy: < 10/min)
```

`crates/core/tests/fake_pi.rs` is a fake `pi --mode rpc` speaking the same
JSONL protocol. `AGENTS.md` lists the design rules for anyone (or any agent)
changing the code; `ROADMAP.md` what is deliberately not built yet.

The interface is documented for designers in `docs/INTERFACE.md`.
