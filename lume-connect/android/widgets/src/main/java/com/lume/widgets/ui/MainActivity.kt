package com.lume.widgets.ui

import android.app.Activity
import android.os.Bundle
import android.view.Gravity
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView
import com.lume.widgets.R

/** All that is left of this app: where the routines went. */
class MainActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        actionBar?.hide()
        val lume = packageManager.getLaunchIntentForPackage("com.lume.connect")
        val dp = resources.displayMetrics.density
        val title = TextView(this).apply {
            setText(R.string.moved_title)
            textSize = 24f
            gravity = Gravity.CENTER
        }
        val text = TextView(this).apply {
            setText(if (lume != null) R.string.moved_text else R.string.moved_missing)
            textSize = 16f
            gravity = Gravity.CENTER
            setPadding(0, (16 * dp).toInt(), 0, (24 * dp).toInt())
        }
        val open = Button(this).apply {
            setText(R.string.moved_open)
            setOnClickListener { startActivity(lume) }
        }
        setContentView(LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            val side = (32 * dp).toInt()
            setPadding(side, side, side, side)
            addView(title)
            addView(text)
            if (lume != null) addView(open, LinearLayout.LayoutParams(WRAP_CONTENT, WRAP_CONTENT))
        })
    }
}
