package com.lume.connect.shizuku

import android.content.ClipData
import android.os.Binder
import android.os.IBinder
import android.os.Parcel
import java.lang.reflect.InvocationHandler
import java.lang.reflect.Proxy

/**
 * The system clipboard (`IClipboard`, by reflection) as `com.android.shell`.
 *
 * Reading is safe only from uid 2000, the uid that owns that package: `getPrimaryClip` from
 * any other uid (root, under a Shizuku started with root) fails the clipboard's owner check,
 * and the system then CLEARS the clipboard ("Could not grant permission to primary clip.
 * Clearing clipboard." in logcat). Measured on the Tab S7 (Magisk, Shizuku as root, 21/12):
 * every clip that came from the computer, and every copy made on the tablet, was wiped this
 * way by our own listener. The daemon writes from uid 2000 only too (in its own process, or
 * through the helper); a root daemon without its helper leaves the writing to the app.
 */
internal class ShellClipboard(private val pkg: String = SHELL_PKG) {

    @Volatile
    private var proxy: Any? = null

    private fun service(): Any {
        proxy?.let { return it }
        val sm = Class.forName("android.os.ServiceManager")
        val binder = sm.getMethod("getService", String::class.java).invoke(null, "clipboard") as IBinder
        val stub = Class.forName("android.content.IClipboard\$Stub")
        return stub.getMethod("asInterface", IBinder::class.java).invoke(null, binder)!!.also { proxy = it }
    }

    /** Only from uid 2000 (see the class comment). */
    fun get(): ClipData? = call("getPrimaryClip", null) as? ClipData

    fun set(cd: ClipData) {
        call("setPrimaryClip", cd)
    }

    /** [onChange] runs on a binder thread at every change of the primary clip. */
    fun listen(onChange: () -> Unit) {
        val desc = "android.content.IOnPrimaryClipChangedListener"
        val binder = object : Binder() {
            override fun onTransact(code: Int, data: Parcel, reply: Parcel?, flags: Int): Boolean {
                if (code == FIRST_CALL_TRANSACTION) {
                    onChange()
                    return true
                }
                return super.onTransact(code, data, reply, flags)
            }
        }
        binder.attachInterface(null, desc)
        val listenerClass = Class.forName(desc)
        val listener = Proxy.newProxyInstance(
            listenerClass.classLoader,
            arrayOf(listenerClass),
            InvocationHandler { proxy, method, args ->
                when (method.name) {
                    "asBinder" -> binder
                    "dispatchPrimaryClipChanged" -> {
                        onChange()
                        null
                    }
                    "hashCode" -> System.identityHashCode(proxy)
                    "equals" -> proxy === args?.firstOrNull()
                    "toString" -> "lume-clip-listener"
                    else -> null
                }
            }
        )
        call("addPrimaryClipChangedListener", listener)
    }

    /** Fills the package, user 0 and default flags around [main], for every Android signature. */
    private fun call(name: String, main: Any?): Any? {
        val service = service()
        val methods = service.javaClass.methods
            .filter { it.name == name }
            .sortedByDescending { it.parameterCount }
        var lastError: Throwable? = null
        for (m in methods) {
            val ps = m.parameterTypes
            val args = arrayOfNulls<Any>(ps.size)
            var pkgDone = false
            var mainDone = false
            var ok = true
            for (i in ps.indices) {
                val p = ps[i]
                when {
                    p == String::class.java -> {
                        args[i] = if (pkgDone) null else pkg
                        pkgDone = true
                    }
                    p == Int::class.javaPrimitiveType -> args[i] = 0
                    p == Boolean::class.javaPrimitiveType -> args[i] = false
                    !mainDone && main != null && p.isInstance(main) -> {
                        args[i] = main
                        mainDone = true
                    }
                    else -> {
                        ok = false
                        break
                    }
                }
            }
            if (!ok || (main != null && !mainDone)) continue
            try {
                return m.invoke(service, *args)
            } catch (t: Throwable) {
                lastError = t
            }
        }
        throw lastError ?: NoSuchMethodException(name)
    }

    companion object {
        const val SHELL_PKG = "com.android.shell"
        const val SHELL_UID = 2000
        const val ROOT_UID = 0
    }
}

/** Who reads the clipboard for the daemon, by the uid it runs as. */
internal sealed class ClipReader {
    /** uid 2000: the service reads it itself. */
    object InProcess : ClipReader()

    /** root: a uid 2000 child ([ClipHelperMain]) started with [su], which reads it. */
    data class Helper(val su: String, val apk: String) : ClipReader() {
        /** The ways to start it, tried in order until one says `ready`. */
        val commands: List<List<String>>
            get() = asShell(su, "CLASSPATH='$apk' exec /system/bin/app_process /system/bin ${ClipHelperMain::class.java.name}")
    }

    /** Nobody may: clips from the device do not go out (the app still writes clips in). */
    data class None(val why: String) : ClipReader()

    companion object {
        private val SU = listOf(
            "/debug_ramdisk/su", "/sbin/su", "/system/xbin/su", "/system/bin/su",
            "/data/adb/ksu/bin/su", "/data/adb/ap/bin/su",
        )
        private val SAFE_URI = Regex("""^content://[A-Za-z0-9._~:/?#\[\]@!&()*+,;=%-]+$""")

        fun findSu(exists: (String) -> Boolean): String? = SU.firstOrNull(exists)

        /**
         * [inner] (a shell line) run as uid 2000 by [su]: Magisk, KernelSU and APatch take
         * `su 2000 -c <line>`; the su of AOSP userdebug builds takes `su 2000 sh -c <line>`.
         */
        fun asShell(su: String, inner: String): List<List<String>> = listOf(
            listOf(su, "${ShellClipboard.SHELL_UID}", "-c", inner),
            listOf(su, "${ShellClipboard.SHELL_UID}", "sh", "-c", inner),
        )

        /** A content URI that may go inside single quotes on a shell line as is. */
        fun safeContentUri(uri: String): Boolean = uri.length <= 2048 && SAFE_URI.matches(uri)

        /** The package from `/proc/self/cmdline` ("com.lume.connect:lumeshell"). */
        fun packageOf(cmdline: String): String? =
            cmdline.substringBefore('\u0000').substringBefore(':').trim().takeIf {
                it.isNotEmpty() && it.all { c -> c.isLetterOrDigit() || c == '.' || c == '_' }
            }

        /** The `base.apk` in `pm path` output. */
        fun apkOf(pmPath: String): String? =
            pmPath.lineSequence().map { it.trim().removePrefix("package:") }
                .firstOrNull { it.startsWith("/") && it.endsWith("/base.apk") && !it.contains('\'') }

        fun plan(uid: Int, su: String?, apk: String?): ClipReader = when {
            uid == ShellClipboard.SHELL_UID -> InProcess
            uid != ShellClipboard.ROOT_UID -> None("uid $uid may not read the clipboard")
            su == null -> None("root without su: no way to read as uid 2000")
            apk == null -> None("the app's apk was not found")
            else -> Helper(su, apk)
        }
    }
}
