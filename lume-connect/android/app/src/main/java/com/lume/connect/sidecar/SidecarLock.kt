package com.lume.connect.sidecar

import android.view.KeyEvent

/**
 * "Prender no Sidecar": while on, the tablet is the PC's screen and keyboard, not Android's.
 *
 * - Keys: every key with an evdev code goes to the PC (Super, Alt+Tab, Ctrl+Esc...), and the rest
 *   of the keyboard is swallowed instead of reaching Android; only volume, media and power keys
 *   stay with the system.
 * - Back gesture: the side edges are excluded from it where Android allows (200 dp a edge), so a
 *   swipe there is a touch for the PC; a back that still comes is swallowed.
 * - Home, recents and the notification shade: screen pinning (`startLockTask`) holds them, but
 *   only where ending the pin does not lock the tablet ([mayPin]): the app never locks it.
 * - Letting go is deliberate: holding the lock button for [UNLOCK_HOLD_MS].
 *
 * This file keeps the decisions free of Android views, so they are tested on the JVM.
 */
object SidecarLock {
    /** How long the lock button has to be held to let go. */
    const val UNLOCK_HOLD_MS = 1_500L

    /** Android honours at most this much back-gesture exclusion, in height, on each side edge. */
    const val EDGE_EXCLUSION_DP = 200

    /** How wide the excluded band is from each side edge (the width does not count to the cap). */
    const val EDGE_WIDTH_DP = 48

    /** Shown once when the lock does not pin the screen ([mayPin] false). */
    const val PIN_HINT =
        "Para prender também o início, os recentes e a cortina, desligue «Pedir PIN antes de desafixar» em " +
            "Configurações > Segurança e privacidade > Mais configurações de segurança > Fixar janelas."

    /**
     * Whether the lock may pin the screen, given `lock_to_app_exit_locked` ("ask for PIN before
     * unpinning"): when it is on, or unset (Android then locks whenever the lock screen is
     * secure), or unreadable, Android would lock the tablet when the pin ends. Only an explicit
     * off lets it pin.
     */
    fun mayPin(exitLocked: String?): Boolean = exitLocked?.trim() == "0"

    /** Shown when letting go leaves Android's pin on (see [unpin]). */
    const val UNPIN_HINT =
        "Solto: as teclas e as bordas voltaram ao Android. A tela continua fixada; para desafixar, " +
            "use o gesto do Android (deslize para cima e segure)."

    /** What letting go does with Android's screen pin. */
    enum class Unpin {
        /** There is no pin: nothing to do. */
        NONE,

        /** End the pin: `lock_to_app_exit_locked` is off right now, so Android will not lock the tablet. */
        END,

        /**
         * Leave the pin on: ending it now would make Android lock the tablet (the setting was turned
         * on, or cleared, since the pin began). The user unpins with Android's own gesture, and the
         * lock is then Android's, by the user's choice, never the app's.
         */
        LEAVE,
    }

    /**
     * Read at the moment of letting go, never remembered from when the pin began: the setting can
     * change while the Sidecar is open, and Android reads it when the pin ends.
     */
    fun unpin(pinnedNow: Boolean, exitLockedNow: String?): Unpin = when {
        !pinnedNow -> Unpin.NONE
        mayPin(exitLockedNow) -> Unpin.END
        else -> Unpin.LEAVE
    }

    /**
     * Whether a new Sidecar screen starts locked: as it was, across a recreation ([saved]); or, with
     * nothing saved, locked whenever the task is pinned, so the lock button is there to let go.
     */
    fun lockedOnCreate(saved: Boolean?, pinnedNow: Boolean): Boolean = saved ?: pinnedNow

    sealed interface Route {
        /** To the PC as this evdev key. */
        data class ToPc(val evdev: Int) : Route

        /** Taken by the Sidecar and dropped: Android must not act on it. */
        data object Swallow : Route

        /** Left to Android. */
        data object System : Route
    }

    /** Keys Android keeps even when locked: the hardware ones that are not the keyboard's. */
    private val systemKeys = setOf(
        KeyEvent.KEYCODE_VOLUME_UP,
        KeyEvent.KEYCODE_VOLUME_DOWN,
        KeyEvent.KEYCODE_VOLUME_MUTE,
        KeyEvent.KEYCODE_POWER,
        KeyEvent.KEYCODE_SLEEP,
        KeyEvent.KEYCODE_WAKEUP,
        KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE,
        KeyEvent.KEYCODE_MEDIA_PLAY,
        KeyEvent.KEYCODE_MEDIA_PAUSE,
        KeyEvent.KEYCODE_MEDIA_NEXT,
        KeyEvent.KEYCODE_MEDIA_PREVIOUS,
        KeyEvent.KEYCODE_MEDIA_STOP,
        KeyEvent.KEYCODE_MEDIA_FAST_FORWARD,
        KeyEvent.KEYCODE_MEDIA_REWIND,
        KeyEvent.KEYCODE_HEADSETHOOK,
        KeyEvent.KEYCODE_MUTE,
        KeyEvent.KEYCODE_BRIGHTNESS_UP,
        KeyEvent.KEYCODE_BRIGHTNESS_DOWN,
    )

    /** Where a key goes. Unlocked, unmapped keys stay with Android (as before the lock existed). */
    fun route(keyCode: Int, locked: Boolean): Route {
        EvdevKey.fromAndroidKeyCode(keyCode)?.let { return Route.ToPc(it) }
        if (!locked) return Route.System
        return if (keyCode in systemKeys) Route.System else Route.Swallow
    }

    /** A band on a side edge, in pixels of the view. */
    data class Band(val left: Int, val top: Int, val right: Int, val bottom: Int)

    /**
     * The back-gesture exclusion for a view of [width]×[height] px at [density] px/dp: one band on
     * each side edge, centred, as tall as Android honours ([EDGE_EXCLUSION_DP]). None unlocked.
     */
    fun edgeBands(width: Int, height: Int, density: Float, locked: Boolean): List<Band> {
        if (!locked || width <= 0 || height <= 0) return emptyList()
        val tall = minOf(height, (EDGE_EXCLUSION_DP * density).toInt())
        val wide = minOf(width / 2, (EDGE_WIDTH_DP * density).toInt())
        val top = (height - tall) / 2
        return listOf(
            Band(0, top, wide, top + tall),
            Band(width - wide, top, width, top + tall),
        )
    }

    /**
     * The hold on the lock button: down starts it, and it lets go only after [UNLOCK_HOLD_MS]
     * without the finger leaving. [progress] is for the ring around the button.
     */
    class Hold(private val holdMs: Long = UNLOCK_HOLD_MS) {
        private var since: Long? = null

        fun down(now: Long) {
            since = now
        }

        fun up() {
            since = null
        }

        fun progress(now: Long): Float = since?.let { ((now - it).toFloat() / holdMs).coerceIn(0f, 1f) } ?: 0f

        /** True once, when the hold is long enough; the hold then ends. */
        fun letsGo(now: Long): Boolean {
            val s = since ?: return false
            if (now - s < holdMs) return false
            since = null
            return true
        }
    }
}
