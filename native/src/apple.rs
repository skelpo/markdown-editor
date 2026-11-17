//! UITextView (iOS) / NSTextView (macOS) host.
//!
//! The text view is the platform's own, so autocorrect, spell check,
//! dictation, IME composition, selection handles, the loupe, Writing Tools,
//! drag and drop and undo all keep working. On every change the Markdown
//! scanner restyles the text storage (attributes only, the characters are
//! never touched). Formatting commands are applied as single undoable
//! replacements.
//!
//! Classes are built at runtime with the Objective-C runtime so one code path
//! serves both UIKit and AppKit.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::CStr;
use std::rc::Rc;

use objc2::encode::{Encode, Encoding};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel};
use objc2::{msg_send, sel};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSRange, NSString};

use crate::format::{self, Command, Edit};
use crate::markdown::{self, Block, Color, Style, BOLD, ITALIC, MONO, STRIKE};

const IOS: bool = cfg!(target_os = "ios");

#[repr(C)]
#[derive(Clone, Copy)]
struct EdgeInsets {
    top: f64,
    left: f64,
    bottom: f64,
    right: f64,
}
unsafe impl Encode for EdgeInsets {
    const ENCODING: Encoding = Encoding::Struct("UIEdgeInsets", &[f64::ENCODING, f64::ENCODING, f64::ENCODING, f64::ENCODING]);
}

type Obj = *mut AnyObject;

fn cls(name: &CStr) -> &'static AnyClass {
    AnyClass::get(name).unwrap_or_else(|| panic!("class {name:?} missing"))
}
fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}
fn nil() -> Obj {
    std::ptr::null_mut()
}

// ---------------------------------------------------------------------------
// Editor registry

pub struct Editor {
    pub text_view: Retained<AnyObject>,
    /// The view handed to Perry's embedNSView (the scroll view on macOS).
    pub root: Retained<AnyObject>,
    delegate: Retained<AnyObject>,
    placeholder: RefCell<Option<Retained<AnyObject>>>,
    pub on_change: Cell<f64>,
    pub on_action: Cell<f64>,
    size: Cell<f64>,
    accent: Cell<(f64, f64, f64)>,
    attrs: RefCell<HashMap<Style, Retained<AnyObject>>>,
    styling: Cell<bool>,
    preview: Cell<bool>,
    editable: Cell<bool>,
}

thread_local! {
    static EDITORS: RefCell<HashMap<i64, Rc<Editor>>> = RefCell::new(HashMap::new());
    /// text view / delegate / toolbar-button object address → editor id
    static OWNERS: RefCell<HashMap<usize, i64>> = RefCell::new(HashMap::new());
    static NEXT_ID: Cell<i64> = const { Cell::new(1) };
}

pub fn get(id: i64) -> Option<Rc<Editor>> {
    EDITORS.with(|e| e.borrow().get(&id).cloned())
}
fn owner(obj: *const AnyObject) -> Option<Rc<Editor>> {
    let id = OWNERS.with(|o| o.borrow().get(&(obj as usize)).copied())?;
    get(id)
}

/// GC roots: the JS callbacks each editor holds.
pub fn scan_roots(visitor: &mut perry_ffi::GcRootVisitor<'_>) {
    EDITORS.with(|e| {
        for ed in e.borrow().values() {
            // SAFETY: single-threaded (main thread), no outstanding borrows of
            // these cells while the GC runs.
            unsafe {
                visitor.visit_nanbox_f64_slot(&mut *ed.on_change.as_ptr());
                visitor.visit_nanbox_f64_slot(&mut *ed.on_action.as_ptr());
            }
        }
    });
}

// ---------------------------------------------------------------------------
// JS callbacks, always on a later main-queue turn (never inside UIKit/AppKit
// event delivery).

extern "C" {
    static _dispatch_main_q: std::ffi::c_void;
    fn dispatch_async_f(q: *const std::ffi::c_void, ctx: *mut std::ffi::c_void, f: unsafe extern "C" fn(*mut std::ffi::c_void));
}

struct Pending {
    id: i64,
    action: bool,
    arg: f64,
}

unsafe extern "C" fn deliver(ctx: *mut std::ffi::c_void) {
    let p = Box::from_raw(ctx as *mut Pending);
    let _ = std::panic::catch_unwind(|| {
        let Some(ed) = get(p.id) else { return };
        let cb = if p.action { ed.on_action.get() } else { ed.on_change.get() };
        if cb != 0.0 {
            drop(ed);
            perry_ffi::call_value(cb, perry_ffi::JsThis::UNDEFINED, &[p.arg]);
        }
    });
}

fn post(id: i64, action: bool, arg: f64) {
    let ctx = Box::into_raw(Box::new(Pending { id, action, arg }));
    unsafe { dispatch_async_f(&_dispatch_main_q as *const _, ctx as *mut _, deliver) };
}

fn id_of(ed: &Editor) -> i64 {
    let key = Retained::as_ptr(&ed.text_view) as usize;
    OWNERS.with(|o| o.borrow().get(&key).copied().unwrap_or(0))
}

// ---------------------------------------------------------------------------
// Fonts, colours, attributes

fn font_class() -> &'static AnyClass {
    if IOS {
        cls(c"UIFont")
    } else {
        cls(c"NSFont")
    }
}
fn color_class() -> &'static AnyClass {
    if IOS {
        cls(c"UIColor")
    } else {
        cls(c"NSColor")
    }
}

unsafe fn system_font(size: f64, weight: f64, mono: bool) -> Obj {
    if mono {
        msg_send![font_class(), monospacedSystemFontOfSize: size, weight: weight]
    } else {
        msg_send![font_class(), systemFontOfSize: size, weight: weight]
    }
}

unsafe fn with_italic(font: Obj, size: f64) -> Obj {
    let d: Obj = msg_send![font, fontDescriptor];
    if d.is_null() {
        return font;
    }
    let traits: u32 = msg_send![d, symbolicTraits];
    let d2: Obj = msg_send![d, fontDescriptorWithSymbolicTraits: traits | 1];
    if d2.is_null() {
        return font;
    }
    let f: Obj = msg_send![font_class(), fontWithDescriptor: d2, size: size];
    if f.is_null() {
        font
    } else {
        f
    }
}

unsafe fn named_color(c: Color, accent: (f64, f64, f64)) -> Obj {
    let k = color_class();
    match c {
        Color::Text => msg_send![k, labelColor],
        Color::Muted => msg_send![k, secondaryLabelColor],
        Color::Faint => msg_send![k, tertiaryLabelColor],
        Color::Accent => {
            if IOS {
                msg_send![k, colorWithRed: accent.0, green: accent.1, blue: accent.2, alpha: 1.0f64]
            } else {
                msg_send![k, colorWithSRGBRed: accent.0, green: accent.1, blue: accent.2, alpha: 1.0f64]
            }
        }
    }
}

unsafe fn code_bg() -> Obj {
    if IOS {
        msg_send![cls(c"UIColor"), tertiarySystemFillColor]
    } else {
        msg_send![cls(c"NSColor"), quaternaryLabelColor]
    }
}

fn heading_scale(level: u8) -> f64 {
    match level {
        1 => 1.6,
        2 => 1.35,
        3 => 1.17,
        _ => 1.05,
    }
}

impl Editor {
    unsafe fn attributes(&self, st: Style) -> Retained<AnyObject> {
        if let Some(d) = self.attrs.borrow().get(&st) {
            return d.clone();
        }
        let base = self.size.get();
        let (size, mut weight) = match st.block {
            Block::Heading(l) => (base * heading_scale(l), if l <= 2 { 0.4 } else { 0.3 }),
            _ => (base, 0.0),
        };
        let mono = st.flags & MONO != 0;
        if st.flags & BOLD != 0 && weight < 0.3 {
            weight = 0.4;
        }
        // Reading mode collapses markers (and rule lines) to nothing.
        let hidden = self.preview.get() && (st.color == Color::Faint || st.block == Block::Rule);
        let size = if hidden { 0.01 } else if mono { size * 0.9 } else { size };
        let mut font = system_font(size, weight, mono);
        if st.flags & ITALIC != 0 {
            font = with_italic(font, size);
        }

        let dict: Obj = msg_send![cls(c"NSMutableDictionary"), new];
        let _: () = msg_send![dict, setObject: font, forKey: &*ns("NSFont")];
        let fg: Obj = if hidden { msg_send![color_class(), clearColor] } else { named_color(st.color, self.accent.get()) };
        let _: () = msg_send![dict, setObject: fg, forKey: &*ns("NSColor")];
        if st.code_bg && !hidden {
            let _: () = msg_send![dict, setObject: code_bg(), forKey: &*ns("NSBackgroundColor")];
        }
        if st.flags & STRIKE != 0 {
            let one: Obj = msg_send![cls(c"NSNumber"), numberWithInteger: 1isize];
            let _: () = msg_send![dict, setObject: one, forKey: &*ns("NSStrikethrough")];
        }

        let ps: Obj = msg_send![cls(c"NSMutableParagraphStyle"), new];
        let _: () = msg_send![ps, setLineSpacing: base * 0.28];
        match st.block {
            Block::Heading(l) => {
                let _: () = msg_send![ps, setParagraphSpacingBefore: base * if l <= 2 { 0.7 } else { 0.4 }];
                let _: () = msg_send![ps, setLineSpacing: base * 0.1];
            }
            Block::List(n) => {
                // Hanging indent so wrapped lines align with the item text.
                let probe = ns(&"0".repeat(n as usize));
                let measure: Obj = msg_send![cls(c"NSMutableDictionary"), new];
                let _: () = msg_send![measure, setObject: system_font(base, 0.0, false), forKey: &*ns("NSFont")];
                let sz: CGSize = msg_send![&*probe, sizeWithAttributes: measure];
                let _: () = msg_send![ps, setHeadIndent: sz.width];
                let _: () = msg_send![measure, release];
            }
            Block::Code => {
                let _: () = msg_send![ps, setLineSpacing: 0.0f64];
            }
            Block::Quote if self.preview.get() => {
                let _: () = msg_send![ps, setHeadIndent: base];
                let _: () = msg_send![ps, setFirstLineHeadIndent: base];
            }
            _ => {}
        }
        let _: () = msg_send![dict, setObject: ps, forKey: &*ns("NSParagraphStyle")];
        let _: () = msg_send![ps, release];

        let d = Retained::from_raw(dict).expect("dict");
        self.attrs.borrow_mut().insert(st, d.clone());
        d
    }

    fn base_style() -> Style {
        Style { flags: 0, color: Color::Text, code_bg: false, block: Block::Normal }
    }

    pub fn text16(&self) -> Vec<u16> {
        self.text().encode_utf16().collect()
    }

    pub fn text(&self) -> String {
        unsafe {
            let storage: Obj = msg_send![&*self.text_view, textStorage];
            let s: *mut NSString = msg_send![storage, string];
            if s.is_null() {
                String::new()
            } else {
                (*s).to_string()
            }
        }
    }

    pub fn selection(&self) -> (usize, usize) {
        let r: NSRange = unsafe { msg_send![&*self.text_view, selectedRange] };
        (r.location, r.length)
    }

    pub fn set_selection(&self, start: usize, len: usize) {
        unsafe {
            let r = NSRange::new(start, len);
            let _: () = msg_send![&*self.text_view, setSelectedRange: r];
            let _: () = msg_send![&*self.text_view, scrollRangeToVisible: r];
        }
    }

    fn composing(&self) -> bool {
        unsafe {
            if IOS {
                let r: Obj = msg_send![&*self.text_view, markedTextRange];
                !r.is_null()
            } else {
                let b: Bool = msg_send![&*self.text_view, hasMarkedText];
                b.as_bool()
            }
        }
    }

    /// Re-apply Markdown attributes to the whole text.
    pub fn restyle(&self) {
        if self.styling.get() || self.composing() {
            return;
        }
        self.styling.set(true);
        let t = self.text16();
        let runs = markdown::scan(&t);
        unsafe {
            let storage: Obj = msg_send![&*self.text_view, textStorage];
            let _: () = msg_send![storage, beginEditing];
            for r in &runs {
                if r.len == 0 {
                    continue;
                }
                let d = self.attributes(r.style);
                let _: () = msg_send![storage, setAttributes: &*d, range: NSRange::new(r.start, r.len)];
            }
            let _: () = msg_send![storage, endEditing];
            let base = self.attributes(Self::base_style());
            let _: () = msg_send![&*self.text_view, setTypingAttributes: &*base];
            if let Some(p) = self.placeholder.borrow().as_ref() {
                let _: () = msg_send![&**p, setHidden: Bool::new(!t.is_empty())];
            }
        }
        self.styling.set(false);
    }

    /// Apply an edit as one undoable replacement.
    pub fn apply(&self, e: &Edit) {
        unsafe {
            let tv = &*self.text_view;
            let s = ns(&e.text);
            if IOS {
                let begin: Obj = msg_send![tv, beginningOfDocument];
                let p1: Obj = msg_send![tv, positionFromPosition: begin, offset: e.start as isize];
                let p2: Obj = msg_send![tv, positionFromPosition: begin, offset: (e.start + e.len) as isize];
                if p1.is_null() || p2.is_null() {
                    return;
                }
                let range: Obj = msg_send![tv, textRangeFromPosition: p1, toPosition: p2];
                let _: () = msg_send![tv, replaceRange: range, withText: &*s];
            } else {
                let r = NSRange::new(e.start, e.len);
                let ok: Bool = msg_send![tv, shouldChangeTextInRange: r, replacementString: &*s];
                if !ok.as_bool() {
                    return;
                }
                let storage: Obj = msg_send![tv, textStorage];
                let _: () = msg_send![storage, replaceCharactersInRange: r, withString: &*s];
                let _: () = msg_send![tv, didChangeText];
            }
        }
        self.set_selection(e.sel_start, e.sel_len);
        self.changed();
    }

    pub fn command(&self, cmd: Command) {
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
        unsafe {
            let s = ns(text);
            if IOS {
                let _: () = msg_send![&*self.text_view, setText: &*s];
            } else {
                let _: () = msg_send![&*self.text_view, setString: &*s];
            }
            let um: Obj = msg_send![&*self.text_view, undoManager];
            if !um.is_null() {
                let _: () = msg_send![um, removeAllActions];
            }
        }
        self.restyle();
    }

    fn changed(&self) {
        self.restyle();
        let id = id_of(self);
        if id != 0 && self.on_change.get() != 0.0 {
            post(id, false, 0.0);
        }
    }

    pub fn set_font_size(&self, size: f64) {
        self.size.set(size.max(8.0));
        self.attrs.borrow_mut().clear();
        self.restyle();
    }

    pub fn set_accent(&self, r: f64, g: f64, b: f64) {
        self.accent.set((r, g, b));
        self.attrs.borrow_mut().clear();
        unsafe {
            let c = named_color(Color::Accent, (r, g, b));
            if IOS {
                let _: () = msg_send![&*self.text_view, setTintColor: c];
            } else {
                let _: () = msg_send![&*self.text_view, setInsertionPointColor: c];
            }
        }
        self.restyle();
    }

    pub fn set_editable(&self, on: bool) {
        self.editable.set(on);
        let eff = on && !self.preview.get();
        unsafe {
            let _: () = msg_send![&*self.text_view, setEditable: Bool::new(eff)];
        }
    }

    pub fn set_preview(&self, on: bool) {
        if self.preview.get() == on {
            return;
        }
        if on {
            self.focus(false);
        }
        self.preview.set(on);
        self.set_editable(self.editable.get());
        self.attrs.borrow_mut().clear();
        self.restyle();
    }

    pub fn focus(&self, on: bool) {
        unsafe {
            if IOS {
                if on {
                    let _: Bool = msg_send![&*self.text_view, becomeFirstResponder];
                } else {
                    let _: Bool = msg_send![&*self.text_view, resignFirstResponder];
                }
            } else {
                let w: Obj = msg_send![&*self.text_view, window];
                if !w.is_null() {
                    let target: Obj = if on { Retained::as_ptr(&self.text_view) as Obj } else { nil() };
                    let _: Bool = msg_send![w, makeFirstResponder: target];
                }
            }
        }
    }

    pub fn undo(&self, redo: bool) {
        unsafe {
            let um: Obj = msg_send![&*self.text_view, undoManager];
            if um.is_null() {
                return;
            }
            if redo {
                let ok: Bool = msg_send![um, canRedo];
                if ok.as_bool() {
                    let _: () = msg_send![um, redo];
                }
            } else {
                let ok: Bool = msg_send![um, canUndo];
                if ok.as_bool() {
                    let _: () = msg_send![um, undo];
                }
            }
        }
        self.changed();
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

    pub fn set_placeholder(&self, text: &str) {
        unsafe {
            if IOS {
                let lbl = self.placeholder.borrow().clone();
                let lbl = match lbl {
                    Some(l) => l,
                    None => {
                        let l: Obj = msg_send![cls(c"UILabel"), new];
                        let _: () = msg_send![l, setNumberOfLines: 0isize];
                        let _: () = msg_send![l, setUserInteractionEnabled: Bool::NO];
                        let _: () = msg_send![&*self.text_view, addSubview: l];
                        let r = Retained::from_raw(l).unwrap();
                        *self.placeholder.borrow_mut() = Some(r.clone());
                        r
                    }
                };
                let s = ns(text);
                let _: () = msg_send![&*lbl, setText: &*s];
                let f = system_font(self.size.get(), 0.0, false);
                let _: () = msg_send![&*lbl, setFont: f];
                let c: Obj = msg_send![cls(c"UIColor"), placeholderTextColor];
                let _: () = msg_send![&*lbl, setTextColor: c];
                let inset: EdgeInsets = msg_send![&*self.text_view, textContainerInset];
                let tc: Obj = msg_send![&*self.text_view, textContainer];
                let pad: f64 = msg_send![tc, lineFragmentPadding];
                let _: () = msg_send![&*lbl, sizeToFit];
                let fr: CGRect = msg_send![&*lbl, frame];
                let _: () = msg_send![&*lbl, setFrame: CGRect::new(CGPoint::new(inset.left + pad, inset.top), fr.size)];
                let empty = self.text().is_empty();
                let _: () = msg_send![&*lbl, setHidden: Bool::new(!empty)];
            } else {
                let tv = &*self.text_view;
                let ok: Bool = msg_send![tv, respondsToSelector: sel!(setPlaceholderString:)];
                if ok.as_bool() {
                    let s = ns(text);
                    let _: () = msg_send![tv, setPlaceholderString: &*s];
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Toolbar (iOS keyboard accessory)

/// Toolbar item names → (command code, SF Symbol or text title).
fn toolbar_item(name: &str) -> Option<(i64, &'static str, bool)> {
    Some(match name {
        "h1" => (11, "H1", false),
        "h2" => (12, "H2", false),
        "h3" => (13, "H3", false),
        "bold" => (1, "bold", true),
        "italic" => (2, "italic", true),
        "strike" => (3, "strikethrough", true),
        "code" => (4, "chevron.left.forwardslash.chevron.right", true),
        "bullet" => (20, "list.bullet", true),
        "numbered" => (21, "list.number", true),
        "task" => (22, "checklist", true),
        "quote" => (23, "text.quote", true),
        "codeblock" => (30, "curlybraces", true),
        "link" => (31, "link", true),
        "rule" => (32, "minus", true),
        "undo" => (90, "arrow.uturn.backward", true),
        "redo" => (91, "arrow.uturn.forward", true),
        _ => return None,
    })
}

pub const DEFAULT_TOOLBAR: &str = "h2,h3,bold,italic,link,bullet,numbered,quote,code,strike,task,rule,undo,redo";

/// `spec`: comma-separated item names; `action:<sf-symbol>:<code>` adds a
/// button that calls onAction(code) instead (e.g. `action:photo:1`).
pub fn set_toolbar(ed: &Editor, spec: &str) {
    if !IOS {
        return;
    }
    unsafe {
        let tv = &*ed.text_view;
        if spec.is_empty() {
            let _: () = msg_send![tv, setInputAccessoryView: nil()];
            let _: () = msg_send![tv, reloadInputViews];
            return;
        }
        let h = 46.0;
        let w = 390.0;
        let bar: Obj = msg_send![cls(c"UIInputView"), alloc];
        let bar: Obj = msg_send![bar, initWithFrame: CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, h)), inputViewStyle: 1isize];
        let _: () = msg_send![bar, setAutoresizingMask: 2usize];
        let scroll: Obj = msg_send![cls(c"UIScrollView"), new];
        let _: () = msg_send![scroll, setFrame: CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w - 52.0, h))];
        let _: () = msg_send![scroll, setAutoresizingMask: 2usize | 16usize];
        let _: () = msg_send![scroll, setShowsHorizontalScrollIndicator: Bool::NO];
        let _: () = msg_send![bar, addSubview: scroll];

        let label: Obj = msg_send![cls(c"UIColor"), labelColor];
        let cfg: Obj = msg_send![cls(c"UIImageSymbolConfiguration"), configurationWithPointSize: 17.0f64, weight: 4isize];
        let mut x = 4.0;
        let bw = 44.0;
        let add = |parent: Obj, x: f64, code: i64, sym: &str, symbol: bool| {
            let b: Obj = msg_send![cls(c"UIButton"), buttonWithType: 1isize];
            if symbol {
                let img: Obj = msg_send![cls(c"UIImage"), systemImageNamed: &*ns(sym), withConfiguration: cfg];
                let _: () = msg_send![b, setImage: img, forState: 0usize];
            } else {
                let _: () = msg_send![b, setTitle: &*ns(sym), forState: 0usize];
                let tl: Obj = msg_send![b, titleLabel];
                let _: () = msg_send![tl, setFont: system_font(16.0, 0.4, false)];
            }
            let _: () = msg_send![b, setTintColor: label];
            let _: () = msg_send![b, setTitleColor: label, forState: 0usize];
            let _: () = msg_send![b, setTag: code as isize];
            let _: () = msg_send![b, setFrame: CGRect::new(CGPoint::new(x, 1.0), CGSize::new(bw, h - 2.0))];
            let _: () = msg_send![b, addTarget: &*ed.delegate, action: sel!(mdToolbar:), forControlEvents: 64usize];
            let _: () = msg_send![parent, addSubview: b];
        };
        for item in spec.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
            if let Some(rest) = item.strip_prefix("action:") {
                let mut parts = rest.rsplitn(2, ':');
                let code: i64 = parts.next().and_then(|c| c.parse().ok()).unwrap_or(0);
                let sym = parts.next().unwrap_or("star");
                add(scroll, x, 1000 + code, sym, true);
            } else if let Some((code, sym, symbol)) = toolbar_item(item) {
                add(scroll, x, code, sym, symbol);
            } else {
                continue;
            }
            x += bw;
        }
        let _: () = msg_send![scroll, setContentSize: CGSize::new(x + 4.0, h)];

        // Dismiss button, pinned right, with a hairline divider.
        let div: Obj = msg_send![cls(c"UIView"), new];
        let sep: Obj = msg_send![cls(c"UIColor"), separatorColor];
        let _: () = msg_send![div, setBackgroundColor: sep];
        let _: () = msg_send![div, setFrame: CGRect::new(CGPoint::new(w - 52.0, 10.0), CGSize::new(0.5, h - 20.0))];
        let _: () = msg_send![div, setAutoresizingMask: 1usize];
        let _: () = msg_send![bar, addSubview: div];
        let done: Obj = msg_send![cls(c"UIButton"), buttonWithType: 1isize];
        let img: Obj = msg_send![cls(c"UIImage"), systemImageNamed: &*ns("keyboard.chevron.compact.down"), withConfiguration: cfg];
        let _: () = msg_send![done, setImage: img, forState: 0usize];
        let _: () = msg_send![done, setTintColor: label];
        let _: () = msg_send![done, setTag: 99isize];
        let _: () = msg_send![done, setFrame: CGRect::new(CGPoint::new(w - 50.0, 1.0), CGSize::new(48.0, h - 2.0))];
        let _: () = msg_send![done, setAutoresizingMask: 1usize];
        let _: () = msg_send![done, addTarget: &*ed.delegate, action: sel!(mdToolbar:), forControlEvents: 64usize];
        let _: () = msg_send![bar, addSubview: done];

        let _: () = msg_send![tv, setInputAccessoryView: bar];
        let _: () = msg_send![tv, reloadInputViews];
        let _: () = msg_send![scroll, release];
        let _: () = msg_send![div, release];
        let _: () = msg_send![bar, release];
    }
}

fn run_code(ed: &Editor, code: i64) {
    match code {
        90 => ed.undo(false),
        91 => ed.undo(true),
        99 => ed.focus(false),
        c if c >= 1000 => {
            let id = id_of(ed);
            if id != 0 {
                post(id, true, (c - 1000) as f64);
            }
        }
        c => {
            if let Some(cmd) = Command::from_code(c as i32) {
                ed.command(cmd);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Runtime classes

extern "C" fn d_text_view_did_change(this: &AnyObject, _: Sel, _tv: Obj) {
    if let Some(ed) = owner(this) {
        ed.changed();
    }
}

extern "C" fn d_text_did_change(this: &AnyObject, _: Sel, _note: Obj) {
    if let Some(ed) = owner(this) {
        if !ed.styling.get() {
            ed.changed();
        }
    }
}

/// iOS: textView:shouldChangeTextInRange:replacementText:
extern "C" fn d_should_change(this: &AnyObject, _: Sel, _tv: Obj, range: NSRange, text: *mut NSString) -> Bool {
    let Some(ed) = owner(this) else { return Bool::YES };
    if range.length == 0 && !text.is_null() && unsafe { (*text).to_string() } == "\n" && ed.newline() {
        return Bool::NO;
    }
    Bool::YES
}

/// macOS: textView:doCommandBySelector:
extern "C" fn d_do_command(this: &AnyObject, _: Sel, _tv: Obj, cmd: Sel) -> Bool {
    let Some(ed) = owner(this) else { return Bool::NO };
    if cmd == sel!(insertNewline:) {
        return Bool::new(ed.newline());
    }
    Bool::NO
}

extern "C" fn d_toolbar(this: &AnyObject, _: Sel, sender: Obj) {
    let Some(ed) = owner(this) else { return };
    let tag: isize = unsafe { msg_send![sender, tag] };
    run_code(&ed, tag as i64);
}

extern "C" fn tv_bold(this: &AnyObject, _: Sel, _s: Obj) {
    if let Some(ed) = owner(this) {
        ed.command(Command::Bold);
    }
}
extern "C" fn tv_italic(this: &AnyObject, _: Sel, _s: Obj) {
    if let Some(ed) = owner(this) {
        ed.command(Command::Italic);
    }
}
extern "C" fn tv_link(this: &AnyObject, _: Sel, _s: Obj) {
    if let Some(ed) = owner(this) {
        ed.command(Command::Link);
    }
}

/// iOS hardware keyboard: ⌘B ⌘I ⌘K on top of UITextView's own commands.
extern "C" fn tv_key_commands(this: &AnyObject, _: Sel) -> Obj {
    unsafe {
        let sup: Obj = msg_send![super(this, cls(c"UITextView")), keyCommands];
        let arr: Obj = msg_send![cls(c"NSMutableArray"), array];
        if !sup.is_null() {
            let _: () = msg_send![arr, addObjectsFromArray: sup];
        }
        for (key, s) in [("b", sel!(mdBold:)), ("i", sel!(mdItalic:)), ("k", sel!(mdLink:))] {
            let kc: Obj = msg_send![cls(c"UIKeyCommand"), keyCommandWithInput: &*ns(key), modifierFlags: 1usize << 20, action: s];
            let _: () = msg_send![kc, setWantsPriorityOverSystemBehavior: Bool::YES];
            let _: () = msg_send![arr, addObject: kc];
        }
        arr
    }
}

/// macOS: ⌘B ⌘I ⌘K.
extern "C" fn tv_perform_key_equivalent(this: &AnyObject, _: Sel, event: Obj) -> Bool {
    unsafe {
        let flags: usize = msg_send![event, modifierFlags];
        let mask = flags & ((1 << 17) | (1 << 18) | (1 << 19) | (1 << 20));
        if mask == 1 << 20 {
            let chars: *mut NSString = msg_send![event, charactersIgnoringModifiers];
            if !chars.is_null() {
                let cmd = match (*chars).to_string().as_str() {
                    "b" => Some(Command::Bold),
                    "i" => Some(Command::Italic),
                    "k" => Some(Command::Link),
                    _ => None,
                };
                if let (Some(cmd), Some(ed)) = (cmd, owner(this)) {
                    let first: Obj = {
                        let w: Obj = msg_send![this, window];
                        if w.is_null() {
                            nil()
                        } else {
                            msg_send![w, firstResponder]
                        }
                    };
                    if first as *const AnyObject == this as *const AnyObject {
                        ed.command(cmd);
                        return Bool::YES;
                    }
                }
            }
        }
        msg_send![super(this, cls(c"NSTextView")), performKeyEquivalent: event]
    }
}

fn delegate_class() -> &'static AnyClass {
    if let Some(c) = AnyClass::get(c"SkelpoMarkdownEditorDelegate") {
        return c;
    }
    let mut b = ClassBuilder::new(c"SkelpoMarkdownEditorDelegate", cls(c"NSObject")).unwrap();
    unsafe {
        b.add_method(sel!(textViewDidChange:), d_text_view_did_change as extern "C" fn(_, _, _));
        b.add_method(sel!(textDidChange:), d_text_did_change as extern "C" fn(_, _, _));
        b.add_method(sel!(textView:shouldChangeTextInRange:replacementText:), d_should_change as extern "C" fn(_, _, _, _, _) -> _);
        b.add_method(sel!(textView:doCommandBySelector:), d_do_command as extern "C" fn(_, _, _, _) -> _);
        b.add_method(sel!(mdToolbar:), d_toolbar as extern "C" fn(_, _, _));
    }
    b.register()
}

fn text_view_class() -> &'static AnyClass {
    if let Some(c) = AnyClass::get(c"SkelpoMarkdownTextView") {
        return c;
    }
    let sup = if IOS { cls(c"UITextView") } else { cls(c"NSTextView") };
    let mut b = ClassBuilder::new(c"SkelpoMarkdownTextView", sup).unwrap();
    unsafe {
        b.add_method(sel!(mdBold:), tv_bold as extern "C" fn(_, _, _));
        b.add_method(sel!(mdItalic:), tv_italic as extern "C" fn(_, _, _));
        b.add_method(sel!(mdLink:), tv_link as extern "C" fn(_, _, _));
        if IOS {
            b.add_method(sel!(keyCommands), tv_key_commands as extern "C" fn(_, _) -> _);
        } else {
            b.add_method(sel!(performKeyEquivalent:), tv_perform_key_equivalent as extern "C" fn(_, _, _) -> _);
        }
    }
    b.register()
}

// ---------------------------------------------------------------------------
// Construction

pub fn create(size: f64) -> i64 {
    let id = NEXT_ID.with(|n| {
        let v = n.get();
        n.set(v + 1);
        v
    });
    unsafe {
        let delegate: Obj = msg_send![delegate_class(), new];
        let tv: Obj;
        let root: Obj;
        if IOS {
            tv = msg_send![text_view_class(), new];
            let clear: Obj = msg_send![cls(c"UIColor"), clearColor];
            let _: () = msg_send![tv, setBackgroundColor: clear];
            let _: () = msg_send![tv, setTextContainerInset: EdgeInsets { top: 12.0, left: 12.0, bottom: 24.0, right: 12.0 }];
            let _: () = msg_send![tv, setAlwaysBounceVertical: Bool::YES];
            let _: () = msg_send![tv, setKeyboardDismissMode: 2isize];
            let _: () = msg_send![tv, setSmartDashesType: 1isize];
            let _: () = msg_send![tv, setSmartQuotesType: 1isize];
            let _: () = msg_send![tv, setAllowsEditingTextAttributes: Bool::NO];
            let _: () = msg_send![tv, setDelegate: delegate];
            root = tv;
            let _: () = msg_send![root, retain];
        } else {
            let sv: Obj = msg_send![cls(c"NSScrollView"), new];
            let _: () = msg_send![sv, setHasVerticalScroller: Bool::YES];
            let _: () = msg_send![sv, setAutohidesScrollers: Bool::YES];
            let _: () = msg_send![sv, setDrawsBackground: Bool::NO];
            let _: () = msg_send![sv, setBorderType: 0usize];
            let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(480.0, 320.0));
            let t: Obj = msg_send![text_view_class(), alloc];
            tv = msg_send![t, initWithFrame: frame];
            let _: () = msg_send![tv, setMinSize: CGSize::new(0.0, 0.0)];
            let _: () = msg_send![tv, setMaxSize: CGSize::new(1.0e7, 1.0e7)];
            let _: () = msg_send![tv, setVerticallyResizable: Bool::YES];
            let _: () = msg_send![tv, setHorizontallyResizable: Bool::NO];
            let _: () = msg_send![tv, setAutoresizingMask: 2usize];
            let tc: Obj = msg_send![tv, textContainer];
            let _: () = msg_send![tc, setWidthTracksTextView: Bool::YES];
            let _: () = msg_send![tc, setContainerSize: CGSize::new(480.0, 1.0e7)];
            let _: () = msg_send![tv, setRichText: Bool::YES];
            let _: () = msg_send![tv, setImportsGraphics: Bool::NO];
            let _: () = msg_send![tv, setAllowsUndo: Bool::YES];
            let _: () = msg_send![tv, setDrawsBackground: Bool::NO];
            let _: () = msg_send![tv, setTextContainerInset: CGSize::new(10.0, 14.0)];
            let _: () = msg_send![tv, setAutomaticQuoteSubstitutionEnabled: Bool::NO];
            let _: () = msg_send![tv, setAutomaticDashSubstitutionEnabled: Bool::NO];
            let _: () = msg_send![tv, setContinuousSpellCheckingEnabled: Bool::YES];
            let _: () = msg_send![tv, setUsesFindBar: Bool::YES];
            let _: () = msg_send![tv, setIncrementalSearchingEnabled: Bool::YES];
            let _: () = msg_send![tv, setDelegate: delegate];
            let _: () = msg_send![sv, setDocumentView: tv];
            root = sv;
        }

        let ed = Editor {
            text_view: Retained::from_raw(tv).unwrap(),
            root: Retained::from_raw(root).unwrap(),
            delegate: Retained::from_raw(delegate).unwrap(),
            placeholder: RefCell::new(None),
            on_change: Cell::new(0.0),
            on_action: Cell::new(0.0),
            size: Cell::new(if size > 0.0 { size } else if IOS { 17.0 } else { 15.0 }),
            accent: Cell::new((0.0, 0.48, 1.0)),
            attrs: RefCell::new(HashMap::new()),
            styling: Cell::new(false),
            preview: Cell::new(false),
            editable: Cell::new(true),
        };
        OWNERS.with(|o| {
            let mut o = o.borrow_mut();
            o.insert(Retained::as_ptr(&ed.text_view) as usize, id);
            o.insert(Retained::as_ptr(&ed.delegate) as usize, id);
        });
        let ed = Rc::new(ed);
        EDITORS.with(|e| e.borrow_mut().insert(id, ed.clone()));
        ed.set_accent(0.0, 0.48, 1.0);
        if IOS {
            set_toolbar(&ed, DEFAULT_TOOLBAR);
        }
    }
    id
}

pub fn destroy(id: i64) {
    if let Some(ed) = EDITORS.with(|e| e.borrow_mut().remove(&id)) {
        OWNERS.with(|o| {
            let mut o = o.borrow_mut();
            o.remove(&(Retained::as_ptr(&ed.text_view) as usize));
            o.remove(&(Retained::as_ptr(&ed.delegate) as usize));
        });
        unsafe {
            let _: () = msg_send![&*ed.text_view, setDelegate: nil()];
        }
    }
}
