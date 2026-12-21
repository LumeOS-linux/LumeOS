package com.lume.connect.sidecar

import android.app.Activity
import android.content.ComponentName
import android.content.Context
import android.text.InputType
import android.util.Log
import android.view.KeyEvent
import android.view.View
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection

/**
 * Asks Samsung's window manager for the keys One UI keeps for itself (the Meta/Windows key and
 * system shortcuts such as Alt+Tab), the way remote-desktop apps do under DeX. It is not a public
 * API: found by reflection, and on other phones (or a One UI without it) nothing happens.
 */
object SamsungSystemKeys {
    private const val TAG = "SidecarLock"
    private const val CLASS = "com.samsung.android.view.SemWindowManager"

    /** Keys asked one by one through `requestSystemKeyEvent`, where One UI has it. */
    private val systemKeys = intArrayOf(
        KeyEvent.KEYCODE_TAB, // Alt+Tab / Meta+Tab
        KeyEvent.KEYCODE_ESCAPE, // Ctrl+Esc, Alt+Esc
        KeyEvent.KEYCODE_META_LEFT,
        KeyEvent.KEYCODE_META_RIGHT,
        KeyEvent.KEYCODE_SPACE, // Shift+Space / Ctrl+Space (input method switch)
        KeyEvent.KEYCODE_DEL,
        KeyEvent.KEYCODE_F4, // Alt+F4
    )

    /** Asks for ([on]) or gives back the keys; returns what One UI answered, for the log. Never throws. */
    fun request(activity: Activity, on: Boolean): String {
        val out = runCatching { ask(activity.componentName, on) }
            .getOrElse { "failed: ${cause(it)}" }
        Log.i(TAG, "Samsung system keys ${if (on) "asked" else "given back"}: $out")
        return out
    }

    private fun ask(name: ComponentName, on: Boolean): String {
        val cls = runCatching { Class.forName(CLASS) }.getOrNull()
            ?: return "no $CLASS (not Samsung One UI)"
        val wm = runCatching { cls.getMethod("getInstance").invoke(null) }.getOrElse {
            return "no SemWindowManager.getInstance: ${cause(it)}"
        } ?: return "SemWindowManager.getInstance returned null"
        val bool = java.lang.Boolean.TYPE
        val int = Integer.TYPE
        val out = StringBuilder()
        // Exact signatures only: another overload with the same name and arity is not called.
        val meta = runCatching { cls.getMethod("requestMetaKeyEvent", ComponentName::class.java, bool) }.getOrNull()
        out.append(
            if (meta == null) "requestMetaKeyEvent: absent"
            else "requestMetaKeyEvent=" + runCatching { meta.invoke(wm, name, on) }.fold({ "$it" }, { "error ${cause(it)}" })
        )
        val sys = runCatching { cls.getMethod("requestSystemKeyEvent", int, ComponentName::class.java, bool) }.getOrNull()
        if (sys == null) {
            out.append("; requestSystemKeyEvent: absent")
        } else {
            val answers = systemKeys.map { k ->
                runCatching { sys.invoke(wm, k, name, on) }.fold({ "$it" }, { "error ${cause(it)}" })
            }
            out.append("; requestSystemKeyEvent=").append(answers.joinToString(","))
        }
        return out.toString()
    }

    private var described = false

    /** [describe], the first time only (it goes to the log once per process). */
    fun describeOnce(): String? = if (described) null else { described = true; describe() }

    /** The key methods this One UI has, for the report (what is there to ask for). */
    fun describe(): String = runCatching {
        Class.forName(CLASS).methods.filter { it.name.contains("Key", ignoreCase = true) }
            .joinToString("; ") { m -> m.name + m.parameterTypes.joinToString(",", "(", ")") { it.simpleName } }
    }.getOrElse { "no $CLASS" }

    private fun cause(t: Throwable): String {
        val c = (t as? java.lang.reflect.InvocationTargetException)?.targetException ?: t
        return "${c.javaClass.simpleName}: ${c.message}"
    }
}

/**
 * The Android keyboard straight to the PC, like a terminal: the input method is told the field
 * takes no text ([InputType.TYPE_NULL]), so it sends keys (Super, Ctrl, Esc, arrows... from the
 * keyboards that have them) as key events, which the activity routes to the PC; what it still
 * commits as text (accents, emoji) goes to the PC as text.
 */
class SidecarImeView(
    context: Context,
    private val onText: (String) -> Unit,
    private val onBackspaces: (Int) -> Unit,
) : View(context) {
    init {
        isFocusable = true
        isFocusableInTouchMode = true
    }

    override fun onCheckIsTextEditor(): Boolean = true

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection {
        outAttrs.inputType = InputType.TYPE_NULL
        outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_FULLSCREEN or EditorInfo.IME_FLAG_NO_EXTRACT_UI
        return ImeToPc(this, onText, onBackspaces)
    }
}

/** What an input method does, turned into what the PC gets (key events go to the activity). */
class ImeToPc(
    view: View,
    onText: (String) -> Unit,
    onBackspaces: (Int) -> Unit,
) : BaseInputConnection(view, false) {
    private val text = ImeText(onText, onBackspaces)

    override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean = this.text.commit(text).let { true }

    override fun setComposingText(text: CharSequence?, newCursorPosition: Int): Boolean = this.text.compose(text).let { true }

    override fun finishComposingText(): Boolean = text.finish().let { true }

    override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean = text.delete(beforeLength).let { true }
}

/**
 * The text side of [ImeToPc], free of Android: nothing is typed on the PC while a word is still
 * being composed; it goes when committed or finished.
 */
class ImeText(private val onText: (String) -> Unit, private val onBackspaces: (Int) -> Unit) {
    private var composing = ""

    fun commit(text: CharSequence?) {
        composing = ""
        text?.toString()?.takeIf { it.isNotEmpty() }?.let(onText)
    }

    fun compose(text: CharSequence?) {
        composing = text?.toString() ?: ""
    }

    fun finish() {
        if (composing.isNotEmpty()) onText(composing)
        composing = ""
    }

    fun delete(before: Int) {
        if (before > 0) onBackspaces(before)
    }
}
