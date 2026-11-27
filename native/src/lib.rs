//! @skelpo/markdown-editor — native half.
//!
//! `markdown` (highlighter) and `format` (editing commands) are plain Rust and
//! unit-tested on the host. `apple` hosts them in UITextView / NSTextView,
//! `windows` in a Win32 EDIT control (plain text, no live styling).
//! The `js_mdedit_*` exports below are the functions declared in
//! package.json `perry.nativeLibrary.functions`.

pub mod format;
pub mod markdown;

#[cfg(all(not(test), any(target_os = "ios", target_os = "macos")))]
mod apple;

#[cfg(all(not(test), windows))]
mod windows;

#[cfg(all(not(test), any(target_os = "ios", target_os = "macos", windows)))]
mod ffi {
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    use super::apple;
    #[cfg(windows)]
    use super::windows as apple;
    use super::format::{self, Command};
    use perry_ffi::{alloc_string, read_string, JsString, StringHeader};

    fn ensure_roots() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| perry_ffi::gc_register_mutable_root_scanner_named("skelpo-markdown-editor", apple::scan_roots));
    }

    unsafe fn arg(s: *const StringHeader) -> String {
        if s.is_null() {
            return String::new();
        }
        read_string(JsString::from_raw(s as *mut StringHeader)).unwrap_or("").to_owned()
    }
    fn ret(s: &str) -> *const u8 {
        alloc_string(s).as_raw() as *const u8
    }

    /// Create an editor; returns its id (0 on failure).
    #[no_mangle]
    pub extern "C" fn js_mdedit_create(font_size: f64) -> i64 {
        ensure_roots();
        apple::create(font_size)
    }

    /// The native view to pass to `embedNSView` (UITextView / NSScrollView / HWND).
    #[no_mangle]
    pub extern "C" fn js_mdedit_view(id: i64) -> i64 {
        #[cfg(any(target_os = "ios", target_os = "macos"))]
        return apple::get(id).map_or(0, |e| objc2::rc::Retained::as_ptr(&e.root) as i64);
        #[cfg(windows)]
        return apple::view(id);
    }

    #[no_mangle]
    pub extern "C" fn js_mdedit_destroy(id: i64) {
        apple::destroy(id);
    }

    /// # Safety
    /// `text` is null or a Perry string.
    #[no_mangle]
    pub unsafe extern "C" fn js_mdedit_set_text(id: i64, text: *const StringHeader) {
        if let Some(e) = apple::get(id) {
            e.set_text(&arg(text));
        }
    }

    #[no_mangle]
    pub extern "C" fn js_mdedit_get_text(id: i64) -> *const u8 {
        ret(&apple::get(id).map(|e| e.text()).unwrap_or_default())
    }

    /// # Safety
    /// `text` is null or a Perry string.
    #[no_mangle]
    pub unsafe extern "C" fn js_mdedit_set_placeholder(id: i64, text: *const StringHeader) {
        if let Some(e) = apple::get(id) {
            e.set_placeholder(&arg(text));
        }
    }

    /// onChange(): fires (on a later main-loop turn) after every edit.
    #[no_mangle]
    pub extern "C" fn js_mdedit_on_change(id: i64, cb: f64) {
        if let Some(e) = apple::get(id) {
            e.on_change.set(cb);
        }
    }

    /// onAction(code): fires for `action:<symbol>:<code>` toolbar buttons.
    #[no_mangle]
    pub extern "C" fn js_mdedit_on_action(id: i64, cb: f64) {
        if let Some(e) = apple::get(id) {
            e.on_action.set(cb);
        }
    }

    /// Run a formatting command (see `format::Command::from_code`), or
    /// 90 undo / 91 redo.
    #[no_mangle]
    pub extern "C" fn js_mdedit_command(id: i64, code: f64) {
        let Some(e) = apple::get(id) else { return };
        match code as i32 {
            90 => e.undo(false),
            91 => e.undo(true),
            c => {
                if let Some(cmd) = Command::from_code(c) {
                    e.command(cmd);
                }
            }
        }
    }

    /// Replace the selection with `text` (undoable), caret after it.
    ///
    /// # Safety
    /// `text` is null or a Perry string.
    #[no_mangle]
    pub unsafe extern "C" fn js_mdedit_insert(id: i64, text: *const StringHeader) {
        if let Some(e) = apple::get(id) {
            e.insert(&arg(text));
        }
    }

    #[no_mangle]
    pub extern "C" fn js_mdedit_selected_text(id: i64) -> *const u8 {
        let s = apple::get(id)
            .map(|e| {
                let t = e.text16();
                let (a, l) = e.selection();
                let a = a.min(t.len());
                String::from_utf16_lossy(&t[a..(a + l).min(t.len())])
            })
            .unwrap_or_default();
        ret(&s)
    }

    #[no_mangle]
    pub extern "C" fn js_mdedit_set_selection(id: i64, start: f64, len: f64) {
        if let Some(e) = apple::get(id) {
            let n = e.text16().len();
            let s = (start.max(0.0) as usize).min(n);
            e.set_selection(s, (len.max(0.0) as usize).min(n - s));
        }
    }

    #[no_mangle]
    pub extern "C" fn js_mdedit_focus(id: i64, on: f64) {
        if let Some(e) = apple::get(id) {
            e.focus(on != 0.0);
        }
    }

    #[no_mangle]
    pub extern "C" fn js_mdedit_set_editable(id: i64, on: f64) {
        if let Some(e) = apple::get(id) {
            e.set_editable(on != 0.0);
        }
    }

    #[no_mangle]
    pub extern "C" fn js_mdedit_set_font_size(id: i64, size: f64) {
        if let Some(e) = apple::get(id) {
            e.set_font_size(size);
        }
    }

    /// Link / list-marker / caret colour, components 0–1.
    #[no_mangle]
    pub extern "C" fn js_mdedit_set_accent(id: i64, r: f64, g: f64, b: f64) {
        if let Some(e) = apple::get(id) {
            e.set_accent(r, g, b);
        }
    }

    /// iOS keyboard toolbar: comma-separated items, "" hides it.
    ///
    /// # Safety
    /// `spec` is null or a Perry string.
    #[no_mangle]
    pub unsafe extern "C" fn js_mdedit_set_toolbar(id: i64, spec: *const StringHeader) {
        if let Some(e) = apple::get(id) {
            apple::set_toolbar(&e, &arg(spec));
        }
    }

    /// Reading mode: read-only with Markdown markers hidden.
    #[no_mangle]
    pub extern "C" fn js_mdedit_set_preview(id: i64, on: f64) {
        if let Some(e) = apple::get(id) {
            e.set_preview(on != 0.0);
        }
    }

    /// Word count of the text (Markdown markers excluded).
    #[no_mangle]
    pub extern "C" fn js_mdedit_word_count(id: i64) -> f64 {
        apple::get(id).map_or(0.0, |e| format::counts(&e.text16()).0 as f64)
    }
}
