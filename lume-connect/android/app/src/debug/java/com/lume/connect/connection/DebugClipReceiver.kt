package com.lume.connect.connection

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import com.lume.connect.LumeApp
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import org.json.JSONObject

/**
 * Debug builds only (shell only: DUMP): hands [LumeConnectionManager.handleRemoteClip] a clip
 * as the computer sends it, to check on an emulator what the app does with it.
 * `am broadcast -n <pkg>/com.lume.connect.connection.DebugClipReceiver --es kind text|image
 *  --es text … --ez secret true --es mime image/png --es b64 …`
 */
class DebugClipReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val m = JSONObject().put("t", "clip").put("from", "probe")
            .put("kind", intent.getStringExtra("kind") ?: "text")
            .put("secret", intent.getBooleanExtra("secret", false))
        intent.getStringExtra("text")?.let { m.put("text", it) }
        intent.getStringExtra("mime")?.let { m.put("mime", it) }
        intent.getStringExtra("b64")?.let { m.put("data_b64", it) }
        val done = goAsync()
        val app = context.applicationContext as LumeApp
        CoroutineScope(Dispatchers.IO).launch {
            try {
                app.connectionManager.handleRemoteClip(m)
            } finally {
                done.finish()
            }
        }
    }
}
