package com.lume.connect.shizuku

import android.content.ClipData
import android.os.PersistableBundle
import org.json.JSONObject
import java.io.BufferedReader
import java.io.InputStreamReader
import java.io.PrintStream
import java.util.concurrent.Executors
import kotlin.system.exitProcess

/**
 * The clipboard reader at uid 2000, as its own process:
 * `CLASSPATH=<base.apk> app_process /system/bin com.lume.connect.shizuku.ClipHelperMain`.
 *
 * [LumeShellService] starts it through `su 2000` when Shizuku runs it as root (a rooted
 * device): root may not read the clipboard as `com.android.shell` (see [ShellClipboard]).
 * It also runs as is from `adb shell`, which is uid 2000.
 *
 * JSON lines. Out: `{"t":"ready"}`, then one `{"t":"clip", "label", "text"?, "uri"?, "mime"?,
 * "secret"}` per change of the primary clip. In: `{"t":"set", "text", "secret", "label"}`, and
 * `{"t":"get"}` (answered with the clip now, or `{"t":"empty"}`).
 * It ends when its input closes (the parent went away).
 */
object ClipHelperMain {
    @JvmStatic
    fun main(args: Array<String>) {
        val out = PrintStream(System.out, true, "UTF-8")
        val emit = { o: JSONObject -> synchronized(out) { out.println(o.toString()) } }
        val cb = ShellClipboard()
        // One change at a time, in order, off the binder thread.
        val reader = Executors.newSingleThreadExecutor()
        try {
            cb.listen { reader.execute { runCatching { cb.get() }.getOrNull()?.let { describe(it)?.let(emit) } } }
        } catch (t: Throwable) {
            System.err.println("clip helper: cannot listen: $t")
            exitProcess(2)
        }
        emit(JSONObject().put("t", "ready"))
        val input = BufferedReader(InputStreamReader(System.`in`, Charsets.UTF_8))
        while (true) {
            val line = input.readLine() ?: break
            val msg = runCatching { JSONObject(line) }.getOrNull() ?: continue
            when (msg.optString("t")) {
                "set" -> runCatching { cb.set(textClip(msg.optString("label"), msg.optString("text"), msg.optBoolean("secret"))) }
                    .onFailure { System.err.println("clip helper: set failed: $it") }
                // The clip now (a check from adb shell): `clip`, or `empty`.
                "get" -> reader.execute {
                    val o = runCatching { cb.get() }.getOrNull()?.let(::describe)
                    emit(o ?: JSONObject().put("t", "empty"))
                }
            }
        }
        // What was asked before the input closed is answered first.
        reader.shutdown()
        reader.awaitTermination(3, java.util.concurrent.TimeUnit.SECONDS)
        exitProcess(0)
    }

    /** What goes out for [cd]: its label, and its text or its first image. */
    internal fun describe(cd: ClipData): JSONObject? {
        if (cd.itemCount == 0) return null
        val d = cd.description
        val item = cd.getItemAt(0)
        val o = JSONObject().put("t", "clip").put("label", d?.label?.toString() ?: "")
            .put("secret", d?.extras?.getBoolean(IS_SENSITIVE) == true)
        val image = d?.let { (0 until it.mimeTypeCount).map(it::getMimeType).firstOrNull { m -> m?.startsWith("image/") == true } }
        when {
            item.uri != null && image != null -> o.put("uri", item.uri.toString()).put("mime", image)
            item.text != null -> o.put("text", item.text.toString())
            else -> return null
        }
        return o
    }

    internal fun textClip(label: String, text: String, secret: Boolean): ClipData {
        val cd = ClipData.newPlainText(label, text)
        if (secret) {
            cd.description.extras = PersistableBundle().apply { putBoolean(IS_SENSITIVE, true) }
        }
        return cd
    }

    internal const val IS_SENSITIVE = "android.content.extra.IS_SENSITIVE"
}
