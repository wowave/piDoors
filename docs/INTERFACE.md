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
2. **Greys for the interface, colour for events.** Everything is neutral
   grey. Colour appears only when something happened: green while an agent
   works, amber for a warning, red for an error.
3. **Everything is a block.** A conversation is a vertical list of blocks —
   user line, assistant Markdown, thinking, tool call, notice — each with one
   visual grammar.
4. **Progressive disclosure.** Tool output and reasoning are one line until
   clicked. Long content never pushes the layout.
5. **Keyboard-first, mouse-complete.** Every action has a key; every element
   is clickable.

## 3. Tokens (as implemented in `crates/web/assets/app.css`)

Follows the system light/dark setting. Both palettes:

| Token | Light | Dark | Used for |
|---|---|---|---|
| `--bg` | `#ffffff` | `#171716` | chat background, composer, dialogs |
| `--surface` | `#f6f6f4` | `#1f1f1d` | sidebar, user messages, code, tool output |
| `--fg` | `#1b1b19` | `#e9e9e4` | primary text, primary buttons, unread dot |
| `--muted` | `#6b6b66` | `#9a9a93` | secondary text, meta, thinking, tool lines |
| `--faint` | `#a3a39d` | `#62625d` | hints, placeholders, status bar |
| `--line` | `#e4e4e0` | `#2d2d2a` | 1 px separators and borders |
| `--sel` | `#ebebe7` | `#2b2b28` | hover / selected background |
| `--signal` | `#1a7f4f` | `#4fbf8b` | an agent or a tool is working |
| `--warn` | `#9a6700` | `#d9a441` | warning notices |
| `--error` | `#c0392b` | `#ef6b5e` | errors, failed tools |

- **Type**: system UI stack (`ui-sans-serif, system-ui`), 15 px / 1.55. Monospace `ui-monospace, SFMono-Regular, Menlo` for code and tool lines. Agent names 14–15 px semibold; meta 12 px; working-out lines 13 px.
- **Radius**: 4–6 px (code, chips, buttons, list items), 8 px (user messages, cards, menus), 10 px (composer, dialogs).
- **Spacing**: sidebar 248 px. Content column max 760 px, shared by the chat, the composer and the status bar. Chat padding 24 px.
- **Motion**: the working dot pulses 1.6 s (opacity 1 → 0.3); off with reduced motion. Nothing else animates.
- **Marks**: text only. Tool lines start with `…` working, `✓` done, `✕` failed, `–` skipped. `▌` is the streaming cursor. Status is shown by dots, not glyphs.
- **Links** are the text colour, underlined. **Focus** is a 2 px outline in the text colour.

## 4. Layout — the main window

```
┌ 248 ─────────────────┬──────────────────────────────────────────────────────┐
│ piDoors  pi 1.8.0    │ (o) agent-name                 ● Working  glm-5.4 · 1,700 tokens │
│                      │     Team title / Chat title                           │
│ (o) axe            ● │──────────────────────────────────────────────────────│
│     glm-5.4 · 1.7k   │  ┌ message from the user ───────────────────────┐    │
│ (o) dollar-bill    ● │  └──────────────────────────────────────────────┘    │
│     glm-5.4          │      Thinking first line …                            │
│ (o) mafee            │      ✓ search_web_pages query="…"  1.2 s              │
│     glm-5.4          │  (o) assistant Markdown … ▌                           │
│   …                  │      │ ↩ reply from taylor-mason arrived (2/3)        │
│                      │                                                       │
│ Chats  Teams  Help   │  ┌ To axe  Write a message, or / for commands  [Send]┐│
│ 8 agents, 1 working  │  Enter sends. Shift+Enter adds a line. …              │
└──────────────────────┴──────────────────────────────────────────────────────┘
```

Grid: two columns `248px 1fr`, height = viewport; `overflow: hidden` on
body. Main column is a flex column: header · chat (scrolls) · composer ·
status bar.

### 4.0 Phones and narrow windows (≤ 720 px)
One column. The sidebar becomes a strip across the top: a horizontally
scrolling row of agents (34 px avatar with the name under it, status dot on
the avatar's corner; the selected one is scrolled into view) and a **Menu**
button at the right that opens `Chats`, `Teams`, `Help` as a small popover.
The header keeps the avatar, name, chat title and state; team name and usage
are dropped. In the chat, assistant text and the working-out lines use the
full width (no avatar column). The composer has no `To …` label, its
placeholder is `Message`, and it respects the bottom safe area; the status
bar is hidden. Dialogs fill the width; the team grid is one column. All text
fields are 16 px so iOS does not zoom on focus.

On touch devices `Enter` adds a line and the **Send** button sends; fields
are not focused automatically, so the keyboard only opens when asked.

### 4.1 Sidebar (left pane)
- **Brand row**: `piDoors` (semibold) + `pi <version>` faint, 12 px.
- **Agent list** (`<ul>`), scrolls independently; the loaded team's leader comes first, the rest alphabetically. Each item: 28 px avatar, then two lines, then a status dot.
  - line 1: **name** (14 px, ellipsis).
  - line 2 (12 px muted): model short name (`glm-5.4`, `default` if unknown) and `· 1.7k` token count once known.
  - **status dot** (8 px, right): solid `--fg` when the agent has unread output (takes precedence), pulsing `--signal` while it works, nothing otherwise.
  - states: default · hover and selected both `--sel`.
- **Avatars**: the stored photo when there is one, else the agent's emoji (or initials) on a grey disc.
- **Sidebar footer** (border-top): text buttons `Chats`, `Teams`, `Help` (muted, text colour on hover); below them a faint count `8 agents, 1 working` (`…, 3 started` when none is working).

### 4.2 Chat header
One block, padding 10/24, border-bottom. Left: 34 px avatar, **agent name** (15 px semibold), and under it one muted 12 px line `Team title / Chat title` (hover either for details: the team's mission and how it works; when the chat started). Right: **state** (`Working` in `--signal` with a pulsing dot · `Idle` · `Not started`) and **usage** in tabular numerals: `glm-5.4 · 1,700 tokens · 1% ctx · $0.002`; `· fresh` before the first message.

### 4.3 Chat (scroll area)
Centred column, max 760 px. Follow behaviour: sticks to the bottom unless the
user scrolled up (≥ 40 px from the end); scrolling back to the bottom
re-engages following. An empty chat says `No messages yet. Write below to start.`

| Block | Visual |
|---|---|
| **User** | a `--surface` panel with a 1 px border, 8 px radius, padding 10/14, `pre-wrap`. Starts a new exchange, so it has 24 px above it. |
| **Assistant** | 28 px avatar + Markdown (`marked`, GFM + line breaks, sanitised to an allowlist): code on `--surface` with a border; headings 1–1.2 em semibold; underlined links; tables with row rules only; blockquotes 2 px left rule, muted. While streaming the block carries a steady `▌` after the text. |
| **Thinking** | one block per run, 13 px muted, indented 40 px so it lines up with the assistant text. One line: faint `Thinking` then the first non-empty line (≤ 160 chars, ellipsis). Click to expand into a `--surface` panel, max-height 360 px, scrollable. |
| **Tool call** | monospace 12.5 px, same indent: mark, **name** in the text colour, muted args, faint duration (`12 ms`, `1.2 s`, `2m 05s`). Working → mark in `--signal`; failed → whole line red. Args summarised: up to three scalar `key=value` pairs, strings quoted and cut at 60 chars. Click toggles the output panel (as for thinking). |
| **Notice** | system line, 13 px, same indent, 2 px left rule. **Info** muted; **warning** amber; **error** red. Texts: `→ handed to reviewer (1/3): …`, `← task from worker (1/3): …`, `↩ reply from reviewer arrived in this chat (2/3)`, `hand-off chain too deep (limit 3); not sending`, `pi asked for input; cancelled`, `resumed your last session in this project (/new for a fresh one)`. |

### 4.4 Composer
A bordered field (10 px radius, `--bg`, 1 px `--line`; border darkens on
focus), as wide as the chat column: muted label `To axe` + auto-growing
`textarea` (1–200 px) + a **Send** button. Placeholder: `Write a message, or /
for commands`. The button is disabled while the field is empty; while the
agent is working and the field is empty it becomes **Stop** and aborts the
run at once. Focus jumps to the field when you start typing anywhere outside
a dialog.

### 4.5 Status bar
11.5 px, `--faint`, under the composer and aligned with it: `Enter sends.
Shift+Enter adds a line. Ctrl+Enter redirects a working agent. Esc twice stops
it. Ctrl+K for commands.`

### 4.6 Toast
A small dark pill (text colour as background) floating above the composer for
4 s. Used for confirmations (`handed to reviewer`, `reloaded agent
definitions`, `loaded team the_crows: …`) and the stop double-press hint
(`press Esc again to abort`).

## 5. Dialogs

All are native `<dialog>`s: `--bg`, 1 px `--line`, 10 px radius, padding
18/20, width `min(720px, 92vw)`, soft shadow, dim backdrop (`rgba(0,0,0,.35)`).
Header = h2 (16 px) + a `Close` text button on the right. Esc closes. Primary
buttons are the text colour with the background colour as text; secondary
buttons are outlined.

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
(`Type a command… (Esc to close)`) over a list of rows `command (monospace,
70 px) · description (muted)`; first row active, hover `--sel`.
Filter as you type; `Enter` runs the first match's text into the composer;
click fills it.

### 5.3 Teams — `Teams` button, `/team`
Wide dialog (`min(1120px, 94vw)`). Toolbar: **New team…** (primary, opens the
team wizard), a filter field and a count
(`13 of 13 teams`). Below, a grid of cards (min 330 px), one per team:
**title** + `N agents` (and a dark `Loaded` tag on the current one, whose card
has a text-colour border) · source line (`tv series, 2004–2012, David Shore`)
· the mission · one chip per member (avatar, **name**, muted role; the
leader's chip has a darker border; hover for the real name and archetype) ·
`About the team` (expands setting, leadership, dynamics) · a **Load team**
button (`Restart team` on the loaded one), a **Find photos** button and the
team id. Find photos searches the web for a portrait of each character of
*that* team and stores them as avatars; one search runs at a time, the card
it is for shows `Searching…` then `Downloading 2/6…`, and the other cards'
buttons are disabled meanwhile. Member chips show the stored photo when there
is one. Loading shows a
toast `loaded team <id>: a, b, c`, refreshes the sidebar and resets the page
to the first agent.

### 5.4 Autocomplete menu (inline, in the composer)
Not a dialog: a floating list anchored above the composer (left/right 20 px,
max 760 px; `--bg`, border, 8 px radius, shadow, max-height
320 px). Appears while the caret is on a `/` word:
- typing `/x` → matching commands, two columns `command · description`;
- after `/to ` → agent names, description `hand a task to <name>` (`(busy: queued)` when running);
- after `/team ` → team ids, description `load this preset team`.
Rows: 150 px monospace command + muted description, hover/active
`--sel`. Footer hint 12 px `--faint`: `↑/↓ choose · Tab or Enter accept · Esc
close`. Accepting fills the composer with `command ` and closes it. While
open, `Enter` accepts instead of sending.

### 5.x Share as a web page (`#share`)

Opened by the **Share** link on a message the user typed (top right of the
message; shown on hover, always on touch). Teammates' messages have none.
One checkbox (include reasoning, tool output and teammates' replies),
**Publish** and **Preview**. After publishing: the page's address, a
**Copy link** button and a note that a new page can take a minute. The
published page uses its own look (`assets/export.html`): Jost, white cards
with dark borders and hard shadows, coral accent.

## 6. States and transitions

| Situation | What changes |
|---|---|
| Agent starts a run | sidebar dot pulses green, header says `Working`, the composer button offers `Stop`, the user message appears at once, assistant text streams with `▌`. |
| Agent finishes | dot and header go idle; if it is not the selected agent its dot turns solid (unread); `Tab` jumps to it and clears it. |
| Hand-off sent (`/to`, or a leader's `delegate` tool) | sender: `→ handed to …` notice; target: `← task from …` notice and the task as a user line; target starts running. |
| Hand-off reply arrives | sender's chat gets a user line `[reply from … · 2/3] …` with a `↩ …` notice. At depth 3 the next hop is refused with an error notice. |
| Tool running / done / failed | `…` green → `✓` muted / `✕` red, with duration. |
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
