package com.lume.connect.sidecar

import com.lume.connect.pair.PairFormat
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.toByteString
import org.json.JSONObject
import java.io.Closeable
import java.io.IOException
import java.io.InputStream
import java.io.InterruptedIOException
import java.io.OutputStream
import java.net.InetAddress
import java.net.Socket
import java.net.SocketTimeoutException
import java.security.SecureRandom
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import javax.net.SocketFactory

/**
 * The way to the Sidecar from anywhere: both sides meet at the relay, which joins them and carries
 * what it cannot read. It has the pairing token, so here the token proves nothing: only the key made
 * over the cable does ([PairFormat.Use.SIDECAR]), and without one there is no such way.
 *
 * [ask] puts a request for the desktop on the Lume Connect bus; false when there is no bus.
 */
class SidecarRelay(
    private val url: String,
    private val token: String,
    private val deviceId: String,
    private val key: () -> ByteArray?,
    private val ask: (String) -> Boolean,
) {
    fun hasKey(): Boolean = key() != null

    /** Asks the desktop to come and waits for it there. Throws when it did not. */
    fun meet(): Way {
        val pair = key() ?: throw IOException(NO_KEY)
        val session = newSession()
        val way = Way(pair)
        try {
            way.join(url, JSONObject().put("type", "stream_join").put("token", token)
                .put("session", session).put("peer_key", door(pair, session)).put("v", 2).toString())
            if (!ask(request(pair, deviceId, session, System.currentTimeMillis()).toString())) {
                throw IOException("O Lume Connect está sem ligação com o computador")
            }
            way.awaitPeer()
        } catch (e: IOException) {
            way.close()
            throw e
        }
        return way
    }

    /** The joined connection, as streams. [pair]: what the handshake on it is made with. */
    class Way internal constructor(val pair: ByteArray) : Closeable {
        private val came = ArrayBlockingQueue<ByteString>(QUEUED)
        private val open = CountDownLatch(1)
        private val joined = CountDownLatch(1)

        @Volatile private var ws: WebSocket? = null
        @Volatile private var over: String? = null

        /** For a read; 0 waits for ever. */
        @Volatile var timeoutMs = 0

        internal fun join(url: String, hello: String) {
            ws = client.newWebSocket(Request.Builder().url(url).build(), object : WebSocketListener() {
                override fun onOpen(webSocket: WebSocket, response: Response) {
                    webSocket.send(hello)
                    open.countDown()
                }

                override fun onMessage(webSocket: WebSocket, text: String) {
                    if ("stream_ready" in text) joined.countDown()
                    else if ("\"error\"" in text) end("O computador não respondeu pela internet")
                }

                // Blocks while nobody reads: then the relay, and the desktop, are held back too.
                override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                    while (over == null && !came.offer(bytes, 200, TimeUnit.MILLISECONDS)) Unit
                }

                override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                    webSocket.close(1000, null)
                    end("A ligação pela internet foi encerrada")
                }

                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) =
                    end("Sem ligação pela internet: ${t.message ?: t.javaClass.simpleName}")
            })
            await(open, OPEN_MS)
        }

        internal fun awaitPeer() = await(joined, MEET_MS)

        private fun await(what: CountDownLatch, ms: Long) {
            val there = what.await(ms, TimeUnit.MILLISECONDS)
            over?.let { throw IOException(it) }
            if (!there) throw IOException("O computador não respondeu pela internet")
        }

        private fun end(why: String) {
            if (over == null) over = why
            open.countDown()
            joined.countDown()
        }

        val input: InputStream = object : InputStream() {
            private var now = ByteString.EMPTY
            private var at = 0

            override fun read(): Int {
                val one = ByteArray(1)
                return if (read(one, 0, 1) < 0) -1 else one[0].toInt() and 0xff
            }

            override fun read(b: ByteArray, off: Int, len: Int): Int {
                if (len == 0) return 0
                val from = System.nanoTime()
                while (at == now.size) {
                    now = try {
                        came.poll(100, TimeUnit.MILLISECONDS)
                    } catch (e: InterruptedException) {
                        throw InterruptedIOException().apply { initCause(e) }
                    } ?: if (over != null && came.isEmpty()) {
                        return -1
                    } else if (timeoutMs > 0 && System.nanoTime() - from > timeoutMs * 1_000_000L) {
                        throw SocketTimeoutException()
                    } else {
                        continue
                    }
                    at = 0
                }
                val n = minOf(len, now.size - at)
                now.copyInto(at, b, off, n)
                at += n
                return n
            }

            override fun available(): Int = now.size - at
        }

        val output: OutputStream = object : OutputStream() {
            override fun write(b: Int) = write(byteArrayOf(b.toByte()))

            override fun write(b: ByteArray, off: Int, len: Int) {
                if (len == 0) return
                over?.let { throw IOException(it) }
                if (ws?.send(b.toByteString(off, len)) != true) throw IOException("A ligação pela internet foi encerrada")
            }
        }

        override fun close() {
            end("closed")
            ws?.run { if (!close(1000, null)) cancel() }
        }
    }

    companion object {
        /** In the place of the address, for a session that came this way. */
        const val HOST = "relay"
        const val LABEL = "Internet"
        const val NO_KEY = "Para usar o Sidecar fora de casa, ligue este aparelho ao computador pelo cabo uma vez"

        /** The topic of [request] on the bus. */
        const val TOPIC = "sidecar_meet"

        /** The picture is asked for no larger than this, on its long edge. */
        const val LONG_EDGE = 1280
        const val FIRST_KBPS = 4_000

        private const val OPEN_MS = 8_000L

        /** The relay itself waits 15 s for the second one. */
        private const val MEET_MS = 12_000L

        /** Pieces of 16 KiB at most. */
        private const val QUEUED = 16
        private val random = SecureRandom()

        private val client by lazy {
            OkHttpClient.Builder()
                .connectTimeout(6, TimeUnit.SECONDS)
                .readTimeout(0, TimeUnit.MILLISECONDS)
                .pingInterval(15, TimeUnit.SECONDS)
                .socketFactory(AtOnce)
                .build()
        }

        /** Sockets that do not wait to fill a packet: a touch is a small one. */
        private object AtOnce : SocketFactory() {
            private fun made(s: Socket) = s.apply { tcpNoDelay = true }
            override fun createSocket() = made(Socket())
            override fun createSocket(host: String, port: Int) = made(Socket(host, port))
            override fun createSocket(host: String, port: Int, at: InetAddress, from: Int) = made(Socket(host, port, at, from))
            override fun createSocket(host: InetAddress, port: Int) = made(Socket(host, port))
            override fun createSocket(host: InetAddress, port: Int, at: InetAddress, from: Int) = made(Socket(host, port, at, from))
        }

        internal fun newSession(): String = SidecarAuth.hex(ByteArray(16).also(random::nextBytes))

        /** What `lumed` takes for this device's own word (`sidecar_meet.rs`). */
        internal fun request(pair: ByteArray, device: String, session: String, atMs: Long): JSONObject {
            val said = "LMSM1 meet $session $atMs $device".toByteArray(Charsets.UTF_8)
            return JSONObject().put("session", session).put("at_ms", atMs)
                .put("mac", SidecarAuth.hex(SidecarAuth.hmacSha256(pair, said)))
        }

        /** The key of the session, which the relay asks both sides for (`SidecarMeet::door`). */
        internal fun door(pair: ByteArray, session: String): String =
            SidecarAuth.hex(SidecarAuth.hmacSha256(pair, "LMSM1 door $session".toByteArray(Charsets.US_ASCII)))

        /** [width] x [height] brought down to [LONG_EDGE], in the steps the encoders take. */
        fun size(width: Int, height: Int): Pair<Int, Int> {
            val long = maxOf(width, height)
            if (long <= LONG_EDGE) return width to height
            fun down(v: Int) = ((v.toLong() * LONG_EDGE / long).toInt() + 8) and 15.inv()
            return down(width).coerceAtLeast(480) to down(height).coerceAtLeast(480)
        }
    }
}
