package com.lume.connect.universal

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.Settings

/**
 * Dragging from the device to the computer needs "Display over other apps": the [Catcher]
 * strip is an overlay. Only the user gives it, from the app's own screen ([settingsIntent]),
 * after reading what it is for; nothing grants it behind their back. Without it, only this
 * feature is off (the device says so, see [Catcher]); everything else works.
 */
object DragToComputer {
    private const val PREFS = "lume_universal"
    private const val ASKED = "overlay_asked"
    private const val TOLD_AT = "overlay_told_at"
    /** The device reminds that the feature is off at most this often. */
    private const val TELL_EVERY_MS = 24 * 3600 * 1000L

    fun allowed(ctx: Context): Boolean = Settings.canDrawOverlays(ctx)

    /** The system screen where the user allows it for this app. */
    fun settingsIntent(ctx: Context): Intent =
        Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION, Uri.parse("package:${ctx.packageName}"))

    /** The app's own screen explains and asks once; the Health tab keeps the switch after. */
    fun shouldAsk(ctx: Context): Boolean =
        !allowed(ctx) && !prefs(ctx).getBoolean(ASKED, false)

    fun asked(ctx: Context) {
        prefs(ctx).edit().putBoolean(ASKED, true).apply()
    }

    /** Whether to remind now that a drag toward the computer could not be caught. */
    internal fun tellNow(ctx: Context): Boolean {
        val p = prefs(ctx)
        val now = System.currentTimeMillis()
        if (now - p.getLong(TOLD_AT, 0L) < TELL_EVERY_MS) return false
        p.edit().putLong(TOLD_AT, now).apply()
        return true
    }

    private fun prefs(ctx: Context) = ctx.applicationContext.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
}
