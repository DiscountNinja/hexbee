# Android app (kiosk + client)

The phone is **not** the HexBee control plane. One binary, two modes:

| Mode | Pairing `role` | Job |
|------|----------------|-----|
| **Kiosk** | `android_kiosk` | Door greeter / security hardware: camera, mic, doorbell, clip upload, talk UI |
| **Client** | `android_client` | On-phone operator surface: status, events, locks, projects; executes `device.*` tools |

The host daemon owns pairing, grants, archive, retention, company projects, and agents. **Local storage is a temporary cache** (rolling time/size cap). Durable video/audio/files and transcripts live on the server.

## Contract (localhost / LAN API)

Base URL: `http://<host>:7420` (pair on LAN only; auth hardening later).

### Pairing

| Step | Method | Path | Notes |
|------|--------|------|-------|
| Pair | `POST` | `/v1/devices` | Body `{ "name", "role": "android_kiosk" \| "android_client" }` — operator/admin; returns `pairing_token` |

### Kiosk (security / greeter)

| Step | Method | Path | Notes |
|------|--------|------|-------|
| Doorbell | `POST` | `/v1/devices/doorbell` | `{ "pairing_token" }` |
| Upload clip | `POST` | `/v1/devices/upload` | multipart: `pairing_token`, `priority`, `file` |
| Talk | `POST` | `/v1/doorbell/talk` | `{ "pairing_token", "guest_line" }` — often **lock** until granted |

### Device tool bus (PA + locks)

Company broker / PA enqueues tool work after grant or operator approve. The phone polls and reports:

| Step | Method | Path | Notes |
|------|--------|------|-------|
| Poll pending | `GET` | `/v1/devices/tools/pending?pairing_token=…` | Returns pending `device.*` requests for this device |
| Report result | `POST` | `/v1/devices/tools/{id}/result` | `{ "pairing_token", "ok", "output" }` |

Capabilities (server grant table; Android executes):

| Capability | Default | Android action |
|------------|---------|----------------|
| `device.notify` | grant / lock | Local notification |
| `device.search_web` | lock | Search UI / result digest |
| `device.sms.send` | **hard lock** | SMS send — approve shows To + body |
| `device.sms.read` | lock | Read SMS per policy |
| `device.call.place` | **hard lock** | Dialer — approve shows number |
| `device.call.end` | lock | End call |

No silent SMS/call: lock payloads must match what the operator approved.

### Operator client routes (client mode)

Thin client against the same daemon (also available as `hexbee client` on desktop):

- `GET /v1/status`, `/v1/events`, `/v1/locks`, `/v1/projects`
- `POST /v1/locks/{id}/approve` / `deny`
- Company tick / answer when acting as operator

## Cache policy

- Keep only a short rolling cache for retry/upload and live greeter.
- After successful upload (or TTL), delete local copies.
- Never treat the phone as the archive of record.

## Stub / skeleton today

1. Host: `hexbee daemon`
2. Simulate kiosk: `hexbee device-sim`
3. Operator: `hexbee client status` / `events` / `locks`
4. App: Kotlin outline under `app/` — mode switch, doorbell/upload hooks, tool poll/result stubs

Build with Android Studio when wiring a real device. Brand icon: [`assets/hexbee-icon.png`](assets/hexbee-icon.png) (same as repo [`assets/hexbee-icon.png`](../../assets/hexbee-icon.png)).

## Build order (Phase 2)

1. Dual-mode skeleton (this contract)
2. Security depth on host (encode / vision / transcript)
3. Greeter talk loop
4. PA tools (`notify` → SMS/call/search)
5. Company projects that compose door + messaging
