package com.lume.connect.service

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import com.lume.connect.LumeApp

/**
 * Answers `adb shell am broadcast` with the id of the pairing: the desktop matches the device on
 * its cable with the paired one, to go on without the cable (`lume-universal`, `peers.rs`).
 * Nothing before the pairing, and never the token.
 */
class IdentityReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val cfg = (context.applicationContext as LumeApp).settings.load()
        if (isOrderedBroadcast && cfg.token.isNotBlank()) resultData = cfg.deviceId
    }
}
