package com.lume.connect.inuse

import android.content.ContentProvider
import android.content.ContentValues
import android.database.Cursor
import android.net.Uri
import android.os.Binder
import android.os.Bundle
import android.os.Process
import com.lume.connect.LumeApp

/**
 * Where the mirror of this screen, which the shell runs and not this app, says that it is on
 * ([InUse.mirror]). For the shell only.
 */
class MirrorProvider : ContentProvider() {
    /** The mirror holds it, to see this app go. */
    private val alive = Binder()

    override fun onCreate() = true

    override fun call(method: String, arg: String?, extras: Bundle?): Bundle {
        val who = Binder.getCallingUid()
        if (who != Process.SHELL_UID && who != 0) throw SecurityException("for the mirror only")
        val binder = extras?.getBinder("binder")
        val ok = method == "on" && binder != null && extras.getInt("v") == 1 && run {
            val road = when (extras.getString("way")) {
                "cable" -> Road.CABLE
                "wifi" -> Road.WIFI
                "tailnet" -> Road.TAILNET
                "relay" -> Road.RELAY
                else -> null
            }
            val token = Binder.clearCallingIdentity()
            try {
                val inUse = (context!!.applicationContext as LumeApp).inUse
                val host = InUse.plain(extras.getString("host").orEmpty()).ifEmpty(inUse::desktop)
                inUse.mirror(binder, Turn(extras.getLong("since"), host, road))
            } finally {
                Binder.restoreCallingIdentity(token)
            }
        }
        return Bundle().apply {
            putBoolean("ok", ok)
            if (ok) putBinder("binder", alive)
        }
    }

    override fun query(u: Uri, p: Array<String>?, s: String?, a: Array<String>?, o: String?): Cursor? = null
    override fun getType(uri: Uri): String? = null
    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, s: String?, a: Array<String>?) = 0
    override fun update(uri: Uri, v: ContentValues?, s: String?, a: Array<String>?) = 0
}
