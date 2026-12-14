package com.lume.connect.connection

import android.content.Context
import android.os.Build

data class LumeConfig(
    val deviceId: String,
    val deviceName: String,
    val token: String,
    val relayWssUrl: String,
    val tailscaleWsUrl: String,
    val hubBtMac: String,
    val headsetMac: String,
    val clipSyncEnabled: Boolean
)

class LumeSettings(context: Context) {
    private val prefs = context.getSharedPreferences("lume_connect_prefs", Context.MODE_PRIVATE)

    fun load(): LumeConfig {
        val defaultId = if (Build.MODEL.contains("Tab", ignoreCase = true)) "tablet" else "phone"
        return LumeConfig(
            deviceId = prefs.getString("device_id", defaultId).orEmpty().ifBlank { defaultId },
            deviceName = prefs.getString("device_name", Build.MODEL).orEmpty().ifBlank { Build.MODEL },
            token = prefs.getString("token", "").orEmpty(),
            relayWssUrl = prefs.getString("relay_wss_url", "").orEmpty(),
            tailscaleWsUrl = prefs.getString("tailscale_ws_url", "").orEmpty(),
            hubBtMac = prefs.getString("hub_bt_mac", "").orEmpty(),
            headsetMac = prefs.getString("headset_mac", "").orEmpty(),
            clipSyncEnabled = prefs.getBoolean("clipsync_enabled", true)
        )
    }

    fun save(cfg: LumeConfig) {
        prefs.edit()
            .putString("device_id", cfg.deviceId.trim())
            .putString("device_name", cfg.deviceName.trim())
            .putString("token", cfg.token.trim())
            .putString("relay_wss_url", cfg.relayWssUrl.trim())
            .putString("tailscale_ws_url", cfg.tailscaleWsUrl.trim())
            .putString("hub_bt_mac", cfg.hubBtMac.trim())
            .putString("headset_mac", cfg.headsetMac.trim())
            .putBoolean("clipsync_enabled", cfg.clipSyncEnabled)
            .apply()
    }
}
