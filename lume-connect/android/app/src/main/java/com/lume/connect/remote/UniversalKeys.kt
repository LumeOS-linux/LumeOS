package com.lume.connect.remote

import android.view.KeyEvent

/** Linux (evdev) key codes to Android's, for the keys that are no text and for shortcuts. */
object UniversalKeys {
    private const val LETTERS_1 = "qwertyuiop"
    private const val LETTERS_2 = "asdfghjkl"
    private const val LETTERS_3 = "zxcvbnm"

    fun keyCode(evdev: Int): Int? = when (evdev) {
        1 -> KeyEvent.KEYCODE_ESCAPE
        in 2..10 -> KeyEvent.KEYCODE_1 + (evdev - 2)
        11 -> KeyEvent.KEYCODE_0
        12 -> KeyEvent.KEYCODE_MINUS
        13 -> KeyEvent.KEYCODE_EQUALS
        14 -> KeyEvent.KEYCODE_DEL
        15 -> KeyEvent.KEYCODE_TAB
        in 16..25 -> letter(LETTERS_1[evdev - 16])
        28, 96 -> KeyEvent.KEYCODE_ENTER
        in 30..38 -> letter(LETTERS_2[evdev - 30])
        in 44..50 -> letter(LETTERS_3[evdev - 44])
        51 -> KeyEvent.KEYCODE_COMMA
        52 -> KeyEvent.KEYCODE_PERIOD
        53 -> KeyEvent.KEYCODE_SLASH
        57 -> KeyEvent.KEYCODE_SPACE
        in 59..68 -> KeyEvent.KEYCODE_F1 + (evdev - 59)
        87 -> KeyEvent.KEYCODE_F11
        88 -> KeyEvent.KEYCODE_F12
        102 -> KeyEvent.KEYCODE_MOVE_HOME
        103 -> KeyEvent.KEYCODE_DPAD_UP
        104 -> KeyEvent.KEYCODE_PAGE_UP
        105 -> KeyEvent.KEYCODE_DPAD_LEFT
        106 -> KeyEvent.KEYCODE_DPAD_RIGHT
        107 -> KeyEvent.KEYCODE_MOVE_END
        108 -> KeyEvent.KEYCODE_DPAD_DOWN
        109 -> KeyEvent.KEYCODE_PAGE_DOWN
        110 -> KeyEvent.KEYCODE_INSERT
        111 -> KeyEvent.KEYCODE_FORWARD_DEL
        else -> null
    }

    private fun letter(c: Char) = KeyEvent.KEYCODE_A + (c - 'a')

    fun metaState(mods: Int): Int {
        var m = 0
        if (mods and FromDesktop.SHIFT != 0) m = m or KeyEvent.META_SHIFT_ON or KeyEvent.META_SHIFT_LEFT_ON
        if (mods and FromDesktop.CTRL != 0) m = m or KeyEvent.META_CTRL_ON or KeyEvent.META_CTRL_LEFT_ON
        if (mods and FromDesktop.ALT != 0) m = m or KeyEvent.META_ALT_ON or KeyEvent.META_ALT_LEFT_ON
        if (mods and FromDesktop.META != 0) m = m or KeyEvent.META_META_ON or KeyEvent.META_META_LEFT_ON
        return m
    }
}
