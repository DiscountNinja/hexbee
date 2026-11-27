# Doorbell security hex

Host-side product hex on the Phase 2 spine (Division A — security, agent-optional).

- **Uses shared daemon APIs** — not a fork of RPG rules.
- Android **kiosk mode** posts events/clips; host stores media, applies retention (low priority first), enqueues `media.encode` then `vision.day_summary`.
- Phone storage is a **temp cache**; the daemon archive is source of truth.
- `talk.answer` is **lock** by default: operator must grant or approve before the talk agent replies (Division B greeter).
- Vision day-summary and talk agents are jobs: scheduler → dispatcher → workers → result channel → daemon commit.

## Division A milestones

1. Upload + retention under size cap (current path)
2. Real encode worker (replace stub)
3. Vision day-summary from frames (replace canned text)
4. `media.transcribe` — captions/transcripts into searchable events
5. Operator alerts on press/motion/talk without requiring a company project

PA (Division C) later answers “what happened at the door?” using the same archive.

## Operator

```bash
hexbee daemon
hexbee client pair front-door
hexbee device-sim
hexbee client events
hexbee client grant talk.answer grant   # only when you want unattended talk
```

Pair with `"role": "android_kiosk"` for greeter hardware, or `"android_client"` for on-phone operator + `device.*` tools.
