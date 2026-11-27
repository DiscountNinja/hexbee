# Hexbee
HexBee is a hands-on automation tool. Rather than giving an LLM broad control over processing, automation, and system operations, HexBee integrates LLM calls as specialized organs within a larger software system.

The LLM handles interpretation, language, and reasoning. The program handles execution, permissions, validation, memory management, and state. By manually structuring prompts and selectively supplying context, we can break complex tasks into smaller operations and use relatively lightweight models without relying on expensive, unrestricted LLM calls.

The result is an extensible automation environment where AI provides intelligence, while the system retains control.

## Phase 1

A robust RPG system where the simple text world in YAML can be interpreted and run like a full D&D session, creating the details between the text for a dynamic adventure. 

Goal: This is the steel man of the test to make the technology and understand it.

## Phase 2

**Personal assistant + security** on a company-structured spine — reduce load on humans.

Three programs:

| Program | Role |
|---------|------|
| **HexBee server** (`hexbee daemon`) | Policy, grants/locks, company loop, SQLite truth, **durable** video/audio/files and transcripts |
| **Android app** (`clients/android-kiosk`) | Dual mode: **Kiosk** (door greeter / security hardware) and **Client** (operator UI on-phone). Local storage is a **temp cache** only |
| **Operator client** (`hexbee client`, later GUI) | Status, events, locks, projects, Q&A — desktop/CLI companion |

The **company spine** turns objectives into projects and work orders; the execution broker alone runs tools (grant / lock / deny). Security capture and retention work **without** a working agent; greeter and PA improve them. Android executes device tools (search, SMS, call, notify, talk UI); the server never becomes a dialer.

Build order: Android dual-mode skeleton → security depth (encode / vision / transcript) → door greeter → PA device tools → company PA projects. Secretary/mail is adjacent Stage 2.5 on the same spine.

```bash
cargo run -p hexbee-cli -- daemon          # control plane (localhost API)
cargo run -p hexbee-cli -- client status   # thin operator client
cargo run -p hexbee-cli -- device-sim      # kiosk simulator
```

Goal: a local personal assistant and security layer that safely uses phone hardware while the host owns the archive.

## Phase 3

Outside agents collaborate *inside* HexBee. Expand automation across APIs and systems; external agent managers feed goals into HexBee’s company spine. Automate what we can and let the human do human things.

Goal: sustained multi-agent collaboration with HexBee as the shared control plane and human oversight.

## Technology

HexBee uses structured LLM calls to translate human intent into machine-readable instructions. The program interprets those instructions, routes them to the appropriate systems, and controls execution. 

Example.
In the RPG, an LLM is specifically asked to identify if the prompt is an action, talk, observation, or query.
Then what is the subject, identifying the thing in the scene.

We further hand that off to the path of those verbs. If it is an action, what type of action? Is the subject a character, creature (animal/monster), object, or place?

The program gets direct results from the LLM to interpret the complex language from people and breaks it down into actionable logic.

The LLM calls are not restricted to any agent; many types of agents can easily be plugged into.

## Philosophy

Phase 1: Can HexBee think and operate within a complex simulated world?
Phase 2: Can HexBee reduce human load as a local personal assistant + security system?
Phase 3: Can HexBee host outside agents collaborating on that spine?

## Brand

Main icon: [`assets/hexbee-icon.png`](assets/hexbee-icon.png) (tray / autostart / Android kiosk).

## Quick start

```bash
# classify / JSON + narration / speech
ollama pull phi4-mini
ollama pull qwen3.5:2b

cargo run -p hexbee-cli
```

At the prompt:

```text
> Play Tavern
> Play Cards
```

Live model swap (persists to `~/.config/hexbee/config.toml`):

```text
> options
> options model dialog qwen3.5:2b
> options model json phi4-mini
```

Live LLM benchmark (cold spin-up + warm runs for the configured peers):

```text
> benchmark
> benchmark dialog 5
> bench json
```

Environment (overrides the user config file):

| Variable | Meaning |
|----------|---------|
| `HEXBEE_MODEL` | Ollama tag for classify / JSON calls, and the fallback when the dialog tag is missing (default `phi4-mini`) |
| `HEXBEE_DIALOG_MODEL` | Ollama tag for narration, speech, and Purpose / SceneBind (default `qwen3.5:2b`) |
| `HEXBEE_OLLAMA_URL` | Ollama base URL (default `http://127.0.0.1:11434`) |
| `HEXBEE_CONFIG` | Path to user prefs TOML (default `~/.config/hexbee/config.toml`) |
| `HEXBEE_OLLAMA_KEEP_ALIVE` | Ollama only: keep model loaded (`-1` default, or `30m` / seconds) |
| `HEXBEE_SEED` | RNG seed for deterministic combat/checks |
| `HEXBEE_LOG_FILE` | Log path (default `logs/hexbee.log`) |
| `HEXBEE_LOG_STDERR` | Set `1` to also mirror logs to stderr |
| `HEXBEE_LLM_TRACE` | Set `1` to log full LLM system/user/raw on each retry attempt |
| `HEXBEE_MCP_CONFIG` | Path to MCP servers TOML (default `~/.config/hexbee/mcp.toml`) |
| `RUST_LOG` | tracing filter |

## Architecture

```
hexbee-cli (shell / operator client)
  ├── hexbee-kernel (play REPL: RPG Phase 1 harness)
  └── hexbee-daemon (Phase 2 server)
        ├── company spine (projects, work orders, review, budgets)
        ├── execution broker + device tool queue
        ├── media archive + retention (phone cache is temporary)
        ├── security / doorbell hex (agent-optional)
        └── later: mail hex on the same spine

clients/android-kiosk (same binary, two modes)
  ├── Kiosk  — camera, mic, doorbell, greeter, upload clips
  └── Client — status, events, locks, projects (PA operator on-phone)
```

Company operators:

```bash
hexbee client project echo: hello
hexbee client tick
hexbee client show <project_id>
hexbee client events
hexbee client pause <project_id>
hexbee client continue <project_id>
hexbee client questions <project_id>
hexbee client answer <project_id> <question_id> <text...>
hexbee client locks
hexbee client approve <lock_id>
```

## Campaign layout

Bundled campaign lives at `crates/hexbee-hex-rpg/campaign/`:

```
campaign/
  hex.toml          # module id, grants
  world.yaml        # setting, hard flags, soft details
  goals.yaml        # GM completion criteria
  scenes/*.yaml     # locations
  actors/*.yaml     # character sheets
  secrets.yaml      # authored checks (RPG)
  state.json        # current scene, actor, runtime
  transcript.jsonl  # committed beats
  snapshots/        # last commit for undo stub
```

Progress auto-saves each turn. Kill the process and reload with `load <path>` or restart `Play Tavern` from the bundled copy.

## Kernel commands (work mid-scene)

| Command | Effect |
|---------|--------|
| `help` / `?` | Deterministic commands + free-form play prompt |
| `options` | Provider, model, actor, continue budget |
| `save` | Write campaign folder |
| `load <path>` | Open a campaign folder |
| `actor <id>` / `next` | Hot-seat actor switch |
| `goal` | GM goal status from store |
| `grants` / `locks` | Capability table / pending locks |
| `mcp` / `mcp list` | Configured MCP servers and tools |
| `mcp call <server> <tool> [json]` | Propose/call a tool (needs `mcp.<server>.call` grant) |
| `approve <id>` / `deny <id>` | Release or discard a pending lock |
| `metrics` | In-process counters |
| `reset` / `restart` / `new game` | Wipe progress and start fresh (scene, HP, transcript) |
| `quit` | Save-if-dirty and exit |

## Gameplay

- Open-ended chat → interpreter → fixed action catalog → Rust rules (dice, HP, gold, endings)
- Models paint prose; Rust decides outcomes
- Hot-seat: `actor sally` or `next` to speak as another controllable sheet

See `docs/hexbee_design.md` for the full design document.

## Workspace

| Crate | Role |
|-------|------|
| `hexbee-core` | Config, logging, metrics |
| `hexbee-store` | Campaign load/save, patches, transcript |
| `hexbee-kernel` | Interpreter, capability gate, kernel loop |
| `hexbee-provider` | LLM trait + Ollama client |
| `hexbee-mcp` | MCP client (stdio servers from user config) |
| `hexbee-hex-rpg` | Tavern hex module + organs |
| `hexbee-hex-cards` | Cards hex (21, Hearts, five-card draw) |
| `hexbee-cli` | REPL binary `hexbee` |

## Tests

```bash
cargo test --workspace
```

Includes persistence round-trip, capability gate deny, and hot-seat transcript tests.
