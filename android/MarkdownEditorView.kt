package com.skelpo.markdown

import android.app.Activity
import android.content.Context
import android.content.res.Configuration
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.text.Editable
import android.text.InputType
import android.text.Spanned
import android.text.TextWatcher
import android.text.style.AbsoluteSizeSpan
import android.text.style.BackgroundColorSpan
import android.text.style.ForegroundColorSpan
import android.text.style.LeadingMarginSpan
import android.text.style.StrikethroughSpan
import android.text.style.StyleSpan
import android.text.style.TypefaceSpan
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.widget.EditText
import android.widget.HorizontalScrollView
import android.widget.LinearLayout
import android.widget.TextView

/**
 * Native Markdown editor for Perry apps on Android (the iOS/macOS versions
 * use UITextView/NSTextView). An EditText with live Markdown styling: the
 * markers stay in the text and are dimmed; headings, emphasis, code, links,
 * quotes and lists are styled. A formatting toolbar sits under the text and
 * rides above the keyboard while editing.
 *
 * Styling, formatting commands and list continuation come from the Rust side
 * (`native/src/android.rs`, shared with the Apple versions); this class only
 * applies them.
 */
class MarkdownEditorView(context: Context, private val id: Long, size: Float) : LinearLayout(context) {

    private val edit = object : EditText(context) {
        override fun onSelectionChanged(selStart: Int, selEnd: Int) {
            super.onSelectionChanged(selStart, selEnd)
        }
    }
    private val bar = LinearLayout(context)
    private val barScroll = HorizontalScrollView(context)
    private val barItems = LinearLayout(context)
    private val main = Handler(Looper.getMainLooper())

    private var baseSp = if (size > 0f) size else 17f
    private var accent = 0xFF3478F6.toInt()
    private var preview = false
    private var editable = true
    private var styling = false
    private var hasToolbar = false
    private var pendingNewline = -1
    private val savedKeyListener = edit.keyListener

    private val dark: Boolean
        get() = (resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES
    private val textColor get() = if (dark) 0xFFF2F2F7.toInt() else 0xFF1C1C1E.toInt()
    private val mutedColor get() = if (dark) 0xFFAEAEB2.toInt() else 0xFF6C6C70.toInt()
    private val faintColor get() = if (dark) 0xFF636366.toInt() else 0xFFA8A8AD.toInt()
    private val codeBg get() = if (dark) 0x26FFFFFF else 0x0F000000
    private val barBg get() = if (dark) 0xFF1C1C1E.toInt() else 0xFFF6F6F8.toInt()
    private val hairline get() = if (dark) 0xFF38383A.toInt() else 0xFFDCDCE0.toInt()

    // Undo: snapshots of (text, selStart, selEnd); typing coalesces.
    private data class Snap(val text: String, val a: Int, val b: Int)
    private val undoStack = ArrayDeque<Snap>()
    private val redoStack = ArrayDeque<Snap>()
    private var lastSnapAt = 0L
    private var applyingHistory = false

    private val restyleTask = Runnable { restyle() }

    init {
        orientation = VERTICAL
        layoutParams = ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)

        edit.background = null
        edit.gravity = Gravity.TOP or Gravity.START
        edit.inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE or
            InputType.TYPE_TEXT_FLAG_CAP_SENTENCES or InputType.TYPE_TEXT_FLAG_AUTO_CORRECT
        edit.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI
        edit.isVerticalScrollBarEnabled = true
        edit.setHorizontallyScrolling(false)
        edit.setTextColor(textColor)
        edit.setHintTextColor(faintColor)
        edit.highlightColor = (accent and 0x00FFFFFF) or 0x40000000
        val pad = dp(16)
        edit.setPadding(pad, dp(12), pad, dp(24))
        applySize()
        addView(edit, LayoutParams(LayoutParams.MATCH_PARENT, 0, 1f))

        // Toolbar: scrolling buttons + a pinned "hide keyboard" button.
        bar.orientation = HORIZONTAL
        bar.gravity = Gravity.CENTER_VERTICAL
        bar.background = GradientDrawable().apply { setColor(barBg) }
        val rule = View(context).apply { setBackgroundColor(hairline) }
        barScroll.isHorizontalScrollBarEnabled = false
        barScroll.addView(barItems)
        bar.addView(barScroll, LayoutParams(0, dp(46), 1f))
        bar.addView(View(context).apply { setBackgroundColor(hairline) }, LayoutParams(dp(1), dp(26)))
        bar.addView(button("@keyboard_hide") { focusEditor(false) }, LayoutParams(dp(52), dp(46)))
        addView(rule, LayoutParams(LayoutParams.MATCH_PARENT, 1))
        addView(bar, LayoutParams(LayoutParams.MATCH_PARENT, dp(46)))
        rule.visibility = GONE
        bar.visibility = GONE
        edit.setOnFocusChangeListener { _, has ->
            if (has) (context as? Activity)?.window?.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)
            updateBar()
        }

        edit.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence, start: Int, count: Int, after: Int) {
                if (styling || applyingHistory) return
                val now = SystemClock.uptimeMillis()
                // A new undo step after a pause, or when the change isn't plain typing.
                if (now - lastSnapAt > 900 || count > 0 || after > 1) {
                    pushUndo(Snap(s.toString(), edit.selectionStart, edit.selectionEnd))
                }
                lastSnapAt = now
            }

            override fun onTextChanged(s: CharSequence, start: Int, before: Int, count: Int) {
                if (styling || applyingHistory) return
                pendingNewline = if (before == 0 && count == 1 && s[start] == '\n') start else -1
            }

            override fun afterTextChanged(s: Editable) {
                if (styling) return
                val nl = pendingNewline
                pendingNewline = -1
                if (nl >= 0 && !applyingHistory) continueList(s, nl)
                scheduleRestyle(s.length)
                nativeChanged(id)
            }
        })
    }

    // ---- called from Rust ------------------------------------------------

    fun getMarkdown(): String = edit.text.toString()

    fun setMarkdown(text: String) {
        styling = true
        edit.setText(text)
        styling = false
        undoStack.clear()
        redoStack.clear()
        restyle()
    }

    fun selStart(): Int = edit.selectionStart.coerceAtLeast(0)
    fun selEnd(): Int = edit.selectionEnd.coerceAtLeast(0)

    fun selectRange(start: Int, len: Int) {
        val n = edit.text.length
        val a = start.coerceIn(0, n)
        edit.setSelection(a, (a + len).coerceIn(a, n))
    }

    /** One undoable replacement (formatting commands, inserts). */
    fun applyEdit(start: Int, len: Int, text: String, selStart: Int, selLen: Int) {
        val e = edit.text
        val a = start.coerceIn(0, e.length)
        val b = (a + len).coerceIn(a, e.length)
        pushUndo(Snap(e.toString(), edit.selectionStart, edit.selectionEnd))
        lastSnapAt = 0
        applyingHistory = true
        e.replace(a, b, text)
        applyingHistory = false
        selectRange(selStart, selLen)
    }

    fun undo(redo: Boolean) {
        val from = if (redo) redoStack else undoStack
        val to = if (redo) undoStack else redoStack
        val s = from.removeLastOrNull() ?: return
        to.addLast(Snap(edit.text.toString(), edit.selectionStart, edit.selectionEnd))
        applyingHistory = true
        edit.setText(s.text)
        applyingHistory = false
        edit.setSelection(s.a.coerceIn(0, s.text.length), s.b.coerceIn(0, s.text.length))
        lastSnapAt = 0
        restyle()
    }

    fun setPlaceholder(text: String) {
        edit.hint = text
    }

    fun focusEditor(on: Boolean) {
        val imm = context.getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager
        if (on) {
            edit.requestFocus()
            edit.post { imm.showSoftInput(edit, InputMethodManager.SHOW_IMPLICIT) }
        } else {
            imm.hideSoftInputFromWindow(edit.windowToken, 0)
            edit.clearFocus()
        }
    }

    fun setEditable(on: Boolean) {
        editable = on
        applyEditable()
    }

    fun setPreview(on: Boolean) {
        if (preview == on) return
        preview = on
        if (on) focusEditor(false)
        applyEditable()
        restyle()
    }

    fun setBaseSize(sp: Float) {
        if (sp > 0f) baseSp = sp
        applySize()
        restyle()
    }

    fun setAccent(argb: Int) {
        accent = argb
        edit.highlightColor = (argb and 0x00FFFFFF) or 0x40000000
        restyle()
    }

    /** `labels`: "@ligature" = Material icon, anything else = a text label. */
    fun setToolbar(codes: IntArray, labels: Array<String>) {
        barItems.removeAllViews()
        for (i in codes.indices) {
            val code = codes[i]
            barItems.addView(button(labels[i]) { tap(code) }, LayoutParams(dp(46), dp(46)))
        }
        hasToolbar = codes.isNotEmpty()
        updateBar()
    }

    fun detach() {
        main.removeCallbacks(restyleTask)
        (parent as? ViewGroup)?.removeView(this)
    }

    // ---- internals -------------------------------------------------------

    private fun tap(code: Int) {
        when (code) {
            90 -> undo(false)
            91 -> undo(true)
            else -> nativeToolbar(id, code)
        }
    }

    private fun applyEditable() {
        val on = editable && !preview
        edit.keyListener = if (on) savedKeyListener else null
        edit.isCursorVisible = on
        edit.showSoftInputOnFocus = on
        updateBar()
    }

    private fun updateBar() {
        val show = hasToolbar && editable && !preview && edit.hasFocus()
        bar.visibility = if (show) VISIBLE else GONE
        getChildAt(1)?.visibility = bar.visibility
    }

    private fun applySize() {
        edit.setTextSize(TypedValue.COMPLEX_UNIT_SP, baseSp)
        edit.setLineSpacing(sp(baseSp) * 0.28f, 1f)
    }

    private fun pushUndo(s: Snap) {
        if (undoStack.lastOrNull()?.text == s.text) return
        undoStack.addLast(s)
        if (undoStack.size > 200) undoStack.removeFirst()
        redoStack.clear()
    }

    /** Return in a list item: continue the list (or end it on an empty item). */
    private fun continueList(s: Editable, at: Int) {
        if (at >= s.length || s[at] != '\n') return
        val without = s.substring(0, at) + s.substring(at + 1)
        val r = nativeNewline(without, at) ?: return
        val parts = r.split(",", limit = 5)
        if (parts.size < 5) return
        val start = parts[0].toInt()
        val len = parts[1].toInt()
        val selStart = parts[2].toInt()
        val selLen = parts[3].toInt()
        applyingHistory = true
        s.delete(at, at + 1)
        val a = start.coerceIn(0, s.length)
        s.replace(a, (a + len).coerceIn(a, s.length), parts[4])
        applyingHistory = false
        selectRange(selStart, selLen)
    }

    private fun scheduleRestyle(length: Int) {
        main.removeCallbacks(restyleTask)
        if (length > 6000) main.postDelayed(restyleTask, 120) else restyle()
    }

    private class Mark // tag for spans this view owns

    private fun restyle() {
        main.removeCallbacks(restyleTask)
        val e = edit.text ?: return
        styling = true
        for (sp in e.getSpans(0, e.length, Any::class.java)) {
            if (sp is AbsoluteSizeSpan || sp is StyleSpan || sp is TypefaceSpan || sp is StrikethroughSpan ||
                sp is ForegroundColorSpan || sp is BackgroundColorSpan || sp is LeadingMarginSpan.Standard
            ) e.removeSpan(sp)
        }
        val runs = nativeScan(e.toString())
        val base = sp(baseSp)
        val n = e.length
        var i = 0
        while (i + 6 < runs.size) {
            val start = runs[i]
            val end = (start + runs[i + 1]).coerceAtMost(n)
            val flags = runs[i + 2]
            val color = runs[i + 3]
            val code = runs[i + 4] != 0
            val block = runs[i + 5]
            val arg = runs[i + 6]
            i += 7
            if (start >= end) continue
            val hidden = preview && (color == 2 || block == 5)
            val mono = flags and 4 != 0
            val heading = block == 1
            val sizePx = when {
                hidden -> 1f
                heading -> base * headingScale(arg)
                mono -> base * 0.9f
                else -> 0f
            }
            if (sizePx > 0f) e.setSpan(AbsoluteSizeSpan(sizePx.toInt()), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            val bold = flags and 1 != 0 || heading
            val italic = flags and 2 != 0
            val style = when {
                bold && italic -> Typeface.BOLD_ITALIC
                bold -> Typeface.BOLD
                italic -> Typeface.ITALIC
                else -> Typeface.NORMAL
            }
            if (style != Typeface.NORMAL) e.setSpan(StyleSpan(style), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            if (mono) e.setSpan(TypefaceSpan("monospace"), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            if (flags and 8 != 0) e.setSpan(StrikethroughSpan(), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            val fg = when {
                hidden -> Color.TRANSPARENT
                color == 1 -> mutedColor
                color == 2 -> faintColor
                color == 3 -> accent
                else -> 0
            }
            if (fg != 0 || hidden) e.setSpan(ForegroundColorSpan(fg), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            if (code && !hidden) e.setSpan(BackgroundColorSpan(codeBg), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            // Hanging indent for list items (wrapped lines align with the text).
            if (block == 3 && arg > 0 && (start == 0 || e[start - 1] == '\n')) {
                val w = edit.paint.measureText("0".repeat(arg)).toInt()
                e.setSpan(LeadingMarginSpan.Standard(0, w), start, lineEnd(e, start), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            }
            if (block == 2 && preview && (start == 0 || e[start - 1] == '\n')) {
                e.setSpan(LeadingMarginSpan.Standard(base.toInt()), start, lineEnd(e, start), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            }
        }
        styling = false
    }

    private fun lineEnd(e: CharSequence, from: Int): Int {
        var j = from
        while (j < e.length && e[j] != '\n') j++
        return j
    }

    private fun headingScale(level: Int) = when (level) {
        1 -> 1.6f
        2 -> 1.35f
        3 -> 1.17f
        else -> 1.05f
    }

    private fun button(label: String, onTap: () -> Unit): View {
        val tv = TextView(context)
        tv.gravity = Gravity.CENTER
        tv.setTextColor(textColor)
        if (label.startsWith("@") && iconFont(context) != null) {
            tv.typeface = iconFont(context)
            tv.text = label.substring(1)
            tv.setTextSize(TypedValue.COMPLEX_UNIT_DIP, 22f)
        } else {
            tv.text = label.removePrefix("@")
            tv.setTypeface(Typeface.DEFAULT_BOLD)
            tv.setTextSize(TypedValue.COMPLEX_UNIT_DIP, 15f)
        }
        tv.isClickable = true
        tv.isFocusable = false
        val ripple = TypedValue()
        if (context.theme.resolveAttribute(android.R.attr.selectableItemBackgroundBorderless, ripple, true)) {
            tv.setBackgroundResource(ripple.resourceId)
        }
        tv.setOnClickListener { onTap() }
        return tv
    }

    private fun dp(v: Int) = (v * resources.displayMetrics.density).toInt()
    private fun sp(v: Float) = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_SP, v, resources.displayMetrics)

    companion object {
        private var font: Typeface? = null
        private var fontTried = false

        /** Material Icons Round, bundled with Perry's Android template. */
        fun iconFont(context: Context): Typeface? {
            if (!fontTried) {
                fontTried = true
                font = try {
                    Typeface.createFromAsset(context.assets, "perry/MaterialIconsRound-Regular.otf")
                } catch (_: Exception) {
                    null
                }
            }
            return font
        }

        // Registered from Rust (RegisterNatives) on first use.
        @JvmStatic external fun nativeScan(text: String): IntArray
        @JvmStatic external fun nativeNewline(text: String, at: Int): String?
        @JvmStatic external fun nativeChanged(id: Long)
        @JvmStatic external fun nativeToolbar(id: Long, code: Int)
    }
}
