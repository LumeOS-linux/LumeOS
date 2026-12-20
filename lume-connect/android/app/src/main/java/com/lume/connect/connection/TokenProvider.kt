package com.lume.connect.connection

import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.content.pm.PackageManager
import android.database.Cursor
import android.net.Uri
import android.os.Bundle
import android.util.Log

/**
 * Hands the paired token of the main app to a build signed with the same key (F25e).
 *
 * The test build `com.lume.connect.sidecar` has its own empty settings, so opened from its icon
 * it reached the desktop with no token ("authentication failed"). Passing the token as an
 * `am start` extra puts it on a command line. Instead, that build asks the main app here.
 *
 * Only `call("token")` answers; nothing is queryable. The provider is guarded by the signature
 * permission [PERMISSION] (so `adb shell content call` and foreign apps get nothing), and the
 * caller is checked again inside [call], because the platform does not enforce the provider
 * permission on `call()` by itself.
 */
class TokenProvider : ContentProvider() {
    override fun onCreate(): Boolean = true

    override fun call(method: String, arg: String?, extras: Bundle?): Bundle? {
        if (method != METHOD_TOKEN) return null
        val ctx = context ?: return null
        if (ctx.checkCallingPermission(PERMISSION) != PackageManager.PERMISSION_GRANTED) {
            throw SecurityException("token is only for apps signed like Lume Connect")
        }
        val token = LumeSettings(ctx).load().token
        return Bundle().apply { putString(KEY_TOKEN, token) }
    }

    override fun query(uri: Uri, p: Array<out String>?, s: String?, a: Array<out String>?, o: String?): Cursor? = null
    override fun getType(uri: Uri): String? = null
    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, s: String?, a: Array<out String>?): Int = 0
    override fun update(uri: Uri, v: ContentValues?, s: String?, a: Array<out String>?): Int = 0

    companion object {
        const val MAIN_PACKAGE = "com.lume.connect"
        const val PERMISSION = "com.lume.connect.permission.TOKEN"
        const val METHOD_TOKEN = "token"
        const val KEY_TOKEN = "token"
        private const val TAG = "LumeToken"

        /**
         * The main app's paired token, for a build that is not the main app; "" when this is the
         * main app, it is not installed, it is signed with another key, or it is not paired.
         */
        fun fromMainApp(context: Context): String {
            if (context.packageName == MAIN_PACKAGE) return ""
            return runCatching {
                context.contentResolver
                    .call(Uri.parse("content://$MAIN_PACKAGE.token"), METHOD_TOKEN, null, null)
                    ?.getString(KEY_TOKEN)
                    .orEmpty()
                    .trim()
            }.onFailure {
                Log.w(TAG, "no token from $MAIN_PACKAGE: ${it.javaClass.simpleName}")
            }.getOrDefault("")
        }
    }
}
