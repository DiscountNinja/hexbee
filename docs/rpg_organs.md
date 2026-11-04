# RPG module organs and calls

Troubleshooting snapshot of the live organ path versus scaffold organs in `hexbee-hex-rpg`. Revisit when routing, bind, or paint misbehaves.

Source: `crates/hexbee-hex-rpg/src/organs/` and `game.rs` (`handle_line` → `route_line` → `dispatch_purpose`).

**Authority order:** rules and lexicon → SceneBind → Purpose → handlers (Check / Apply) → dialogue and cast paint. Models do not grant loot, finish goals, or rewrite canon.

## Live turn pipeline

```mermaid
flowchart TD
  line[handle_line] --> gates[operator_lexicon_clarify]
  gates --> route[route_line]
  route --> rules[rules_and_lexicon]
  route --> sb[scene_bind]
  route --> purpose[purpose_classify]
  rules --> dispatch[dispatch_purpose]
  sb --> dispatch
  purpose --> dispatch
  dispatch --> talk[handle_talk]
  dispatch --> query[handle_query]
  dispatch --> act[handle_act]
  talk --> bind[bind_named_subject]
  bind --> talkFn[talk]
  talk --> sticky[sticky_or_scene_main]
  sticky --> talkFn
  talkFn --> check[legality_and_d20]
  check --> twoBeat[talk_two_beats]
  twoBeat --> pcLine[generate_player_line]
  twoBeat --> npcLine[generate_npc_line]
  act --> dir[direction_try_specific]
  dir --> sb
  act --> plan[heuristic_interpret_plan]
  act --> apply[apply_action]
  apply --> narrAct[generate_action_narration]
  act --> look[narrate_here]
  look --> sceneNarr[generate_scene_narration]
  act --> travel[describe_scene_change]
  travel --> trans[generate_scene_transition]
  talkFn --> ambient[generate_ambient_cast]
  gates --> soft[propose_soft_detail]
```

## Organs inventory

### Live on hot path

- **Purpose** (`organs/purpose.rs`) — Talk | Act | Query | Ambiguous
- **SceneBind** (`organs/scene_bind.rs`) — closed-set action + target id
- **Dialogue** (`organs/dialogue.rs`) — Narrator / Actor prose via `generate_*`
- **Cast** (`organs/cast.rs`) — ambient cast, soft detail, speech helpers
- **GM** (`organs/gm.rs`) — goal progress only (no LLM)
- **Interpret** (`organs/interpret.rs`) — `heuristic_interpret_plan` on Act; LLM planner retired

### Scaffold / off path

- **Director** (`organs/director.rs`) — unused
- **ActorOrgan** (`organs/actor.rs`) — unused wrapper; live calls `generate_npc_line`
- **Judge / competency** (`organs/judge.rs`, `organs/competency.rs`) — unused; Checks are d20
- **NarratorOrgan** (`organs/narrator.rs`) — not compiled

## Caller → callee (live)

```mermaid
flowchart LR
  game[game.rs] -->|classify| purpose
  game -->|bind| scene_bind
  game -->|narrate_act| dialogue
  game -->|cast_soft| cast
  game -->|Act_fallback| interpret_h[heuristic_interpret_plan]
  module[module.rs] -->|goals| gm[GmOrgan]
  direction[direction.rs] -->|bind| scene_bind
  dialogue --> cast
```
