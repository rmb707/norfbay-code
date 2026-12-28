package com.norfbay.nbcode

import android.content.Context
import android.graphics.Color
import android.text.InputType
import android.view.Gravity
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView

/** The few views the app draws itself, in the look of the device. */

fun Context.dp(value: Int) = (value * resources.displayMetrics.density).toInt()

private fun Context.text(content: String, size: Float, faded: Boolean) = TextView(this).apply {
    text = content
    textSize = size
    gravity = Gravity.CENTER_HORIZONTAL
    if (faded) alpha = 0.65f
}

fun Context.title(content: String) = text(content, 24f, false).apply { setTypeface(typeface, android.graphics.Typeface.BOLD) }
fun Context.body(content: String) = text(content, 16f, true)
fun Context.note(content: String) = text(content, 13f, true)
fun Context.warning(content: String = "") = text(content, 13f, false).apply { setTextColor(Color.rgb(220, 90, 70)) }

fun Context.button(content: String, press: () -> Unit) = Button(this).apply {
    text = content
    isAllCaps = false
    setOnClickListener { press() }
}

fun Context.field(hint: String, content: String = "") = EditText(this).apply {
    this.hint = hint
    setText(content)
    inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
    contentDescription = hint
    minHeight = context.dp(48)
}

fun Context.column(vararg views: View, gap: Int = 12) = LinearLayout(this).apply {
    orientation = LinearLayout.VERTICAL
    setPadding(context.dp(24), context.dp(24), context.dp(24), context.dp(24))
    views.forEach { add(it, gap) }
}

fun LinearLayout.add(view: View, gap: Int = 12) {
    val width = if (view is Button) WRAP_CONTENT else MATCH_PARENT
    addView(view, LinearLayout.LayoutParams(width, WRAP_CONTENT).apply {
        topMargin = context.dp(gap)
        gravity = Gravity.CENTER_HORIZONTAL
    })
}

/** In the middle when it fits, and no wider than a column of text on a large screen. */
fun Context.centred(content: LinearLayout) = ScrollView(this).apply {
    isFillViewport = true
    val middle = LinearLayout(context).apply {
        orientation = LinearLayout.VERTICAL
        gravity = Gravity.CENTER
    }
    val width = minOf(resources.displayMetrics.widthPixels, context.dp(480))
    middle.addView(content, LinearLayout.LayoutParams(width, WRAP_CONTENT))
    addView(middle, MATCH_PARENT, WRAP_CONTENT)
}
