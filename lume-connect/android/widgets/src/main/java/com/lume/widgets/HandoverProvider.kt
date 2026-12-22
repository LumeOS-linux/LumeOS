package com.lume.widgets

import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.content.pm.PackageManager
import android.database.Cursor
import android.net.Uri
import android.os.Bundle

/**
 * Hands the routines over to Lume (com.lume.routines.migration.Handover): call("read") answers
 * with every setting, its default when it was never changed, and what the old app still had to
 * undo. Reads only, and to Lume alone: the permission is not enough, since it is Lume's to define
 * and any app could define it where Lume is not installed.
 */
class HandoverProvider : ContentProvider() {
    override fun onCreate(): Boolean = true

    override fun call(method: String, arg: String?, extras: Bundle?): Bundle? {
        if (method != "read") return null
        // Not every platform version checks a provider's permission on call().
        context!!.enforceCallingPermission("$LUME.permission.BRIDGE", "Lume only")
        val pm = context!!.packageManager
        // callingPackage is checked by the system against the caller's uid.
        if (callingPackage != LUME || pm.checkSignatures(context!!.packageName, LUME) != PackageManager.SIGNATURE_MATCH) {
            throw SecurityException("Lume only, signed with this app's key")
        }
        val p = context!!.getSharedPreferences("lume_routines_prefs", Context.MODE_PRIVATE)
        return Bundle().apply {
            putInt("version", 1)
            for (k in FLAGS) putBoolean(k, p.getBoolean(k, false))
            putString("dark_wp", p.getString("dark_wp", null).orEmpty().ifBlank { "/sdcard/Pictures/Wallpapers/escuro.jpg" })
            putString("light_wp", p.getString("light_wp", null).orEmpty().ifBlank { "/sdcard/Pictures/Wallpapers/claro.jpg" })
            putString("anim_widget_type", p.getString("anim_widget_type", null).orEmpty().ifBlank { "animator" })
        }
    }

    override fun query(uri: Uri, p: Array<out String>?, s: String?, a: Array<out String>?, o: String?): Cursor? = null
    override fun getType(uri: Uri): String? = null
    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, s: String?, a: Array<out String>?): Int = 0
    override fun update(uri: Uri, v: ContentValues?, s: String?, a: Array<out String>?): Int = 0

    private companion object {
        const val LUME = "com.lume.connect"
        val FLAGS = listOf(
            "airplane_screen_off", "powersave_screen_off", "auto_anim_in_app", "theme_wallpaper",
            "applied_airplane_by_us", "applied_powersave_by_us",
        )
    }
}
