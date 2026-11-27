package com.hexbee.kiosk

/**
 * HexBee Android app — dual mode (same binary).
 *
 * Modes (pairing role):
 *   android_kiosk  — door greeter / security hardware
 *   android_client — on-phone operator client + device.* tool executor
 *
 * Host daemon owns policy, archive, grants, company projects.
 * Local storage is a temporary cache only — do not keep a long-term video archive.
 *
 * Kiosk:
 *   POST /v1/devices/doorbell  { pairing_token }
 *   POST /v1/devices/upload    multipart pairing_token + file
 *   POST /v1/doorbell/talk     { pairing_token, guest_line }
 *
 * Tool bus (either mode):
 *   GET  /v1/devices/tools/pending?pairing_token=…
 *   POST /v1/devices/tools/{id}/result  { pairing_token, ok, output }
 */
class MainActivity {
    // Placeholder for Android Studio project import.
    // Real implementation: OkHttp/Retrofit, CameraX, mode switch UI, tool poll loop.

    enum class Mode {
        KIOSK,
        CLIENT,
    }

    var mode: Mode = Mode.KIOSK
    var pairingToken: String = ""
    var daemonBaseUrl: String = "http://127.0.0.1:7420"

    fun pairingRole(): String = when (mode) {
        Mode.KIOSK -> "android_kiosk"
        Mode.CLIENT -> "android_client"
    }

    // --- Kiosk ---

    fun onDoorbellPressed() {
        // POST $daemonBaseUrl/v1/devices/doorbell
    }

    fun onClipReady(path: String) {
        // multipart upload to $daemonBaseUrl/v1/devices/upload
        // then delete or rotate local cache copy
    }

    fun onGuestSpoke(line: String) {
        // POST $daemonBaseUrl/v1/doorbell/talk
    }

    // --- Client / PA tool executor ---

    fun pollPendingTools() {
        // GET $daemonBaseUrl/v1/devices/tools/pending?pairing_token=…
        // for each: notify | search_web | sms.* | call.* then post result
    }

    fun reportToolResult(toolId: String, ok: Boolean, outputJson: String) {
        // POST $daemonBaseUrl/v1/devices/tools/$toolId/result
    }
}
