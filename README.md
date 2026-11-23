# pidors

A multi-agent system on top of [pi](https://pi.dev): persistent, named coding
agents you talk to individually, which can hand work to each other. The
interface is a terminal UI with the **agent list on the left** and the
**selected agent's chat on the right**.

> Status: **Milestone 1** (core + debugging CLI). The TUI is Milestone 2.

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

## Commands (Milestone 1)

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
cargo test     # unit tests + integration tests against a scripted fake pi
cargo run -- agents
```

No test needs a model call. `crates/core/tests/fake_pi.rs` contains a fake
`pi --mode rpc` that speaks the same JSONL protocol.

## Layout

| Crate | Role |
|---|---|
| `crates/core` | Agent definitions, registry, pi RPC client. UI-agnostic. |
| `crates/pidors` | Binary; today a debugging CLI, from M2 the TUI. |
| `crates/web` (planned) | Thin web shell over `core`. |
| mac app (planned) | Thin native shell over `core`. |

See `ROADMAP.md` for what is deliberately not built yet.
