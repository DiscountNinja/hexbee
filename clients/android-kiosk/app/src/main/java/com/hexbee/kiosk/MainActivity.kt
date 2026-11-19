package com.hexbee.kiosk

/**
 * Android kiosk stub — extended hardware only.
 *
 * Wire to host HexBee daemon:
 *   POST /v1/devices/doorbell  { pairing_token }
 *   POST /v1/devices/upload    multipart pairing_token + file
 *
 * Policy, retention, and agents live on the host. Do not archive video here.
 */
class MainActivity {
    // Placeholder for Android Studio project import.
    // Real implementation: OkHttp/Retrofit to daemon base URL, CameraX short clip, button → doorbell.
    var pairingToken: String = ""
    var daemonBaseUrl: String = "http://127.0.0.1:7420"

    fun onDoorbellPressed() {
        // POST $daemonBaseUrl/v1/devices/doorbell
    }

    fun onClipReady(path: String) {
        // multipart upload to $daemonBaseUrl/v1/devices/upload
    }
}
