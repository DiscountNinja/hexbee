# The Blackfall Citadel — author notes

## How to run

1. From the repo root, start HexBee so `adventures/` is on the cwd.
2. `play rpg` → pick **The Blackfall Citadel**, or `play blackfall`.
3. Party mode: **solo** (Dewrik only), **coop** (two Dewrik-shaped seats), or **antagonist** (Dewrik + Warden, `table pvp`).

Layout: pack lives under `canon/`; session soft state under `saves/default/`. Floor `*.png` under `canon/scenes/` are author maps only.

## Intro and outro

- `intro.md` — New-game briefing (paginated).
- `outro.md` — Assassin victory ending.
- `scenes/start.yaml` id `S` is the first standable room after the briefing.

## Adaptations (engine)

Hierarchy: **kernel → hexbee-hex-rpg ruleset → adventure module**. Blackfall does not own a separate combat/talk/stealth ruleset; it calls shared helpers and only wires graph, cast, and commands.

1. **Menu discover** — `adventures/` lists packs with `hex.toml`. This pack id is **`blackfall`**.
2. **Intro / outro** — Loaded from pack root.
3. **Play** — `CitadelHex` (`adventure/blackfall`) walks the YAML exit graph. Tavern fiction (`Location` / `NpcId` / CheckKinds) stays tavern-only.
4. **Party modes** — Solo = `player1`. Co-op clones `player1` → `player1_b`. Antagonist seats `player1` + `player2` with shared PvP fog policy. **PC vs PC never auto-fights** — use `fight` commands.
5. **Scene cast** — `main` greeter; `occupants` may repeat archetype ids → `Ogre#n` + `Ogre Soldier n`. Talk/fight bind those instances via shared presence bind. Live positions use runtime `placements` (wander).
6. **Wander** — Sheets with trait/flag `wandering` / `wander` move every **3 spent** actions: random authored exit (on- or off-screen). Arrival/leave notes only if they cross the player’s room.
7. **Factions / AOS** — `relationships: { protagonist }` vs `{ antagonist }`. Opposing **NPC** hostiles attack on sight when attentive and they notice the seat (Clear = auto; concealed = contest). Asleep/busy skip. Controllable seats never AOS each other.
8. **Stealth** — Shared postures `stealth` / `hidden` (cloak) / `hiding` (props). Commands: `stealth`, `hide`, `hide behind`, `unhide`. `muffle` keeps cover on move; **`ambush` hit = instant kill** (vital). Prolonged open fights favor huge clumsy clubs (crush, long reach) vs small goblin. Sheet fields: `weapon_damage`, `weapon_reach`; size via traits (`huge` / `small`). `super-hearing` lists adjacent non-hiding occupants on look.
9. **Identifying-touch** — `touch` / `identify` / `feel` `<item>` reports durability, reach, damage type, uses (shared RPG).
10. **Locks / secrets** — Exit/prop YAML may set `lock: { key, lockpick_dc }` and exits may set `secret: { reveal, aliases }`. Seed: `S→CB1` + CB1 iron chest need `dungeon key` (sleepy ogre) or lockpick; Hall curtains reveal Laundry. NPC wander ignores locks/secrecy. Scene `alias:` (e.g. `HM` on H1–H11) marks maze cells: sticky shows `📍 Hedge Maze (H3)`, and **Paths** / `go` use room ids (`go H7`, `go CB1`) so the blind maze stays mappable.
11. **Vigilance (shared RPG)** — Alarm/protect, Detect, saferoom, wine/cupbearer live in `hexbee-hex-rpg` (`vigilance`). This pack fills them: Queen `vip`+`wine`, Warden `detect`+`cupbearer`, Throneroom `saferoom`, Cellar `wine_cellar`. Commands: `detect`, `fill glass` / `pour wine`, `take wine` / `get bottle`.
12. **Action narration** — Go / look / stealth / unlock / fight / detect / wine commit first, then shared `paint_committed_action` with locked facts. Feed order: 🪶 painted line, then short program banners (dice, Present, unlock). No LLM → same program strings as before. Model never grants loot, victory, or posture. When extending this pack’s paint organs, add Blackfall-specific `benchmark` probes (shared peer settle alone is not combat-paint coverage).
13. **Still thin** — No laundry-chute / food-elevator travel edges; no open fortress hunt without a VIP cue; vertical props not travel edges.
14. **Grants** — Default-deny; only listed writable paths. Secrets stay out of git.
15. **Universal turn loop** — `BlackfallPlay` is the `PlayAdapter`: keywords first (`blackfall_rules`), then shared SceneBind / Purpose, then the pack handlers. Tavern is a peer on the same loop.
16. **Talk pressure** — `canon/secrets.yaml` has no authored secrets, only the `generic` social DC (persuasion, 13). A persuade / intimidate / charm line at a Present NPC rolls the shared skill check (`checks::resolve_skill_check`) when the PC sheet has ability scores; the dice banner prints before the reply and sets `check_success` for the NPC line. A won roll grants nothing. Banter and offline play are unchanged. A save whose sheet only holds hp skips the roll; add `str…cha` to the sheet (see `canon/actors/p1.yaml`).
17. **Soft play (optional)** — SceneBind reads the seat room's soft interests by string scene id from the session save. None are authored by the pack.
18. **Career XP** — Default-deny. No XP is paid until the pack lists reference pools; adapters would call `try_grant_if_allowed` then.

## Scan path

Default: `adventures/` next to the process working directory.
