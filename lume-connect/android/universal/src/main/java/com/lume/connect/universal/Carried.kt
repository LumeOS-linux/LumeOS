package com.lume.connect.universal

import android.content.ContentValues
import android.content.Context
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.provider.MediaStore
import android.util.Log
import android.widget.Toast
import org.json.JSONObject
import java.io.File
import java.io.OutputStream
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

internal const val TAG = "LumeUniversal"
/** How long a drop waits for the copies (the bridge closes once they are complete). */
internal const val FETCH_WAIT_S = 600L

/** One file of a carried drag, as lume-universal describes it (never its desktop path). */
internal data class CarriedFile(val index: Int, val name: String, val size: Long, val mime: String)

/**
 * The files of one drag: where to fetch them (the `adb reverse` port, the token) and
 * their copies in the cache, fetched as soon as the list arrives. Its drop URIs name it
 * by [id], a random id of this process: the token never leaves it.
 */
internal class Carried(
    val id: String,
    private val token: String,
    val port: Int,
    val files: List<CarriedFile>,
    private val dir: File,
) {
    private val done = files.associate { it.index to CountDownLatch(1) }
    private val ok = ConcurrentHashMap<Int, Boolean>()
    /** Released: nothing more is fetched or served, the copies are gone. */
    @Volatile private var released = false
    /** The connection of the file being fetched (closed by [release]). */
    @Volatile private var fetching: Socket? = null

    /** A fixed name: the name from the computer is only shown (provider, MediaStore). */
    fun cached(index: Int): File = File(dir, "$index.bin")

    /** The complete copy of `index`, or null while it is still coming (or failed). */
    fun complete(index: Int): File? = cached(index).takeIf { ok[index] == true && !released }

    /** Waits for the copy; null if it failed or took longer than [timeoutS]. */
    fun await(index: Int, timeoutS: Long): File? {
        done[index]?.await(timeoutS, TimeUnit.SECONDS)
        return complete(index)
    }

    /** Waits for every copy (or its failure); false if [timeoutS] ran out first. */
    fun awaitAll(timeoutS: Long): Boolean {
        val end = System.nanoTime() + TimeUnit.SECONDS.toNanos(timeoutS)
        return done.values.all { it.await(maxOf(0, end - System.nanoTime()), TimeUnit.NANOSECONDS) }
    }

    /** A connection that receives the bytes of `index` from the computer. */
    private fun open(index: Int): Socket {
        val s = Socket()
        try {
            s.connect(InetSocketAddress(InetAddress.getLoopbackAddress(), port), CONNECT_TIMEOUT_MS)
            s.soTimeout = READ_TIMEOUT_MS
            s.getOutputStream().write(
                (JSONObject().put("t", "get").put("token", token).put("index", index).toString() + "\n")
                    .toByteArray()
            )
            return s
        } catch (e: Exception) {
            runCatching { s.close() }
            throw e
        }
    }

    /** Copies every file to the cache, one after the other, off the main thread. */
    fun prefetch() {
        Thread({
            for (f in files) {
                val out = cached(f.index)
                val good = !released && runCatching {
                    out.parentFile?.mkdirs()
                    var n = 0L
                    open(f.index).use { s ->
                        fetching = s
                        if (released) error("released")
                        s.getInputStream().use { input ->
                            out.outputStream().use { o -> n = input.copyTo(o, 64 * 1024) }
                        }
                    }
                    n == f.size
                }.getOrElse { if (!released) Log.w(TAG, "fetch ${f.index} failed", it); false }
                fetching = null
                // No half copy stays behind.
                if (!good) out.delete()
                ok[f.index] = good
                if (!released) Log.i(TAG, "copy ${f.index} of drag $id ${if (good) "done" else "failed"}")
                done[f.index]?.countDown()
            }
            // A release that raced the last write.
            if (released) dir.deleteRecursively()
        }, "lume-universal-fetch").start()
    }

    /**
     * The drag is over here: the fetch stops, the provider no longer knows it, the copies
     * go. Delivered, cancelled, saved or expired: every drag ends with this.
     */
    fun release() {
        if (released) return
        released = true
        all.remove(id)
        runCatching { fetching?.close() }
        done.values.forEach { it.countDown() }
        dir.deleteRecursively()
        Log.i(TAG, "drag $id released")
    }

    /** [release] in [ms] (a dropped drag's copies, for the app that took them). */
    fun releaseAfter(ms: Long) {
        releaser.postDelayed({ release() }, ms)
    }

    companion object {
        /** Drags of this process by id (the provider looks them up). */
        val all = ConcurrentHashMap<String, Carried>()
        private val random = java.security.SecureRandom()
        private val releaser = Handler(Looper.getMainLooper())
        private const val CONNECT_TIMEOUT_MS = 5_000
        /** No byte for this long: the fetch fails (the computer stops a stalled reader too). */
        private const val READ_TIMEOUT_MS = 30_000

        fun create(context: Context, token: String, port: Int, files: List<CarriedFile>): Carried {
            val root = File(context.cacheDir, "universal")
            // Older drags' copies go; their tokens are gone with the process anyway.
            root.listFiles()?.filter { it.name !in all.keys }?.forEach { it.deleteRecursively() }
            val id = ByteArray(16).also { random.nextBytes(it) }.joinToString("") { "%02x".format(it) }
            val c = Carried(id, token, port, files, File(root, id))
            all[id] = c
            return c
        }

        fun parseFiles(json: JSONObject): List<CarriedFile> {
            val arr = json.getJSONArray("files")
            return (0 until arr.length()).map { i ->
                val o = arr.getJSONObject(i)
                CarriedFile(i, o.getString("name"), o.getLong("size"), o.optString("mime", "application/octet-stream"))
            }
        }
    }
}

/** Saves the files in Downloads (MediaStore: no permission needed) and says so. */
internal fun saveToDownloads(context: Context, carried: Carried, done: (List<String>) -> Unit) {
    val app = context.applicationContext
    Thread({
        val names = mutableListOf<String>()
        for (f in carried.files) {
            var uri: Uri? = null
            runCatching {
                val values = ContentValues().apply {
                    put(MediaStore.Downloads.DISPLAY_NAME, f.name)
                    put(MediaStore.Downloads.MIME_TYPE, f.mime)
                    put(MediaStore.Downloads.IS_PENDING, 1)
                }
                val dest: Uri = app.contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
                    ?: error("insert refused")
                uri = dest
                app.contentResolver.openOutputStream(dest)!!.use { out: OutputStream ->
                    val file = carried.await(f.index, FETCH_WAIT_S) ?: error("copy of ${f.index} not there")
                    file.inputStream().use { it.copyTo(out, 64 * 1024) }
                }
                values.clear()
                values.put(MediaStore.Downloads.IS_PENDING, 0)
                app.contentResolver.update(dest, values, null, null)
                // MediaStore may have renamed it ("a (1).pdf").
                app.contentResolver.query(dest, arrayOf(MediaStore.Downloads.DISPLAY_NAME), null, null, null)
                    ?.use { c -> if (c.moveToFirst()) names += c.getString(0) else names += f.name }
                    ?: names.add(f.name)
            }.onFailure {
                Log.w(TAG, "save ${f.name} failed", it)
                // No empty pending entry left in Downloads.
                uri?.let { u -> runCatching { app.contentResolver.delete(u, null, null) } }
            }
        }
        val text = when {
            names.isEmpty() -> app.getString(R.string.universal_save_failed)
            names.size == 1 -> app.getString(R.string.universal_saved_one, names[0])
            else -> app.resources.getQuantityString(R.plurals.universal_saved_many, names.size, names.size)
        }
        Handler(Looper.getMainLooper()).post { Toast.makeText(app, text, Toast.LENGTH_LONG).show() }
        done(names)
    }, "lume-universal-save").start()
}
