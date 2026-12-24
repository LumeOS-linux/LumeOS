package com.lume.connect.exec

import com.lume.connect.pair.P256
import com.lume.connect.pair.PairFormat
import kotlinx.coroutines.CancellationException
import org.json.JSONObject
import java.security.SecureRandom
import java.util.Base64

/**
 * What the computer asks sealed with the pair's key (`LMEX1`, `sealed.rs` in `lume-desktop`).
 *
 * One handshake for each: `open`, `ready`, then `request` and `response`, all on the `bus` topic
 * [TOPIC]. What does not prove itself gets no answer and changes nothing. A request runs once: it
 * takes its opening away before it does. Nothing is kept beyond the memory of this process.
 */
class SealedRequests internal constructor(
    /** This device's id. */
    private val me: () -> String,
    /** [PairFormat.Use.EXEC] of the key now; null without one. */
    private val key: () -> ByteArray?,
    /** Milliseconds that go on while the device sleeps. */
    private val clock: () -> Long,
    /** To a computer, whatever way is up. */
    private val send: (to: String, payload: JSONObject) -> Unit,
    private val run: suspend (JSONObject) -> JSONObject,
) {
    private class Opening(
        val way: String,
        val exec: ByteArray,
        val until: Long,
        val request: PairFormat.SealBox,
        val response: PairFormat.SealBox,
    )

    /** One way in: the relay, or straight from the computer. */
    private class Way {
        /** Openings in a row that nothing true came for. */
        var wasted = 0
        var pauses = 0
        var shutUntil = Long.MIN_VALUE
    }

    private val open = HashMap<String, Opening>()
    private val ways = HashMap<String, Way>()

    /** The last ids that proved the key, oldest first. */
    private val seen = LinkedHashSet<String>()

    /** [payload], of [TOPIC], came from the computer [from] by [way]. */
    suspend fun hear(from: String, way: String, payload: JSONObject) {
        val id = payload.optString("id")
        when (payload.optString("k")) {
            "open" -> ready(from, way, id, payload)?.let { send(from, it) }
            "request" -> {
                val (asked, box) = take(id, payload) ?: return
                val said = try {
                    run(asked)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    JSONObject().put("ok", false).put("error", e.javaClass.simpleName)
                }
                val sealed = box.seal(said.toString().toByteArray(Charsets.UTF_8))
                send(from, message("response", id).put("box", Base64.getEncoder().encodeToString(sealed)))
            }
        }
    }

    @Synchronized
    private fun ready(from: String, way: String, id: String, m: JSONObject): JSONObject? {
        expire()
        val now = clock()
        val w = ways.getOrPut(way, ::Way)
        // Before any sum: whoever recorded openings can only make this side say nothing.
        if (now < w.shutUntil || id in seen || open.values.count { it.way == way } >= PENDING) return null
        val exec = key() ?: return null
        val raw = unhex(id, PairFormat.ID_LEN) ?: return null
        val pc = PairFormat.Shown(
            unhex(m.optString("point"), P256.POINT_LEN) ?: return null,
            unhex(m.optString("nonce"), 32) ?: return null,
        )
        val shake = PairFormat.Handshake(exec, PairFormat.Ends(from, me()), raw, pc)
        if (!shake.verifyOpenProof(unhex(m.optString("proof"), 32) ?: return null)) return null
        seen += id
        if (seen.size > SEEN) seen.remove(seen.first())
        val mine = P256.ephemeral()
        val shown = PairFormat.Shown(mine.public, ByteArray(32).also(SecureRandom()::nextBytes))
        val (request, response) = shake.boxes(shown, mine.agree(pc.point) ?: return null)
        open[id] = Opening(way, exec, clock() + LASTS, request, response)
        return message("ready", id).put("nonce", hex(shown.nonce)).put("point", hex(shown.point))
            .put("proof", hex(shake.readyProof(shown)))
    }

    /** What the request asks, and the box for its answer; the opening is gone with it. */
    @Synchronized
    private fun take(id: String, m: JSONObject): Pair<JSONObject, PairFormat.SealBox>? {
        expire()
        val o = open[id] ?: return null
        val box = m.optString("box")
        if (box.length > MAX_BOX / 3 * 4) return null
        val asked = runCatching {
            JSONObject(String(o.request.open(Base64.getDecoder().decode(box))!!, Charsets.UTF_8))
        }.getOrNull() ?: return null
        // The key went, or another came, since it was opened.
        if (key()?.contentEquals(o.exec) != true) return null
        open.remove(id)
        ways[o.way]?.run {
            wasted = 0
            pauses = 0
        }
        return asked to o.response
    }

    private fun expire() {
        val now = clock()
        val late = open.values.filter { now >= it.until }.sortedBy { it.until }
        if (late.isEmpty()) return
        open.values.removeAll(late.toSet())
        for (o in late) {
            val w = ways.getOrPut(o.way, ::Way)
            if (++w.wasted < PENDING) continue
            w.wasted = 0
            // From when it was, not from when it was seen: tomorrow's first is not to wait.
            w.shutUntil = o.until + PAUSES[minOf(w.pauses++, PAUSES.size - 1)]
        }
    }

    companion object {
        const val TOPIC = "exec_seal"

        /** Of a command, and of what it says. */
        const val MAX_TEXT = 256 * 1024

        /** Of a sealed message: the text above with every byte of it escaped, and room to spare. */
        private const val MAX_BOX = 6 * MAX_TEXT + 16 * 1024

        /** For the request to come, after `ready`. */
        internal const val LASTS = 5_000L

        /** At once, by each way; and as many wasted in a row shut it. */
        internal const val PENDING = 8
        internal const val SEEN = 256
        internal val PAUSES = longArrayOf(5_000, 10_000, 20_000, 40_000, 60_000)

        private fun message(k: String, id: String) = JSONObject().put("k", k).put("id", id)

        private fun hex(b: ByteArray) = b.joinToString("") { "%02x".format(it) }

        private fun unhex(s: String, len: Int): ByteArray? {
            // Lower case only: the id is also the name it goes by.
            if (s.length != len * 2 || s.any { it !in '0'..'9' && it !in 'a'..'f' }) return null
            return ByteArray(len) { s.substring(it * 2, it * 2 + 2).toInt(16).toByte() }
        }
    }
}
