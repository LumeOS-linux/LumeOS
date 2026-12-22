package com.lume.connect.sidecar

import android.app.Activity
import android.app.AlertDialog
import android.os.Bundle
import com.lume.connect.LumeApp

/**
 * The question of [SidecarAsk] on a screen, for who touches the notification itself and not its
 * buttons. Only the button here is a yes; closed any other way, the notification goes on asking.
 */
class SidecarAskActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val id = intent.getIntExtra(SidecarAsk.EXTRA_ASK, 0)
        val ask = (application as LumeApp).sidecarAsk
        val q = ask.question(id)
        if (q == null) {
            SidecarAsk.tellOver(this)
            finish()
            return
        }
        AlertDialog.Builder(this)
            .setTitle(q.title)
            .setMessage(q.text)
            .setPositiveButton(q.label) { _, _ -> runCatching { q.yes.send() }.onFailure { SidecarAsk.tellOver(this) } }
            .setNegativeButton("Agora não") { _, _ -> ask.answered(id, false) }
            .setOnDismissListener { finish() }
            .show()
    }
}
