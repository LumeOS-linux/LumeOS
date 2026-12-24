package com.lume.connect.pair

import android.app.KeyguardManager
import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.database.Cursor
import android.net.Uri
import android.os.Binder
import android.os.Build
import android.os.Bundle
import android.os.Process
import android.os.SystemClock
import android.util.Log
import com.lume.connect.BuildConfig
import com.lume.connect.connection.LumeSettings

/**
 * Where the computer on the cable agrees on the pair's key ([PairExchange]):
 * `adb shell content call --uri content://<app>.pair --method <what> --extra <name>:s:<hex>`.
 *
 * For the shell only, and with USB plugged into a computer. It is no port: any app reaches one.
 */
class PairProvider : ContentProvider() {
    override fun onCreate() = true

    override fun call(method: String, arg: String?, extras: Bundle?): Bundle {
        val who = Binder.getCallingUid()
        if (who != Process.SHELL_UID && who != 0) throw SecurityException("for the cable only")
        val c = context!!.applicationContext ?: context!!
        val token = Binder.clearCallingIdentity()
        try {
            val said = if (!onCable(c)) mapOf("r" to "no_cable") else answer(of(c), LumeSettings(c).load().deviceId, method, extras)
            // What was asked and the refusal: neither says anything of the key.
            if (said["r"] != "ok") Log.w(TAG, "$method: ${said["r"]}")
            return Bundle().apply { said.forEach { (k, v) -> putString(k, v) } }
        } finally {
            Binder.restoreCallingIdentity(token)
        }
    }

    private fun answer(x: PairExchange, device: String, method: String, extras: Bundle?): Map<String, String> {
        fun bytes(name: String) = PairExchange.unhex(extras?.getString(name)) ?: ByteArray(0)
        val pc = String(bytes("pc"), Charsets.UTF_8)
        return when (method) {
            "state" -> x.state(device)
            "begin" -> x.begin(pc, device, bytes("commitment"))
            "reveal" -> x.reveal(bytes("point"), bytes("nonce"))
            "poll" -> x.poll()
            "cancel" -> x.cancel()
            "different" -> x.different()
            "challenge" -> x.challenge()
            "prove" -> x.prove(pc, device, bytes("challenge"), bytes("proof"))
            else -> mapOf("r" to "unknown")
        }
    }

    /** What the system says of the plug, and only it can say. */
    private fun onCable(c: Context): Boolean {
        // An emulator has none: a debug build takes its adb for one.
        if (BuildConfig.DEBUG && Build.HARDWARE in listOf("ranchu", "goldfish")) return true
        val usb = c.registerReceiver(null, IntentFilter("android.hardware.usb.action.USB_STATE"))
        return usb?.getBooleanExtra("connected", false) == true
    }

    override fun query(u: Uri, p: Array<String>?, s: String?, a: Array<String>?, o: String?): Cursor? = null
    override fun getType(uri: Uri): String? = null
    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, s: String?, a: Array<String>?) = 0
    override fun update(uri: Uri, v: ContentValues?, s: String?, a: Array<String>?) = 0

    companion object {
        private const val TAG = "LumePair"
        private var one: PairExchange? = null

        @Synchronized
        fun of(context: Context): PairExchange = one ?: run {
            val c = context.applicationContext ?: context
            val guard = c.getSystemService(KeyguardManager::class.java)
            PairExchange(PairRecord.of(c), SystemClock::elapsedRealtime, { !guard.isKeyguardLocked }, { Log.e(TAG, it) }).also { one = it }
        }
    }
}
