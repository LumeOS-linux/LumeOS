package com.lume.connect.pair

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import java.security.SecureRandom

/**
 * Agreeing on the pair's key over the cable, this side (`LMKP1`, `pairing.rs` in `lume-desktop`).
 *
 * The computer asks everything, through [PairProvider]; here it is only answered, and the person
 * answers on the screen ([PairActivity]). Nothing is kept before both screens said yes and the
 * computer proved that it has the key. Public values only come and go: whoever reads them all
 * still has no key.
 */
class PairExchange internal constructor(
    private val record: PairRecord,
    /** Milliseconds that go on while the device sleeps. */
    private val clock: () -> Long,
    /** The person can see the screen and touch it. */
    private val unlocked: () -> Boolean,
    private val tell: (String) -> Unit = {},
) {
    enum class Phase {
        NOTHING,

        /** The computer committed itself; its values are still to come. */
        BEGUN,

        /** The code is on the screen. */
        COMPARE,

        /** The person said here that the codes are the same. */
        CONFIRMED,
        KEPT, CANCELLED, EXPIRED, DIFFERENT, FAILED;

        val running get() = this == BEGUN || this == COMPARE || this == CONFIRMED
    }

    /** What the screen shows. [foreign]: a computer came for a key, and this device has one already. */
    data class View(val phase: Phase = Phase.NOTHING, val code: String = "", val foreign: Boolean = false)

    private class Run(val pc: String, val device: String, val commitment: ByteArray, val until: Long) {
        val mine = P256.ephemeral()
        val nonce = random()
        val ends = PairFormat.Ends(pc, device)
        var agreed: PairFormat.Agreed? = null
    }

    private var run: Run? = null
    private var phase = Phase.NOTHING
    private var foreign = false
    private var challenge: Pair<ByteArray, Long>? = null
    private var replaceUntil = 0L
    private var waitUntil = 0L
    private var failures = 0
    private val shown = MutableStateFlow(View())

    val view: StateFlow<View> = shown.asStateFlow()

    /** While it is being agreed no command comes in the open, whatever the device was. */
    @Synchronized
    fun running(): Boolean {
        expire()
        return phase.running
    }

    // What the computer asks. Every answer has "r": "ok", or why not.

    @Synchronized
    internal fun state(device: String): Map<String, String> {
        expire()
        return mapOf(
            "r" to "ok", "v" to "1", "id" to hex(device.toByteArray(Charsets.UTF_8)),
            "standing" to record.standing().name.lowercase(), "phase" to phase.name.lowercase(),
            "replace" to (clock() < replaceUntil).toString()
        )
    }

    @Synchronized
    internal fun begin(pc: String, device: String, commitment: ByteArray): Map<String, String> {
        expire()
        val now = clock()
        return when {
            phase.running -> no("busy")
            pc.isEmpty() || commitment.size != 32 -> no("bad")
            record.standing() == Standing.KEYED && now >= replaceUntil -> {
                foreign = true
                show()
                no("already_has_key")
            }
            now < waitUntil -> no("wait") + ("seconds" to ((waitUntil - now + 999) / 1000).toString())
            !unlocked() -> no("locked")
            else -> {
                val r = Run(pc, device, commitment, now + LASTS)
                run = r
                replaceUntil = 0
                foreign = false
                challenge = null
                go(Phase.BEGUN)
                mapOf("r" to "ok", "point" to hex(r.mine.public), "nonce" to hex(r.nonce))
            }
        }
    }

    @Synchronized
    internal fun reveal(point: ByteArray, nonce: ByteArray): Map<String, String> {
        expire()
        val r = run
        if (phase != Phase.BEGUN || r == null) return no("none")
        r.agreed = runCatching {
            val shared = r.mine.agree(point) ?: return@runCatching null
            PairFormat.agreed(r.ends, r.commitment, PairFormat.Shown(r.mine.public, r.nonce), PairFormat.Shown(point, nonce), shared)
        }.getOrNull()
        if (r.agreed == null) {
            end(Phase.FAILED)
            return no("bad")
        }
        go(Phase.COMPARE)
        return OK
    }

    @Synchronized
    internal fun poll(): Map<String, String> {
        expire()
        return OK + mapOf("phase" to phase.name.lowercase(), "seconds" to left().toString())
    }

    /** The person gave up, on either screen. */
    @Synchronized
    fun cancel(): Map<String, String> {
        expire()
        if (!phase.running) return no("none")
        end(Phase.CANCELLED)
        return OK
    }

    /** The codes are not the same, said on either screen: somebody may be in the middle. */
    @Synchronized
    fun different(): Map<String, String> {
        expire()
        if (phase != Phase.COMPARE && phase != Phase.CONFIRMED) return no("none")
        record.close()
        end(Phase.DIFFERENT)
        return OK
    }

    /** For the computer to prove the key: the one just agreed, or the one kept before. */
    @Synchronized
    internal fun challenge(): Map<String, String> {
        expire()
        if (phase != Phase.CONFIRMED && record.standing() != Standing.KEYED) {
            // Without one for sure the computer forgets its own.
            return no(if (record.unread()) "not_now" else "no_key")
        }
        val c = random()
        challenge = c to clock() + CHALLENGE_LASTS
        return OK + ("challenge" to hex(c))
    }

    /** The computer's [proof]: right, the key agreed is kept, and this side proves it back. */
    @Synchronized
    internal fun prove(pc: String, device: String, theirs: ByteArray, proof: ByteArray): Map<String, String> {
        expire()
        // One proof for one challenge, right or wrong.
        val (mine, until) = challenge ?: return no("none")
        challenge = null
        if (clock() >= until) return no("none")
        if (theirs.size != 32) return no("bad")
        val r = run.takeIf { phase == Phase.CONFIRMED }
        val prove = r?.agreed?.key?.forUse(PairFormat.Use.PROVE) ?: record.forUse(PairFormat.Use.PROVE) ?: return no("no_key")
        val ends = PairFormat.Ends(pc, device)
        if (!PairFormat.verifyProof(prove, PairFormat.Side.PC, ends, mine, theirs, proof)) {
            if (r != null) {
                // Both said the same code, and the keys differ: as with codes that do.
                record.close()
                end(Phase.DIFFERENT)
                return no("bad_proof")
            }
            foreign = true
            show()
            return no("other_key")
        }
        if (r != null) {
            val kept = runCatching { record.keep(r.device, r.agreed!!.key) }
            if (kept.isFailure) {
                tell("the key was not kept: ${kept.exceptionOrNull()}")
                end(Phase.FAILED)
                return no("not_kept")
            }
            failures = 0
            run = null
            go(Phase.KEPT)
        }
        return OK + ("proof" to hex(PairFormat.proof(prove, PairFormat.Side.DEVICE, ends, mine, theirs)))
    }

    // What the person says on this screen.

    /** [code]: the one that was on the screen touched. */
    @Synchronized
    fun confirm(code: String) {
        expire()
        if (phase == Phase.COMPARE && run?.agreed?.code == code) go(Phase.CONFIRMED)
    }

    /** Lets one new key take the place of the one this device has. */
    @Synchronized
    fun allowReplace() {
        if (record.standing() != Standing.KEYED) return
        replaceUntil = clock() + LASTS
        foreign = false
        show()
    }

    @Synchronized
    fun replacing(): Boolean = clock() < replaceUntil

    private fun left() = run?.let { ((it.until - clock()).coerceAtLeast(0) + 999) / 1000 } ?: 0

    private fun expire() {
        if (phase.running && clock() >= run!!.until) end(Phase.EXPIRED)
    }

    private fun end(how: Phase) {
        run = null
        challenge = null
        failures++
        waitUntil = clock() + if (failures >= 3) LONG_WAIT else SHORT_WAIT
        go(how)
    }

    private fun go(to: Phase) {
        phase = to
        show()
    }

    private fun show() {
        shown.value = View(phase, run?.agreed?.code.orEmpty(), foreign)
    }

    companion object {
        internal const val LASTS = 120_000L
        internal const val CHALLENGE_LASTS = 30_000L
        internal const val SHORT_WAIT = 5_000L
        internal const val LONG_WAIT = 600_000L
        private val OK = mapOf("r" to "ok")

        private fun no(why: String) = mapOf("r" to why)

        private fun random() = ByteArray(32).also(SecureRandom()::nextBytes)

        internal fun hex(b: ByteArray) = b.joinToString("") { "%02x".format(it) }

        internal fun unhex(s: String?): ByteArray? {
            if (s == null || s.length % 2 != 0 || s.length > 512 || s.any { Character.digit(it, 16) < 0 }) return null
            return ByteArray(s.length / 2) { s.substring(it * 2, it * 2 + 2).toInt(16).toByte() }
        }
    }
}
