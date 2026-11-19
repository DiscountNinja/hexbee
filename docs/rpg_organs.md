# RPG module organs and calls

Troubleshooting snapshot of the live organ path versus scaffold organs in `hexbee-hex-rpg`. Revisit when routing, bind, or paint misbehaves.

Source: `crates/hexbee-hex-rpg/src/organs/`, `crates/hexbee-hex-rpg/src/turn/`, and the adventure adapters (`game.rs` for the tavern, `adventure/blackfall/play.rs` for Blackfall).

## Universal turn loop

Every adventure runs the same loop through `turn::route_line` over a `PlayAdapter`:

1. **Keywords first.** The adapter's `normalize` + `rule_hits` (and lexicon, when the pack has one) decide the move without a model. A keyword hit never waits on SceneBind or Purpose.
2. **SceneBind** (closed candidate list from the adapter's `scene_candidates`, soft interests from `scene_interests`) fills in a target for free language.
3. **Purpose** classifies what is left: Talk | Act | Query | Ambiguous.
4. **Adapter handlers** resolve the move with shared RPG rules and check legality. The program commits the outcome.
5. **Paint.** Models dress committed outcomes (`paint_committed_action`, `generate_npc_line`). They never grant loot, finish goals, or rewrite canon.

Packs supply rules, candidates, and resolve handlers. They do not fork the router. Tavern (`TavernGame`) and Blackfall (`BlackfallPlay`) are peers on this loop; neither keeps a private route helper.

**Talk legality.** Social pressure resolves through the shared skill roller (`checks::resolve_skill_check`, `secrets::bind_skill_pressure`). The roll sets `DialogueRequest.check_success` and locked facts; it grants nothing. Tavern story beats keep `CheckKind` as a thin wrapper over the same roller.

**Soft play and career are optional.** Soft scene keys are string scene ids (`soft_play::interests_in_scene`). Career grants are default-deny: `try_grant_if_allowed` pays out only for reference ids a pack lists in its pools.

**Authority order:** rules and lexicon → SceneBind → Purpose → handlers (Check / Apply) → dialogue and cast paint. Models do not grant loot, finish goals, or rewrite canon.

## Live turn pipeline

```mermaid
flowchart TD
  line[handle_line] --> gates[operator_lexicon_clarify]
  gates --> route[turn_route_line]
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
- **Arrival paint cache** (`scene::arrival_cache_key` + soft `paint_cache`) — program reuses Narrator arrival prose when director-owned room state is unchanged; deliberate `look` / `narrate_here` stays live

### Scaffold / off path (not a second hot path)

Kept for reference and tests. Do not route live turns through them.

- **Director** (`organs/director.rs`) — scaffold, unused on the live path
- **Actor** (`organs/actor.rs`) — scaffold wrapper; live calls `generate_npc_line`
- **Judge / competency** (`organs/judge.rs`, `organs/competency.rs`) — scaffold; live checks are d20 via `checks::resolve_skill_check`
- **NarratorOrgan** (`organs/narrator.rs`) — not compiled

## Caller → callee (live)

```mermaid
flowchart LR
  game[turn::route_line] -->|classify| purpose
  game -->|bind| scene_bind
  game -->|narrate_act| dialogue
  game -->|cast_soft| cast
  game -->|Act_fallback| interpret_h[heuristic_interpret_plan]
  module[module.rs] -->|goals| gm[GmOrgan]
  direction[direction.rs] -->|bind| scene_bind
  dialogue --> cast
```
