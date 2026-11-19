# Android kiosk (extended hardware)

The phone is **not** the HexBee control plane. It is extended hardware: camera, mic, touch, doorbell affordance. The host daemon owns pairing, grants, archive, retention, and agents.

## Contract (localhost / LAN API)

Base URL: `http://<host>:7420` (pair on LAN only with auth in a later hardening pass).

| Step | Method | Path | Notes |
|------|--------|------|-------|
| Pair | `POST` | `/v1/devices` | Body `{ "name", "role": "android_kiosk" }` — operator/admin; returns `pairing_token` |
| Doorbell | `POST` | `/v1/devices/doorbell` | `{ "pairing_token" }` |
| Upload clip | `POST` | `/v1/devices/upload` | multipart: `pairing_token`, `priority`, `file` |
| Talk | `POST` | `/v1/doorbell/talk` | `{ "pairing_token", "guest_line" }` — often **lock** until granted |

Do not keep a long-term video archive on the device.

## Stub today

1. Host: `hexbee daemon`
2. Simulate the phone: `hexbee device-sim`
3. Operator: `hexbee client status` / `hexbee client events`

## App skeleton

`app/` holds a minimal Kotlin single-activity outline (pair token storage + doorbell button + clip upload). Brand icon: [`assets/hexbee-icon.png`](assets/hexbee-icon.png) (same as repo [`assets/hexbee-icon.png`](../../assets/hexbee-icon.png)). Build with Android Studio when wiring a real device; until then `device-sim` exercises the same API.
