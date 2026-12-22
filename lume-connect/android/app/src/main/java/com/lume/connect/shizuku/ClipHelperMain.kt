package com.lume.connect.shizuku

import android.content.ClipData
import android.content.ClipDescription
import android.net.Uri
import android.os.PersistableBundle
import org.json.JSONObject
import java.io.BufferedReader
import java.io.InputStreamReader
import java.io.PrintStream
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import kotlin.system.exitProcess

/**
 * The clipboard reader at uid 2000, as its own process:
 * `CLASSPATH=<base.apk> app_process /system/bin com.lume.connect.shizuku.ClipHelperMain`.
 *
 * [LumeShellService] starts it through `su 2000` when Shizuku runs it as root (a rooted
 * device): root may not read the clipboard as `com.android.shell` (see [ShellClipboard]).
 * It also runs as is from `adb shell`, which is uid 2000.
 *
 * JSON lines. Out: `{"t":"ready"}` once it listens; one `{"t":"clip", "label", "text"? |
 * "uri"+"mime", "secret"}` per change of the primary clip (a secret one has only its label; text over
 * [ClipLimits.MAX_TEXT_CHARS] is left out); `{"t":"set_ok"|"set_err", "id"}` for each `set`.
 * In: `{"t":"set", "id", "label", "secret", "text" | "uri"+"mime"}`; `{"t":"get"}`
 * (answered with the clip now, or `{"t":"empty"}`). It ends when its input closes.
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
            cb.listen {
                // A change after the input closed is no one's: the reader is shutting down.
                runCatching { reader.execute { runCatching { cb.get() }.getOrNull()?.let(::describe)?.let(emit) } }
            }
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
                "set" -> {
                    val id = msg.optLong("id", 0)
                    val done = runCatching { cb.set(clipOf(msg) ?: error("nothing to set")) }
                    emit(
                        if (done.isSuccess) JSONObject().put("t", "set_ok").put("id", id)
                        else JSONObject().put("t", "set_err").put("id", id).put("why", done.exceptionOrNull().toString())
                    )
                }
                // The clip now (a check from adb shell): `clip`, or `empty`.
                "get" -> reader.execute {
                    val o = runCatching { cb.get() }.getOrNull()?.let(::describe)
                    emit(o ?: JSONObject().put("t", "empty"))
                }
            }
        }
        // What was asked before the input closed is answered first.
        reader.shutdown()
        reader.awaitTermination(3, TimeUnit.SECONDS)
        exitProcess(0)
    }

    /** What goes out for [cd]: its label, and its text or its first image. */
    internal fun describe(cd: ClipData): JSONObject? {
        if (cd.itemCount == 0) return null
        val d = cd.description
        val item = cd.getItemAt(0)
        val image = d?.let { (0 until it.mimeTypeCount).map(it::getMimeType).firstOrNull { m -> m?.startsWith("image/") == true } }
        return describeParts(
            label = d?.label?.toString() ?: "",
            text = item.text?.toString(),
            uri = item.uri?.toString(),
            imageMime = image,
            secret = d?.extras?.getBoolean(IS_SENSITIVE) == true,
        )
    }

    /** [describe] without Android types. `null`: nothing to send (empty or too big). */
    internal fun describeParts(label: String, text: String?, uri: String?, imageMime: String?, secret: Boolean): JSONObject? {
        val o = JSONObject().put("t", "clip").put("label", label).put("secret", secret)
        return when {
            // Nothing of it leaves this process: that it was copied is all the app needs.
            secret -> if (uri != null && imageMime != null || !text.isNullOrEmpty()) o else null
            uri != null && imageMime != null -> o.put("uri", uri).put("mime", imageMime)
            text != null && text.length > ClipLimits.MAX_TEXT_CHARS -> {
                System.err.println("clip helper: a clip of ${text.length} chars left out")
                null
            }
            text != null && text.isNotEmpty() -> o.put("text", text)
            else -> null
        }
    }

    /** The clip a `set` asks for: text, or an image by its content URI. */
    private fun clipOf(msg: JSONObject): ClipData? {
        val label = msg.optString("label", ClipLimits.APP_LABEL)
        val uri = msg.optString("uri", "")
        val mime = msg.optString("mime", "")
        if (uri.startsWith("content://") && mime.startsWith("image/")) {
            return ClipData(ClipDescription(label, arrayOf(mime)), ClipData.Item(Uri.parse(uri)))
        }
        if (!msg.has("text")) return null
        return textClip(label, msg.optString("text"), msg.optBoolean("secret"))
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
