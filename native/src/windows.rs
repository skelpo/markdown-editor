//! Win32 host: a multiline EDIT control inside a small container window.
//!
//! The EDIT control is the system's own (IME, clipboard, selection, context
//! menu, spell-check-free like Notepad). There is no live styling on Windows:
//! the Markdown source is shown as plain text. The formatting commands, smart
//! Return (list / quote continuation), word count and the ⌘B / ⌘I / ⌘K
//! shortcuts (Ctrl+B / Ctrl+I / Ctrl+K here) work as on Apple platforms,
//! because they are the shared `format` module applied to the control's text.
//!
//! `js_mdedit_view` hands Perry the container HWND for `embedNSView`; Perry
//! reparents and sizes it, the container keeps the EDIT filling it. The EDIT
//! stores line breaks as CRLF; the editor API speaks LF (UTF-16 offsets), so
//! text and offsets are converted at this boundary.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, FillRect, GetDC, InvalidateRect, ReleaseDC, SelectObject,
    SetBkColor, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, DEFAULT_CHARSET, DT_LEFT, DT_NOPREFIX, DT_WORDBREAK, FF_DONTCARE,
    FW_NORMAL, HBRUSH, HDC, HFONT, OUT_DEFAULT_PRECIS, TRANSPARENT, CLIP_DEFAULT_PRECIS,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, GetKeyState, SetFocus, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowTextLengthW, GetWindowTextW, MoveWindow,
    PostMessageW, RegisterClassW, SendMessageW, SetWindowTextW, ES_AUTOVSCROLL, ES_MULTILINE, ES_WANTRETURN, HWND_MESSAGE,
    WM_APP, WM_CHAR, WM_COMMAND, WM_ERASEBKGND, WM_KEYDOWN, WM_KILLFOCUS, WM_PAINT, WM_SETFOCUS, WM_SETFONT, WM_SIZE,
    WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

use crate::format::{self, Command, Edit};

// Edit-control messages and notifications (winuser.h).
const EM_GETSEL: u32 = 0x00B0;
const EM_SETSEL: u32 = 0x00B1;
const EM_GETRECT: u32 = 0x00B2;
const EM_SCROLLCARET: u32 = 0x00B7;
const EM_REPLACESEL: u32 = 0x00C2;
const EM_SETLIMITTEXT: u32 = 0x00C5;
const EM_UNDO: u32 = 0x00C7;
const EM_EMPTYUNDOBUFFER: u32 = 0x00CD;
const EM_SETREADONLY: u32 = 0x00CF;
const EM_SETMARGINS: u32 = 0x00D3;
const EC_LEFTMARGIN: usize = 1;
const EC_RIGHTMARGIN: usize = 2;
const EN_CHANGE: u32 = 0x0300;
const WM_CTLCOLOREDIT: u32 = 0x0133;
const WM_CTLCOLORSTATIC: u32 = 0x0138;

const MSG_CHANGED: u32 = WM_APP + 0x31;
const MSG_ACTION: u32 = WM_APP + 0x32;

/// Space between the container's edge and the text.
const PAD_Y: i32 = 8;
const PAD_X: i32 = 10;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

/// Windows "app mode" (Settings > Personalization > Colors), as perry/ui's isDarkMode reads it.
fn dark_mode() -> bool {
    let key = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let name = wide("AppsUseLightTheme");
    let mut value: u32 = 1;
    let mut size = std::mem::size_of::<u32>() as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut value as *mut u32 as *mut _,
            &mut size,
        )
    };
    rc == 0 && value == 0
}

struct Palette {
    bg: COLORREF,
    fg: COLORREF,
    hint: COLORREF,
}

fn palette() -> Palette {
    if dark_mode() {
        Palette { bg: rgb(0x26, 0x26, 0x2a), fg: rgb(0xeb, 0xeb, 0xee), hint: rgb(0x8a, 0x8a, 0x92) }
    } else {
        Palette { bg: rgb(0xff, 0xff, 0xff), fg: rgb(0x1c, 0x1c, 0x1e), hint: rgb(0x8e, 0x8e, 0x93) }
    }
}

// ---------------------------------------------------------------------------
// Editor registry

pub struct Editor {
    pub host: HWND,
    pub edit: HWND,
    pub on_change: Cell<f64>,
    pub on_action: Cell<f64>,
    placeholder: RefCell<Vec<u16>>,
    font: Cell<HFONT>,
    brush: HBRUSH,
    colors: Palette,
    preview: Cell<bool>,
    editable: Cell<bool>,
    /// Programmatic text changes don't call onChange.
    quiet: Cell<bool>,
    change_posted: Cell<bool>,
    /// The WM_CHAR that follows a handled Ctrl shortcut (Ctrl+I is a TAB).
    swallow_char: Cell<bool>,
}

thread_local! {
    static EDITORS: RefCell<HashMap<i64, Rc<Editor>>> = RefCell::new(HashMap::new());
    /// container / edit HWND → editor id
    static OWNERS: RefCell<HashMap<usize, i64>> = RefCell::new(HashMap::new());
    static NEXT_ID: Cell<i64> = const { Cell::new(1) };
    static CLASS: Cell<bool> = const { Cell::new(false) };
}

pub fn get(id: i64) -> Option<Rc<Editor>> {
    EDITORS.with(|e| e.borrow().get(&id).cloned())
}
fn owner(hwnd: HWND) -> Option<(i64, Rc<Editor>)> {
    let id = OWNERS.with(|o| o.borrow().get(&(hwnd as usize)).copied())?;
    get(id).map(|e| (id, e))
}

/// The HWND for `embedNSView`.
pub fn view(id: i64) -> i64 {
    get(id).map_or(0, |e| e.host as i64)
}

/// GC roots: the JS callbacks each editor holds.
pub fn scan_roots(visitor: &mut perry_ffi::GcRootVisitor<'_>) {
    EDITORS.with(|e| {
        for ed in e.borrow().values() {
            // SAFETY: single-threaded (UI thread), no outstanding borrows of
            // these cells while the GC runs.
            unsafe {
                visitor.visit_nanbox_f64_slot(&mut *ed.on_change.as_ptr());
                visitor.visit_nanbox_f64_slot(&mut *ed.on_action.as_ptr());
            }
        }
    });
}

// ---------------------------------------------------------------------------
// CRLF (control) <-> LF (API) text and offsets

fn raw_text(edit: HWND) -> Vec<u16> {
    unsafe {
        let n = GetWindowTextLengthW(edit).max(0) as usize;
        let mut buf = vec![0u16; n + 1];
        let got = GetWindowTextW(edit, buf.as_mut_ptr(), (n + 1) as i32).max(0) as usize;
        buf.truncate(got);
        buf
    }
}

fn to_lf(raw: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(raw.len());
    for (i, &c) in raw.iter().enumerate() {
        if c == 13 && raw.get(i + 1) == Some(&10) {
            continue;
        }
        out.push(c);
    }
    out
}

fn to_crlf(s: &str) -> Vec<u16> {
    let mut out = Vec::with_capacity(s.len() + 8);
    let mut prev_cr = false;
    for c in s.encode_utf16() {
        if c == 10 && !prev_cr {
            out.push(13);
        }
        prev_cr = c == 13;
        out.push(c);
    }
    out
}

/// Offset in the control's CRLF text → offset in the LF text.
fn raw_to_lf(raw: &[u16], i: usize) -> usize {
    let i = i.min(raw.len());
    let crs = (0..i).filter(|&k| raw[k] == 13 && raw.get(k + 1) == Some(&10)).count();
    i - crs
}

/// Offset in the LF text → offset in the control's CRLF text.
fn lf_to_raw(raw: &[u16], i: usize) -> usize {
    let mut lf = 0;
    let mut k = 0;
    while k < raw.len() && lf < i {
        if raw[k] == 13 && raw.get(k + 1) == Some(&10) {
            k += 2;
        } else {
            k += 1;
        }
        lf += 1;
    }
    k
}

// ---------------------------------------------------------------------------

impl Editor {
    pub fn text16(&self) -> Vec<u16> {
        to_lf(&raw_text(self.edit))
    }

    pub fn text(&self) -> String {
        String::from_utf16_lossy(&self.text16())
    }

    pub fn selection(&self) -> (usize, usize) {
        let mut a: u32 = 0;
        let mut b: u32 = 0;
        unsafe {
            SendMessageW(self.edit, EM_GETSEL, &mut a as *mut u32 as WPARAM, &mut b as *mut u32 as LPARAM);
        }
        let raw = raw_text(self.edit);
        let (a, b) = (raw_to_lf(&raw, a as usize), raw_to_lf(&raw, b as usize));
        (a.min(b), a.max(b) - a.min(b))
    }

    pub fn set_selection(&self, start: usize, len: usize) {
        let raw = raw_text(self.edit);
        let a = lf_to_raw(&raw, start);
        let b = lf_to_raw(&raw, start + len);
        unsafe {
            SendMessageW(self.edit, EM_SETSEL, a, b as LPARAM);
            SendMessageW(self.edit, EM_SCROLLCARET, 0, 0);
        }
    }

    /// One undoable replacement, then the edit's selection.
    pub fn apply(&self, e: &Edit) {
        let raw = raw_text(self.edit);
        let a = lf_to_raw(&raw, e.start);
        let b = lf_to_raw(&raw, e.start + e.len);
        let text = {
            let mut t = to_crlf(&e.text);
            t.push(0);
            t
        };
        unsafe {
            SendMessageW(self.edit, EM_SETSEL, a, b as LPARAM);
            SendMessageW(self.edit, EM_REPLACESEL, 1, text.as_ptr() as LPARAM);
        }
        self.set_selection(e.sel_start, e.sel_len);
    }

    pub fn command(&self, cmd: Command) {
        if !self.editable.get() || self.preview.get() {
            return;
        }
        let t = self.text16();
        let (a, l) = self.selection();
        if let Some(e) = format::apply(cmd, &t, a, l) {
            self.apply(&e);
        }
    }

    pub fn insert(&self, text: &str) {
        let (a, l) = self.selection();
        let n = text.encode_utf16().count();
        self.apply(&Edit { start: a, len: l, text: text.to_string(), sel_start: a + n, sel_len: 0 });
    }

    pub fn set_text(&self, text: &str) {
        let mut t = to_crlf(text);
        t.push(0);
        self.quiet.set(true);
        unsafe {
            SetWindowTextW(self.edit, t.as_ptr());
            SendMessageW(self.edit, EM_EMPTYUNDOBUFFER, 0, 0);
        }
        self.quiet.set(false);
    }

    pub fn set_placeholder(&self, text: &str) {
        *self.placeholder.borrow_mut() = text.encode_utf16().collect();
        unsafe { InvalidateRect(self.edit, std::ptr::null(), 1) };
    }

    pub fn set_font_size(&self, size: f64) {
        let size = if size > 0.0 { size } else { 15.0 };
        let dpi = unsafe { GetDpiForSystem() }.max(96) as f64;
        let px = (size * dpi / 96.0).round() as i32;
        let face = wide("Segoe UI");
        let font = unsafe {
            CreateFontW(
                -px, 0, 0, 0, FW_NORMAL as i32, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32, CLEARTYPE_QUALITY as u32, FF_DONTCARE as u32, face.as_ptr(),
            )
        };
        if font.is_null() {
            return;
        }
        unsafe {
            SendMessageW(self.edit, WM_SETFONT, font as WPARAM, 1);
            let m = (PAD_X as usize) | ((PAD_X as usize) << 16);
            SendMessageW(self.edit, EM_SETMARGINS, EC_LEFTMARGIN | EC_RIGHTMARGIN, m as LPARAM);
        }
        let old = self.font.replace(font);
        if !old.is_null() {
            unsafe { DeleteObject(old) };
        }
    }

    /// No accent colour for a plain EDIT control (it has no styled runs).
    pub fn set_accent(&self, _r: f64, _g: f64, _b: f64) {}

    pub fn set_editable(&self, on: bool) {
        self.editable.set(on);
        let eff = on && !self.preview.get();
        unsafe { SendMessageW(self.edit, EM_SETREADONLY, (!eff) as WPARAM, 0) };
    }

    /// Reading mode: read-only (Windows shows the Markdown source either way).
    pub fn set_preview(&self, on: bool) {
        if self.preview.get() == on {
            return;
        }
        if on {
            self.focus(false);
        }
        self.preview.set(on);
        self.set_editable(self.editable.get());
    }

    pub fn focus(&self, on: bool) {
        unsafe {
            if on {
                SetFocus(self.edit);
            } else if GetFocus() == self.edit {
                SetFocus(std::ptr::null_mut());
            }
        }
    }

    /// The EDIT control has one level of undo, which EM_UNDO toggles (undo, then redo).
    pub fn undo(&self, _redo: bool) {
        unsafe { SendMessageW(self.edit, EM_UNDO, 0, 0) };
    }

    /// Return key: continue / end lists and quotes. true = handled.
    fn newline(&self) -> bool {
        let (a, l) = self.selection();
        if l != 0 {
            return false;
        }
        let t = self.text16();
        match format::newline(&t, a) {
            Some(e) => {
                self.apply(&e);
                true
            }
            None => false,
        }
    }

    fn post_change(&self) {
        if self.quiet.get() || self.on_change.get() == 0.0 || self.change_posted.get() {
            return;
        }
        self.change_posted.set(true);
        unsafe { PostMessageW(self.host, MSG_CHANGED, 0, 0) };
    }

    fn layout(&self) {
        unsafe {
            let mut r: RECT = std::mem::zeroed();
            GetClientRect(self.host, &mut r);
            let w = (r.right - r.left).max(0);
            let h = (r.bottom - r.top - 2 * PAD_Y).max(0);
            MoveWindow(self.edit, 0, PAD_Y, w, h, 1);
        }
    }

    fn paint_placeholder(&self) {
        let hint = self.placeholder.borrow();
        if hint.is_empty() || unsafe { GetWindowTextLengthW(self.edit) } > 0 || unsafe { GetFocus() } == self.edit {
            return;
        }
        unsafe {
            let dc: HDC = GetDC(self.edit);
            if dc.is_null() {
                return;
            }
            let mut r: RECT = std::mem::zeroed();
            SendMessageW(self.edit, EM_GETRECT, 0, &mut r as *mut RECT as LPARAM);
            let old = SelectObject(dc, self.font.get() as _);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, self.colors.hint);
            let mut text = hint.clone();
            DrawTextW(dc, text.as_mut_ptr(), text.len() as i32, &mut r, DT_LEFT | DT_WORDBREAK | DT_NOPREFIX);
            SelectObject(dc, old);
            ReleaseDC(self.edit, dc);
        }
    }
}

// ---------------------------------------------------------------------------
// Window procedures

fn ctrl_down() -> bool {
    unsafe { (GetKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0 && (GetKeyState(VK_MENU as i32) as u16 & 0x8000) == 0 }
}
fn shift_down() -> bool {
    unsafe { (GetKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0 }
}

unsafe extern "system" fn host_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            if let Some((_, ed)) = owner(hwnd) {
                ed.layout();
            }
            0
        }
        WM_ERASEBKGND => {
            if let Some((_, ed)) = owner(hwnd) {
                let mut r: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut r);
                FillRect(wp as HDC, &r, ed.brush);
                return 1;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            if let Some((_, ed)) = owner(hwnd) {
                let dc = wp as HDC;
                SetTextColor(dc, ed.colors.fg);
                SetBkColor(dc, ed.colors.bg);
                return ed.brush as LRESULT;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_COMMAND => {
            if ((wp >> 16) & 0xffff) as u32 == EN_CHANGE {
                if let Some((_, ed)) = owner(hwnd) {
                    ed.post_change();
                }
            }
            0
        }
        MSG_CHANGED | MSG_ACTION => {
            let Some((_, ed)) = owner(hwnd) else { return 0 };
            let cb = if msg == MSG_ACTION { ed.on_action.get() } else { ed.on_change.get() };
            if msg == MSG_CHANGED {
                ed.change_posted.set(false);
            }
            drop(ed);
            if cb != 0.0 {
                let arg = if msg == MSG_ACTION { wp as f64 } else { 0.0 };
                perry_ffi::call_value(cb, perry_ffi::JsThis::UNDEFINED, &[arg]);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    match msg {
        WM_KEYDOWN if ctrl_down() => {
            if let Some((_, ed)) = owner(hwnd) {
                let handled = match wp as u8 {
                    b'B' => {
                        ed.command(Command::Bold);
                        true
                    }
                    b'I' => {
                        ed.command(Command::Italic);
                        true
                    }
                    b'K' => {
                        ed.command(Command::Link);
                        true
                    }
                    b'A' => {
                        SendMessageW(hwnd, EM_SETSEL, 0, -1);
                        true
                    }
                    b'Y' => {
                        ed.undo(true);
                        true
                    }
                    b'Z' if shift_down() => {
                        ed.undo(true);
                        true
                    }
                    _ => false,
                };
                if handled {
                    ed.swallow_char.set(true);
                    return 0;
                }
            }
            DefSubclassProc(hwnd, msg, wp, lp)
        }
        WM_CHAR => {
            if let Some((_, ed)) = owner(hwnd) {
                if ed.swallow_char.replace(false) {
                    return 0;
                }
                if wp == 13 && !ctrl_down() && ed.editable.get() && !ed.preview.get() && ed.newline() {
                    return 0;
                }
            }
            DefSubclassProc(hwnd, msg, wp, lp)
        }
        WM_PAINT => {
            let r = DefSubclassProc(hwnd, msg, wp, lp);
            if let Some((_, ed)) = owner(hwnd) {
                ed.paint_placeholder();
            }
            r
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            let r = DefSubclassProc(hwnd, msg, wp, lp);
            InvalidateRect(hwnd, std::ptr::null(), 1);
            r
        }
        _ => DefSubclassProc(hwnd, msg, wp, lp),
    }
}

fn class_name() -> Vec<u16> {
    wide("SkelpoMarkdownEditorHost")
}

fn register_class() {
    if CLASS.with(|c| c.replace(true)) {
        return;
    }
    let name = class_name();
    unsafe {
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(host_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: GetModuleHandleW(std::ptr::null()),
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: name.as_ptr(),
        };
        RegisterClassW(&wc);
    }
}

// ---------------------------------------------------------------------------

pub fn create(size: f64) -> i64 {
    register_class();
    let id = NEXT_ID.with(|n| {
        let v = n.get();
        n.set(v + 1);
        v
    });
    let colors = palette();
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let class = class_name();
        // Parked under a message-only parent until Perry adds the widget to a container.
        let host = CreateWindowExW(
            0,
            class.as_ptr(),
            std::ptr::null(),
            WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN,
            0,
            0,
            400,
            300,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if host.is_null() {
            return 0;
        }
        let edit_class = wide("EDIT");
        let edit = CreateWindowExW(
            0,
            edit_class.as_ptr(),
            std::ptr::null(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32,
            0,
            PAD_Y,
            400,
            300 - 2 * PAD_Y,
            host,
            1 as _,
            hinst,
            std::ptr::null(),
        );
        if edit.is_null() {
            DestroyWindow(host);
            return 0;
        }
        SendMessageW(edit, EM_SETLIMITTEXT, 0, 0);
        SetWindowSubclass(edit, Some(edit_proc), 1, 0);
        let ed = Rc::new(Editor {
            host,
            edit,
            on_change: Cell::new(0.0),
            on_action: Cell::new(0.0),
            placeholder: RefCell::new(Vec::new()),
            font: Cell::new(std::ptr::null_mut()),
            brush: CreateSolidBrush(colors.bg),
            colors,
            preview: Cell::new(false),
            editable: Cell::new(true),
            quiet: Cell::new(false),
            change_posted: Cell::new(false),
            swallow_char: Cell::new(false),
        });
        EDITORS.with(|e| e.borrow_mut().insert(id, ed.clone()));
        OWNERS.with(|o| {
            let mut o = o.borrow_mut();
            o.insert(host as usize, id);
            o.insert(edit as usize, id);
        });
        ed.set_font_size(size);
        ed.layout();
    }
    id
}

/// No keyboard toolbar on Windows (the app draws its own formatting bar).
pub fn set_toolbar(_ed: &Editor, _spec: &str) {}

pub fn destroy(id: i64) {
    if let Some(ed) = EDITORS.with(|e| e.borrow_mut().remove(&id)) {
        OWNERS.with(|o| {
            let mut o = o.borrow_mut();
            o.remove(&(ed.host as usize));
            o.remove(&(ed.edit as usize));
        });
        unsafe {
            DestroyWindow(ed.host);
            let f = ed.font.get();
            if !f.is_null() {
                DeleteObject(f);
            }
            DeleteObject(ed.brush);
        }
    }
}
