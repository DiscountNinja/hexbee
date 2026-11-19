# The Blackfall Citadel — author notes

## How to run

1. From the repo root, start HexBee so `adventures/` is on the cwd.
2. `play rpg` → pick **The Blackfall Citadel**, or `play blackfall`.
3. Party mode: **solo** (Dewrik only), **coop** (two Dewrik-shaped seats), or **antagonist** (Dewrik + Warden, `table pvp`).

Layout: pack lives under `canon/`; session soft state under `saves/default/`. Floor `*.png` under `scenes/` are author maps only.

## Intro and outro

- `intro.md` — New-game briefing (paginated).
- `outro.md` — Assassin victory ending.
- `scenes/start.yaml` id `S` is the first standable room after the briefing.

## Adaptations (engine)

Hierarchy: **kernel → hexbee-hex-rpg ruleset → adventure module**. Blackfall calls shared talk/fight/bind/fog/stealth/locks; it does not reimplement them.

1. **Menu discover** — pack id **`blackfall`**.
2. **Intro / outro** — pack root.
3. **Play** — `adventure/blackfall` + YAML exits; tavern `Location`/`NpcId` stay tavern-only.
4. **Party modes** — solo / coop / antagonist + shared fog policy. PC–PC = commands only (no AOS).
5. **Scene cast** — repeated archetype ids → numbered instances; bind via shared presence bind; live `placements`.
6. **Wander** — `wandering` trait/flag: every 3 spent actions, random exit (shared RPG tick).
7. **Faction AOS / stealth / identify-touch / locks / secrets** — shared RPG; YAML `lock` + `secret` on exits/props. Seed: `S→CB1` + CB1 chest (`dungeon key`); Hall curtain → Laundry.
8. **Still thin** — vertical props, fortress alarm, assassination CheckKinds.
9. **Grants** — default-deny.

## Scan path

Default: `adventures/` next to the process working directory.
