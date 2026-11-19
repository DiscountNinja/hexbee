# Hexbee
HexBee is a hands-on automation tool. Rather than giving an LLM broad control over processing, automation, and system operations, HexBee integrates LLM calls as specialized organs within a larger software system.

The LLM handles interpretation, language, and reasoning. The program handles execution, permissions, validation, memory management, and state. By manually structuring prompts and selectively supplying context, we can break complex tasks into smaller operations and use relatively lightweight models without relying on expensive, unrestricted LLM calls.

The result is an extensible automation environment where AI provides intelligence, while the system retains control.

## Phase 1

A robust RPG system where the simple text world in YAML can be interpreted and run like a full D&D session, creating the details between the text for a dynamic adventure. 

Goal: This is the steel man of the test to make the technology and understand it.

## Phase 2

**Platform spine:** a control-plane daemon owns policy, permissions, and an embedded SQLite store. A scheduler decides *what/when*; a dispatcher decides *where*. Workers (inference, media encode, vision) execute only and report on a result channel — they never write the authoritative DB. An LLM gateway handles model selection, budgets, and provider routing separately from inference execution.

Thin desktop client and tray talk to the daemon. An **Android kiosk** is extended hardware (camera, mic, doorbell), not the archive owner. First product hex on the spine: doorbell/security (retention, vision day-summary, talk-agent behind grants). Secretary/mail remains a later hex on the same spine.

HexBee still talks to external tools as an **MCP client** (`~/.config/hexbee/mcp.toml`). RPG play stays available via the CLI; scheduled product work runs through the daemon.

```bash
cargo run -p hexbee-cli -- daemon          # control plane (localhost API)
cargo run -p hexbee-cli -- client status   # thin operator client
cargo run -p hexbee-cli -- device-sim      # kiosk simulator
```

Goal: a host runtime that can safely run real-world hexes without turning the daemon into a monolith.

## Phase 3

Company-in-a-box. Expand automation to various API’s and systems. Agent managers and project managers will create goals and put agents on a schedule to meet deadlines and fit the content pipeline you need. Individual agents will collaborate within HexBee toward project goals. Automate what we can and let the human do human things.

Goal: Create an agent pipeline that mimics a company structure & employees for auto-managed automation with human oversight.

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
Phase 2: Can HexBee safely perform useful work in the real world?
Phase 3: Can HexBee coordinate sustained work across multiple agents and systems?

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
hexbee-cli (shell)
  └── hexbee-kernel (interpreter, capability gate, commands)
        ├── hexbee-store (campaign files — source of truth)
        ├── hexbee-provider (LLM client)
        ├── hexbee-mcp (MCP client → user-configured stdio servers)
        ├── hexbee-hex-rpg (tavern module + organs)
        └── hexbee-hex-cards (21, Hearts, five-card draw)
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
