# Doorbell security hex

Host-side product hex on the Phase 2 spine.

- **Uses shared daemon APIs** — not a fork of RPG rules.
- Android kiosk posts events/clips; host stores media, applies retention (low priority first), enqueues `media.encode` then `vision.day_summary`.
- `talk.answer` is **lock** by default: operator must grant or approve before the talk agent replies.
- Vision day-summary and talk agents are jobs: scheduler (what/when) → dispatcher (where) → workers → result channel → daemon commit.

Operator:

```bash
hexbee daemon
hexbee client pair front-door
hexbee device-sim
hexbee client events
hexbee client grant talk.answer grant   # only when you want unattended talk
```
