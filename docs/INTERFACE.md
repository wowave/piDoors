# pidoors — Interface description

For the design system. Describes every screen and component of the web GUI
(`pidoors gui`) as built, with its tokens. The terminal UI (TUI) renders the
same model with the same colours and is summarised at the end.

---

## 1. Product in one paragraph

pidoors is a multi-agent chat: a **team of named AI agents** (coding agents or
preset fictional crews) that you talk to individually and that can hand work
to each other. The interface is one window with two panes — **agents on the
left, the selected agent's conversation on the right** — and a composer at the
bottom. Nothing else is a "screen": help, teams and the command list are
dialogs over the same window.

## 2. Design principles

1. **Two panes, always.** The agent list never scrolls with the chat; the
   composer never moves. Each region scrolls on its own.
2. **Quiet chrome, loud state.** Borders are faint; the only saturated
   colours are the accent (active, running, links, user lines), amber
   (unread, warnings) and red (errors).
3. **Everything is a block.** A conversation is a vertical list of blocks —
   user line, assistant Markdown, thinking, tool call, notice — each with one
   visual grammar.
4. **Progressive disclosure.** Tool output and reasoning are one line until
   clicked. Long content never pushes the layout.
5. **Keyboard-first, mouse-complete.** Every action has a key; every element
   is clickable.

## 3. Tokens (as implemented in `crates/web/assets/app.css`)

Follows the system light/dark setting. Both palettes:

| Token | Dark | Light | Used for |
|---|---|---|---|
| `--bg` | `#0f1115` | `#ffffff` | chat background, dialogs |
| `--bg-alt` | `#151922` | `#f6f7f9` | sidebar, composer, menus |
| `--fg` | `#d7dbe2` | `#1f2328` | primary text |
| `--muted` | `#7d8594` | `#656d76` | secondary text, meta, thinking |
| `--dim` | `#4b5563` | `#9aa1a9` | hints, footer |
| `--accent` | `#22d3ee` | `#0969da` | selection, running state, links, user lines, prompt label, primary buttons |
| `--user` | = accent | = accent | user messages |
| `--border` | `#232833` | `#d8dee4` | 1 px separators |
| `--sel` | `#1b2230` | `#eaeef2` | hover / selected background (8 px radius) |
| `--warn` | `#fbbf24` | `#b45309` | unread dot, warnings, toasts |
| `--error` | `#f87171` | `#cf222e` | errors, failed tools |
| `--tool` | `#a3aed6` | `#4b5563` | tool-call line |
| `--code-bg` | `#0b0d11` | `#f3f4f6` | inline code, code blocks, tool output |

- **Type**: system UI stack (`-apple-system, BlinkMacSystemFont, Inter, Segoe UI, Roboto`), 15 px / 1.5. Monospace: `ui-monospace, SFMono-Regular, Menlo`, 0.92 em, for code and tool lines. Headers 15–16 px semibold; meta 12–13 px.
- **Radius**: 6 px (code, chips), 7–8 px (list items, menu items), 10 px (composer), 12 px (dialogs).
- **Spacing**: 4 / 6 / 8 / 10 / 12 / 14 / 16 / 20 px scale. Sidebar 260 px. Content column max 860 px. Composer margin 20 px; chat padding 16 / 20 / 8.
- **Motion**: running indicator pulses 1.4 s (opacity 1 → 0.35); streaming cursor blinks 0.9 s steps(2). Chat auto-scroll uses smooth behaviour. Nothing else animates.
- **Icons**: text glyphs only — `▸` running agent / user line, `●` unread, `⟳` running (header), `⏳` tool running, `✅` ok, `❌` error, `⏭️` skipped, `∙` thinking, `▌` streaming cursor.

## 4. Layout — the main window

```
┌ 260 ─────────────────┬──────────────────────────────────────────────────────┐
│ pidoors   pi 1.6.0    │  agent-name   ⟳ running ······ glm-5.4 · 1.6k tokens · 1% ctx │
│                      │──────────────────────────────────────────────────────│
│ ▸ axe          ⟳     │  ▸ message from the user                              │
│   glm-5.4 ·1.7k      │                                                       │
│   dollar-bill  ●     │    assistant Markdown … ▌                              │
│   glm-5.4            │                                                       │
│   mafee              │  ∙ thinking: first line … · 14 thoughts, click to expand│
│   glm-5.4            │  ✅ mcp__keenable__search_web_pages query="…"  — 1.2 s │
│   …                  │  ┆ ↩ reply from taylor-mason arrived in this chat (2/3)│
│                      │                                                       │
│ teams  help   8 agents · 3 started · 1 running                          │
│                      │──────────────────────────────────────────────────────│
│                      │  axe ›  Message — Enter to send, Shift+Enter …        │
│                      │              Enter send · Ctrl+Enter steer · Esc Esc abort · … │
└──────────────────────┴──────────────────────────────────────────────────────┘
```

Grid: two columns `260px 1fr`, height = viewport; `overflow: hidden` on
body. Main column is a flex column: header (auto) · chat (1, scrolls) ·
toast (auto, usually hidden) · composer (auto) · status bar (auto).

### 4.1 Sidebar (left pane)
- **Brand row**: `pidoors` (700 weight) + `pi <version>` muted, 12 px, padding 12/14/8.
- **Agent list** (`<ul>`), scrolls independently. Each item is a 2-row grid, padding 7/8, radius 8, 2 px between items:
  - row 1: **name** (600 weight, ellipsis) + **badge** right-aligned: `●` amber (unread) takes precedence over `⟳` accent pulsing (running); empty otherwise.
  - row 2 (meta, 12 px muted): model short name (`glm-5.4`, `default` if unknown) and `·1.7k` token count once known.
  - states: default · hover (`--sel`) · selected (`--sel` + 1 px `--border` outline).
- **Sidebar footer** (border-top): text links `teams`, `help` (accent), right-aligned muted count `8 agents · 3 started · 1 running`.

### 4.2 Chat header
One row, padding 10/20, border-bottom: **agent name** (h1, 16 px/700) · **state** (`⟳ running` in accent with pulse · `idle` · `not started`, muted) · spacer · **usage** (tabular numerals): `glm-5.4 · 1,700 tokens · 1% ctx · $0.002`; `· fresh` before the first message.

### 4.3 Chat (scroll area)
Centred column, max 860 px. Blocks, 14 px apart. Follow behaviour: sticks to
the bottom unless the user scrolled up (≥ 40 px from the end); scrolling back
to the bottom re-engages following.

| Block | Visual |
|---|---|
| **User** | grid `22px 1fr`; `▸` in accent; text in accent, `pre-wrap`. |
| **Assistant** | Markdown (`marked`, GFM + line breaks): paragraphs 0.7 em apart; code 1 px border, `--code-bg`, radius 6, 10/12 padding; headings 1.1 em; links accent; tables with `--border`; blockquotes 3 px left border, muted. While streaming the block carries a pulsing `▌` after the text. |
| **Thinking** | one block per run, muted, italic, 28 px left pad, `∙ thinking: ` prefix (upright). Shows the first non-empty line (≤ 160 chars) and, when more, `· N thoughts, click to expand`. Expanded: a `--border` left-ruled pre-wrap body, max-height 360 px, scrollable. |
| **Tool call** | monospace 13 px, 28 px left pad, colour `--tool`: `⏳/✅/❌/⏭️ name args` then ` — duration` muted (`12 ms`, `1.2 s`, `2m 05s`). Running → accent; error → red. Args summarised: up to three scalar `key=value` pairs, strings quoted and cut at 60 chars. Click toggles the output: `--code-bg` panel, 44 px indent, pre-wrap, max-height 360 px. |
| **Notice** | system line, 12 px left pad + 2 px left rule. **Info** accent; **warning** amber; **error** red. Texts: `→ handed to reviewer (1/3): …`, `← task from worker (1/3): …`, `↩ reply from reviewer arrived in this chat (2/3)`, `hand-off chain too deep (limit 3); not sending`, `pi asked for input; cancelled`, `resumed your last session in this project (/new for a fresh one)`. |

### 4.4 Composer
A bordered field (10 px radius, `--bg-alt`, 1 px `--border`; border turns
accent on focus), padding 10/12, 6 px above/below: **prompt label** `axe ›`
(accent, 600) + auto-growing `textarea` (1–200 px). Placeholder: `Message —
Enter to send, Shift+Enter for a new line, /help`. Focus jumps to it when you
start typing anywhere outside a dialog.

### 4.5 Status bar
12 px, `--dim`, right-aligned, 0/20/8 padding: `Enter send · Ctrl+Enter steer ·
Esc Esc abort · Alt+↑/↓ agents · Tab unread · /help`.

### 4.6 Toast
Amber 13 px line centred above the composer for 4 s. Used for confirmations
(`handed to reviewer`, `reloaded agent definitions`, `loaded team the_crows: …`)
and the abort double-press hint (`press Esc again to abort`).

## 5. Dialogs

All are native `<dialog>`s: `--bg`, 1 px `--border`, 12 px radius, padding
14/18, width `min(720px, 92vw)`, soft shadow, dim backdrop (`rgba(0,0,0,.45)`).
Header = h2 (15 px) + a `close · Esc` text link on the right. Esc closes.

### 5.1 Help — `/help`, `help` link, `Ctrl+K` → Help
Two plain-text sections in `<pre>` (muted, pre-wrap):
```
keys
  Enter                 send (queued as a follow-up if the agent is busy)
  Shift+Enter           new line
  Ctrl+Enter            steer a running agent
  Esc Esc               abort the running agent
  Alt+↑ / Alt+↓         previous / next agent
  Tab                   next agent with unread output (completes while you type a /command)
  Ctrl+K                command list
  click a tool line     expand or collapse its output

commands
  /to <agent> <task>  hand a task to another agent; its reply is posted back here
  /new               start a fresh session for this agent
  /team [id]         list preset teams, or load one as this project's agents; /team off
  /agents            where agent definitions live
  /reload            re-read agent files
  /help              show keys and commands
  /quit              stop the pidoors server
```

### 5.2 Command palette — `Ctrl+K`
Compact dialog (`min(560px, 92vw)`, padding 10): a borderless input
(`Type a command… (Esc to close)`) over a list of rows `command (accent,
monospace, 70 px) · description (muted)`; first row active, hover `--sel`.
Filter as you type; `Enter` runs the first match's text into the composer;
click fills it.

### 5.3 Teams — `teams` link, `/team`
Dialog with an intro line (`Loading a team writes its agents into .agents/ in
this project and replaces the team currently loaded.`) and a list of 10 rows:
**id** (600) · `Title · N agents, led by Leader` (muted) · right-aligned
`● loaded` in amber for the current one. Click loads the team (toast
`loaded team <id>: a, b, c`, the sidebar refreshes, the page resets to the
first agent).

### 5.4 Autocomplete menu (inline, in the composer)
Not a dialog: a floating list anchored above the composer (left/right 20 px,
max 860 px, bottom 86 px; `--bg-alt`, border, 10 px radius, shadow, max-height
320 px). Appears while the caret is on a `/` word:
- typing `/x` → matching commands, two columns `command · description`;
- after `/to ` → agent names, description `hand a task to <name>` (`(busy: queued)` when running);
- after `/team ` → team ids, description `load this preset team`.
Rows: 150 px accent monospace command + muted description, hover/active
`--sel`. Footer hint 12 px `--dim`: `↑/↓ choose · Tab or Enter accept · Esc
close`. Accepting fills the composer with `command ` and closes it. While
open, `Enter` accepts instead of sending.

## 6. States and transitions

| Situation | What changes |
|---|---|
| Agent starts a run | sidebar badge `⟳` (pulse), header `⟳ running`, user line appears at once, assistant text streams with `▌`. |
| Agent finishes | badge/header go idle; if it is not the selected agent its badge becomes `●` amber; `Tab` jumps to it and clears it. |
| Hand-off sent (`/to`, or a leader's `delegate` tool) | sender: `→ handed to …` notice; target: `← task from …` notice and the task as a user line; target starts running. |
| Hand-off reply arrives | sender's chat gets a user line `[reply from … · 2/3] …` with a `↩ …` notice. At depth 3 the next hop is refused with an error notice. |
| Tool running / done / failed | `⏳` accent → `✅` muted / `❌` red, with duration. |
| Follow-up queued (agent busy) | nothing visible until the run starts; the message is shown immediately as a user line. |
| Abort | first `Esc` → toast `press Esc again to abort`; second within 3 s → run stops. |
| Session resumed on open | the chat shows the previous conversation with an info notice `resumed your last session …`; `/new` clears it. |
| Team loaded / removed / `/reload` | whole page resets: sidebar rebuilt, first agent selected, transcripts reloaded. |
| Server unreachable | the SSE stream reconnects every second; API errors surface as toasts. |
| No agents | header shows `—`, composer label empty, status `0 agents`. |

## 7. Keyboard map (consolidated)

| Key | Where | Action |
|---|---|---|
| `Enter` | composer | send; while the autocomplete menu is open, accept the item |
| `Shift+Enter` | composer | new line |
| `Ctrl+Enter` / `Alt+Enter` | composer | steer the running agent |
| `Tab` | composer | accept autocomplete item; otherwise next agent with unread output |
| `Esc` | composer / dialog | close menu or dialog; otherwise arm/confirm abort |
| `↑` / `↓` | composer | navigate the menu when open; otherwise prompt history (single-line input only) |
| `Alt+↑` / `Alt+↓`, `Ctrl+P` / `Ctrl+N` | anywhere | previous / next agent |
| `Ctrl+K` | anywhere | command palette |
| any printable key | outside dialogs | focus the composer |
| click agent | sidebar | select it (clears unread) |
| click tool / thinking line | chat | expand or collapse |

## 8. Terminal UI (same model, text rendering)

`pidoors` opens a ratatui interface with identical structure and colours: a
26-column agent list (`>` highlight, `▸` running, `●` unread, name + model ·
tokens) on the left; a bordered chat pane titled ` agent  glm-5.4 · 1.6k
tokens · 1% ctx · $0.002` on the right; a 3-row composer (`agent › `, cursor,
toast line); a 1-row footer. Blocks use the same glyphs; tool lines are
`  ✅ bash command="ls" — 11 ms`, expandable with `Ctrl+Enter` on a block
selected via `Ctrl+↑/↓`. Help is an overlay panel (`/help`). Dark/light
follows `PIDOORS_THEME`, then `COLORFGBG`, then dark.
