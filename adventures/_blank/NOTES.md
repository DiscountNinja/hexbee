# Blank adventure — how to use

1. Copy `adventures/_blank` to `adventures/your_id` (no leading `_`).
2. Edit `hex.toml`: set unique `id` and display `name`.
3. Fill `intro.md`, `outro.md`, `world.md`, `goals.yaml`, `secrets.yaml`, `scenes/`, `actors/`.
4. Restart HexBee (or open the RPG menu). The scanner lists packs under `adventures/` that have `hex.toml` or `canon/hex.toml`.

## Intro and outro

- `intro.md` — New-game briefing (instructions, setting). Not a walkable room.
- `outro.md` — Victory ending only.
- Long text is **paginated** by the CLI to fit one framed screen; press space to continue. No manual page markers required.

`scenes/start.yaml` is the first place after the intro.

### Scene cast

```yaml
main: npc_example          # greeter (optional)
occupants:
  - npc_example
  - guard                 # repeat the same id for duplicates
  - guard
```

Do not use `npc1` / `npc2` fields. Empty `occupants` falls back to `main` alone. The hex numbers duplicate display names (`Guard 1`, `Guard 2`).

## Adaptations (engine)

Keep this section honest when the program changes.

1. **Menu discover** — `adventures/` is scanned for `id` / `name` in `hex.toml`. `_`-prefixed folders are templates and skipped.
2. **Intro / outro load** — Campaign loads optional `intro.md` / `outro.md` from the pack root. Bundled tavern ships them under `crates/hexbee-hex-rpg/canon/`.
3. **Play** — Pack `id` must match a registered adventure module (`tavern`, `blackfall`, …). Modules sit on the shared RPG ruleset in `hexbee-hex-rpg` (combat, skills, bind, fog, organs).
4. **Adventure vs rules** — Fiction and place graphs live in the pack / adventure module. Do not fork a new combat or talk stack per adventure; extend shared rules and supply data.
5. **Commit-then-paint** — After shared RPG resolve, call `paint_committed_action` with `locked_outcome` facts the adventure already committed (`success=`, `dest=`, `posture=`, rolls). The model paints sensory prose only; dice / Present / unlock banners stay program lines. Offline → fallback strings unchanged.
6. **Shared vigilance tags** (opt-in via YAML; any adventure):
   - Scene `flags.saferoom` / `safe_room` — VIP protect destination.
   - Scene `flags.wine_cellar` or props like `Wine Bottles` — cupbearer restock room.
   - Actor traits: `vip`, `wine` / `wine-drinker`, `detect`, `cupbearer`, plus faction via `relationships`.
   - Body or loud fight → attentive antagonist **Int** check → **Protect VIP** for **3 spent** actions (path toward saferoom).
   - `detect`: two spent turns (cast, then resolve); move/fight cancels; resolve clears concealment in that room.
   - Wine glass empties every **4 spent** actions; cupbearer bottle holds **3–6** pours; empty → fetch from wine cellar. Protect/Detect outrank cupbearer.
7. **Grants** — Default-deny; only paths in `hex.toml` grants are writable. Secrets stay out of git.
8. **Universal turn loop** — Every pack runs `turn::route_line`: **keywords first**, then SceneBind over your closed candidate list, then Purpose, then your handlers. The pack supplies rules, candidates, and resolve; it does not add a second router.
9. **Talk pressure** — `secrets.yaml` `generic` (skill + `base_dc`) is enough: a persuade / intimidate / charm line rolls the shared skill check against the PC sheet's ability scores (`stats: str…cha`, skill names in `traits`). An authored secret with its own `skill`, `base_dc`, and `bind_any` overrides the generic DC for that holder. A talk roll informs the NPC reply; it never grants loot, victory, or flags.
10. **Soft play and career (optional)** — Soft scene keys are string scene ids under the save's `scenes/`. XP grants are default-deny until a pack lists reference pools (`progress:` on actor sheets).
11. **Maze room ids (alias)** — Optional scene field `alias: HM` (or any short string) marks a maze-style cell. Sticky location becomes `📍 Hedge Maze (H3)` so you always know which room you are in. **Paths** / `go` list destination **room ids** (`H1`, `H7`, `CB2`) — not anonymous local slots like `HM1`. Locks, wander, and secrets still use real `target` ids. Omit `alias` for ordinary rooms (location shows the name only).

## Scan path

Default: `adventures/` next to the process working directory (repo root when you run from the project).
