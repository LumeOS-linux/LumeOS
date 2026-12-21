package com.lume.connect.shizuku

import org.json.JSONObject
import java.nio.charset.StandardCharsets
import java.security.MessageDigest

/**
 * How much a clip may carry on the device side.
 *
 * Text crosses binder calls (`setClipboardText`, the oneway `onLocalTextClip`, the system
 * clipboard itself) as UTF-16: a oneway call has at most half of the process's 1 MB binder
 * buffer, so text stays well under it. Images never cross binder as bytes: they go by file
 * descriptor ([ILumeShellService.openContentUri]) or as a file behind a content URI.
 */
internal object ClipLimits {
    /** 100 000 UTF-16 chars: about 200 KB in a parcel. */
    const val MAX_TEXT_CHARS = 100_000
    const val MAX_IMAGE_BYTES = 10 * 1024 * 1024
    /** Base64 of [MAX_IMAGE_BYTES], with room for padding and line breaks. */
    const val MAX_IMAGE_B64 = (MAX_IMAGE_BYTES + 2) / 3 * 4 + 1024

    /** The label of every clip this app puts on the clipboard: never sent back. */
    const val APP_LABEL = "lume-connect"

    fun shaHex(bytes: ByteArray): String {
        val digest = MessageDigest.getInstance("SHA-256").digest(bytes)
        val sb = StringBuilder(32)
        for (i in 0 until 16) sb.append(String.format("%02x", digest[i]))
        return sb.toString()
    }

    fun shaHex(text: String): String = shaHex(text.toByteArray(StandardCharsets.UTF_8))

    /** All of [input], or `null` when it holds more than [max] bytes. */
    fun readCapped(input: java.io.InputStream, max: Int): ByteArray? {
        val out = java.io.ByteArrayOutputStream()
        val buf = ByteArray(65_536)
        while (true) {
            val n = input.read(buf)
            if (n < 0) break
            out.write(buf, 0, n)
            if (out.size() > max) return null
        }
        return out.toByteArray()
    }
}

/**
 * What a change of the device clipboard becomes, as [ClipHelperMain.describe] puts it: text,
 * an image, or nothing (ours, a repeat, too big, empty). Not thread-safe: one reader thread.
 */
internal class ClipFilter(private val repeatMs: Long = 3_000) {
    sealed class Out {
        data class Text(val text: String, val hash: String, val secret: Boolean) : Out()
        data class Image(val uri: String, val mime: String) : Out()
        data class Skip(val why: String) : Out()
    }

    /** The text last sent or put on the clipboard by us: a change to it is no news. */
    @Volatile
    var lastTextHash = ""
    private var lastImage: String? = null
    private var lastImageAt = 0L

    fun decide(msg: JSONObject, nowMs: Long): Out {
        if (msg.optString("t") != "clip") return Out.Skip("not a clip")
        if (msg.optString("label") == ClipLimits.APP_LABEL) return Out.Skip("ours")
        val uri = msg.optString("uri", "")
        val mime = msg.optString("mime", "")
        if (uri.isNotEmpty() && mime.startsWith("image/")) {
            // Android often tells one change twice, a few ms apart.
            val key = "$uri|$mime"
            if (key == lastImage && nowMs - lastImageAt < repeatMs) return Out.Skip("repeat")
            lastImage = key
            lastImageAt = nowMs
            return Out.Image(uri, mime)
        }
        if (!msg.has("text")) return Out.Skip("no text")
        val text = msg.optString("text", "")
        if (text.isEmpty()) return Out.Skip("empty")
        if (text.length > ClipLimits.MAX_TEXT_CHARS) return Out.Skip("too big")
        val hash = ClipLimits.shaHex(text)
        if (hash == lastTextHash) return Out.Skip("repeat")
        lastTextHash = hash
        return Out.Text(text, hash, msg.optBoolean("secret"))
    }
}

/** A clip from the computer, checked before anything is decoded or written. */
internal sealed class RemoteClip {
    data class Text(val text: String, val secret: Boolean) : RemoteClip()
    data class Image(val mime: String, val b64: String) : RemoteClip()

    companion object {
        private val IMAGE_MIMES = setOf("image/png", "image/jpeg", "image/webp", "image/gif")

        /** `null`: nothing to apply (empty, too big, unknown kind or type). */
        fun parse(m: JSONObject): RemoteClip? = when (m.optString("kind", "text")) {
            "text" -> m.optString("text", "").takeIf { it.isNotEmpty() && it.length <= ClipLimits.MAX_TEXT_CHARS }
                ?.let { Text(it, m.optBoolean("secret", false)) }
            "image" -> {
                val b64 = m.optString("data_b64", "")
                val mime = m.optString("mime", "image/png")
                if (b64.isEmpty() || b64.length > ClipLimits.MAX_IMAGE_B64 || mime !in IMAGE_MIMES) null
                else Image(mime, b64)
            }
            else -> null
        }

        /** Decoded bytes within [ClipLimits.MAX_IMAGE_BYTES], or `null`. */
        fun decoded(bytes: ByteArray?): ByteArray? =
            bytes?.takeIf { it.isNotEmpty() && it.size <= ClipLimits.MAX_IMAGE_BYTES }

        /**
         * Text through Shizuku first (its monitor knows the clip is ours); without it the app
         * writes it itself. True when one of them put it on the clipboard.
         */
        inline fun deliverText(viaShizuku: () -> Boolean, own: () -> Boolean): Boolean =
            viaShizuku() || own()
    }
}
