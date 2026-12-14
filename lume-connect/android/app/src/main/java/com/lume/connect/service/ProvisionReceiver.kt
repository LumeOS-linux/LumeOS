package com.lume.connect.service

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import com.lume.connect.LumeApp

/**
 * Allows headless provisioning via `adb shell am broadcast` (guarded by android.permission.DUMP,
 * so only uid=2000 / system can invoke it).
 */
class ProvisionReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != ACTION_PROVISION) return
        val app = context.applicationContext as LumeApp
        val cur = app.settings.load()
        val updated = cur.copy(
            deviceId = intent.getStringExtra("device_id") ?: cur.deviceId,
            deviceName = intent.getStringExtra("device_name") ?: cur.deviceName,
            token = intent.getStringExtra("token") ?: cur.token,
            relayWssUrl = intent.getStringExtra("relay_wss_url") ?: cur.relayWssUrl,
            tailscaleWsUrl = intent.getStringExtra("tailscale_ws_url") ?: cur.tailscaleWsUrl,
            hubBtMac = intent.getStringExtra("hub_bt_mac") ?: cur.hubBtMac,
            headsetMac = intent.getStringExtra("headset_mac") ?: cur.headsetMac,
            clipSyncEnabled = if (intent.hasExtra("clipsync_enabled")) {
                intent.getBooleanExtra("clipsync_enabled", cur.clipSyncEnabled)
            } else {
                cur.clipSyncEnabled
            }
        )
        app.settings.save(updated)
        runCatching { LumeForegroundService.ensureRunning(context) }
        app.connectionManager.restart()
    }

    companion object {
        const val ACTION_PROVISION = "com.lume.connect.PROVISION"
    }
}
