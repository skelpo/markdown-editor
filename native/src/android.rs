//! Android host: `com.skelpo.markdown.MarkdownEditorView` (Kotlin, shipped in
//! `android/` and compiled into the APK by Perry) does the view work; this
//! side owns the editor registry, the JS callbacks, and the shared Markdown
//! logic (`markdown::scan` for styling, `format` for commands and list
//! continuation), exposed to Kotlin through `RegisterNatives`.
//!
//! Every entry point runs on a thread the JVM already knows (Perry calls JS
//! from the UI thread or its `perry-native` Java thread), so `FindClass`
//! resolves app classes.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use jni::objects::{GlobalRef, JClass, JObject, JString, JValue};
use jni::sys::{jboolean, jint, jintArray, jlong, jstring};
use jni::{JNIEnv, JavaVM, NativeMethod};

use crate::format::{self, Command, Edit};
use crate::markdown::{self, Block, Color};

const VIEW_CLASS: &str = "com/skelpo/markdown/MarkdownEditorView";

extern "C" {
    /// perry-ui-android: the JavaVM cached in JNI_OnLoad.
    fn perry_android_jvm() -> *mut jni::sys::JavaVM;
    fn js_promise_run_microtasks() -> i32;
}

pub struct Editor {
    pub view: GlobalRef,
    pub on_change: f64,
    pub on_action: f64,
}

static EDITORS: Mutex<Option<HashMap<i64, Editor>>> = Mutex::new(None);
static NEXT_ID: Mutex<i64> = Mutex::new(1);
static CLASSES: OnceLock<(GlobalRef, GlobalRef)> = OnceLock::new();

fn vm() -> Option<JavaVM> {
    let raw = unsafe { perry_android_jvm() };
    if raw.is_null() {
        return None;
    }
    unsafe { JavaVM::from_raw(raw).ok() }
}

/// Run `f` with this thread's JNIEnv inside a local frame.
fn with_env<R>(f: impl FnOnce(&mut JNIEnv) -> R) -> Option<R> {
    let vm = vm()?;
    let mut env = match vm.get_env() {
        Ok(e) => e,
        Err(_) => vm.attach_current_thread_permanently().ok()?,
    };
    let r = env.with_local_frame(32, |env| -> jni::errors::Result<R> { Ok(f(env)) }).ok();
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    r
}

/// (MarkdownEditorView, PerryBridge) classes; registers the natives once.
fn classes(env: &mut JNIEnv) -> Option<&'static (GlobalRef, GlobalRef)> {
    if let Some(c) = CLASSES.get() {
        return Some(c);
    }
    let view = env.find_class(VIEW_CLASS).ok()?;
    let bridge = env.find_class("com/perry/app/PerryBridge").ok()?;
    let methods = [
        NativeMethod {
            name: "nativeScan".into(),
            sig: "(Ljava/lang/String;)[I".into(),
            fn_ptr: native_scan as *mut c_void,
        },
        NativeMethod {
            name: "nativeNewline".into(),
            sig: "(Ljava/lang/String;I)Ljava/lang/String;".into(),
            fn_ptr: native_newline as *mut c_void,
        },
        NativeMethod {
            name: "nativeChanged".into(),
            sig: "(J)V".into(),
            fn_ptr: native_changed as *mut c_void,
        },
        NativeMethod {
            name: "nativeToolbar".into(),
            sig: "(JI)V".into(),
            fn_ptr: native_toolbar as *mut c_void,
        },
    ];
    env.register_native_methods(&view, &methods).ok()?;
    let pair = (env.new_global_ref(&view).ok()?, env.new_global_ref(&bridge).ok()?);
    let _ = CLASSES.set(pair);
    CLASSES.get()
}

pub fn scan_roots(visitor: &mut perry_ffi::GcRootVisitor<'_>) {
    if let Ok(mut g) = EDITORS.lock() {
        if let Some(m) = g.as_mut() {
            for e in m.values_mut() {
                visitor.visit_nanbox_f64_slot(&mut e.on_change);
                visitor.visit_nanbox_f64_slot(&mut e.on_action);
            }
        }
    }
}

fn view_of(id: i64) -> Option<GlobalRef> {
    EDITORS.lock().ok()?.as_ref()?.get(&id).map(|e| e.view.clone())
}

pub fn set_callback(id: i64, action: bool, cb: f64) {
    if let Ok(mut g) = EDITORS.lock() {
        if let Some(e) = g.as_mut().and_then(|m| m.get_mut(&id)) {
            if action {
                e.on_action = cb;
            } else {
                e.on_change = cb;
            }
        }
    }
}

fn fire(id: i64, action: bool, arg: f64) {
    let cb = EDITORS
        .lock()
        .ok()
        .and_then(|g| g.as_ref().and_then(|m| m.get(&id)).map(|e| if action { e.on_action } else { e.on_change }))
        .unwrap_or(0.0);
    if cb == 0.0 {
        return;
    }
    let args = if action { vec![arg] } else { vec![] };
    let _ = unsafe { perry_ffi::call_value(cb, perry_ffi::JsThis::UNDEFINED, &args) };
    unsafe { while js_promise_run_microtasks() > 0 {} }
}

// ---------------------------------------------------------------------------
// Rust → Kotlin

pub fn create(font_size: f64) -> i64 {
    with_env(|env| -> Option<i64> {
        let (view_cls, bridge_cls) = classes(env)?;
        let activity = env
            .call_static_method(<&JClass>::from(bridge_cls.as_obj()), "getActivity", "()Landroid/app/Activity;", &[])
            .ok()?
            .l()
            .ok()?;
        let id = {
            let mut n = NEXT_ID.lock().ok()?;
            let id = *n;
            *n += 1;
            id
        };
        let obj = env
            .new_object(
                <&JClass>::from(view_cls.as_obj()),
                "(Landroid/content/Context;JF)V",
                &[JValue::Object(&activity), JValue::Long(id), JValue::Float(font_size as f32)],
            )
            .ok()?;
        let view = env.new_global_ref(obj).ok()?;
        let mut g = EDITORS.lock().ok()?;
        g.get_or_insert_with(HashMap::new).insert(id, Editor { view, on_change: 0.0, on_action: 0.0 });
        drop(g);
        set_toolbar(id, crate::toolbar::DEFAULT);
        Some(id)
    })
    .flatten()
    .unwrap_or(0)
}

/// Raw global reference to the view, for `embedNSView` (which takes its own).
pub fn view_ptr(id: i64) -> i64 {
    view_of(id).map_or(0, |v| v.as_obj().as_raw() as i64)
}

pub fn destroy(id: i64) {
    let ed = EDITORS.lock().ok().and_then(|mut g| g.as_mut().and_then(|m| m.remove(&id)));
    if let Some(ed) = ed {
        call(&ed.view, "detach", "()V", &[]);
    }
}

fn call(view: &GlobalRef, name: &str, sig: &str, args: &[JValue]) {
    with_env(|env| {
        let _ = env.call_method(view.as_obj(), name, sig, args);
    });
}

pub fn set_text(id: i64, text: &str) {
    let Some(v) = view_of(id) else { return };
    with_env(|env| {
        if let Ok(s) = env.new_string(text) {
            let _ = env.call_method(v.as_obj(), "setMarkdown", "(Ljava/lang/String;)V", &[JValue::Object(&s)]);
        }
    });
}

pub fn text(id: i64) -> String {
    let Some(v) = view_of(id) else { return String::new() };
    with_env(|env| -> Option<String> {
        let o = env.call_method(v.as_obj(), "getMarkdown", "()Ljava/lang/String;", &[]).ok()?.l().ok()?;
        let s: String = env.get_string(&JString::from(o)).ok()?.into();
        Some(s)
    })
    .flatten()
    .unwrap_or_default()
}

pub fn text16(id: i64) -> Vec<u16> {
    text(id).encode_utf16().collect()
}

/// (start, length) in UTF-16 units.
pub fn selection(id: i64) -> (usize, usize) {
    let Some(v) = view_of(id) else { return (0, 0) };
    with_env(|env| -> Option<(usize, usize)> {
        let a = env.call_method(v.as_obj(), "selStart", "()I", &[]).ok()?.i().ok()?;
        let b = env.call_method(v.as_obj(), "selEnd", "()I", &[]).ok()?.i().ok()?;
        let (a, b) = (a.min(b).max(0) as usize, a.max(b).max(0) as usize);
        Some((a, b - a))
    })
    .flatten()
    .unwrap_or((0, 0))
}

pub fn set_selection(id: i64, start: usize, len: usize) {
    let Some(v) = view_of(id) else { return };
    call(&v, "selectRange", "(II)V", &[JValue::Int(start as jint), JValue::Int(len as jint)]);
}

pub fn apply(id: i64, e: &Edit) {
    let Some(v) = view_of(id) else { return };
    with_env(|env| {
        if let Ok(s) = env.new_string(&e.text) {
            let _ = env.call_method(
                v.as_obj(),
                "applyEdit",
                "(IILjava/lang/String;II)V",
                &[
                    JValue::Int(e.start as jint),
                    JValue::Int(e.len as jint),
                    JValue::Object(&s),
                    JValue::Int(e.sel_start as jint),
                    JValue::Int(e.sel_len as jint),
                ],
            );
        }
    });
}

pub fn command(id: i64, cmd: Command) {
    let t = text16(id);
    let (a, l) = selection(id);
    if let Some(e) = format::apply(cmd, &t, a, l) {
        apply(id, &e);
    }
}

pub fn insert(id: i64, s: &str) {
    let (a, l) = selection(id);
    let n = s.encode_utf16().count();
    apply(id, &Edit { start: a, len: l, text: s.to_string(), sel_start: a + n, sel_len: 0 });
}

pub fn undo(id: i64, redo: bool) {
    if let Some(v) = view_of(id) {
        call(&v, "undo", "(Z)V", &[JValue::Bool(redo as jboolean)]);
    }
}

pub fn set_placeholder(id: i64, text: &str) {
    let Some(v) = view_of(id) else { return };
    with_env(|env| {
        if let Ok(s) = env.new_string(text) {
            let _ = env.call_method(v.as_obj(), "setPlaceholder", "(Ljava/lang/String;)V", &[JValue::Object(&s)]);
        }
    });
}

pub fn set_flag(id: i64, name: &str, on: bool) {
    if let Some(v) = view_of(id) {
        call(&v, name, "(Z)V", &[JValue::Bool(on as jboolean)]);
    }
}

pub fn set_font_size(id: i64, size: f64) {
    if let Some(v) = view_of(id) {
        call(&v, "setBaseSize", "(F)V", &[JValue::Float(size as f32)]);
    }
}

pub fn set_accent(id: i64, r: f64, g: f64, b: f64) {
    let c = |x: f64| ((x.clamp(0.0, 1.0) * 255.0).round() as u32) & 0xff;
    let argb = (0xffu32 << 24) | (c(r) << 16) | (c(g) << 8) | c(b);
    if let Some(v) = view_of(id) {
        call(&v, "setAccent", "(I)V", &[JValue::Int(argb as i32)]);
    }
}

pub fn set_toolbar(id: i64, spec: &str) {
    let Some(v) = view_of(id) else { return };
    let items = crate::toolbar::parse(spec);
    with_env(|env| -> Option<()> {
        let codes: Vec<jint> = items.iter().map(|i| i.0 as jint).collect();
        let jcodes = env.new_int_array(codes.len() as i32).ok()?;
        env.set_int_array_region(&jcodes, 0, &codes).ok()?;
        let labels = env.new_object_array(items.len() as i32, "java/lang/String", JObject::null()).ok()?;
        for (i, (_, sym, is_symbol)) in items.iter().enumerate() {
            // Symbols become Material Icons ligatures; titles stay text
            // (Kotlin draws text labels with a leading "#").
            let label = if *is_symbol { material(sym).map(|s| format!("@{s}")).unwrap_or_else(|| sym.clone()) } else { sym.clone() };
            let js = env.new_string(label).ok()?;
            env.set_object_array_element(&labels, i as i32, js).ok()?;
        }
        env.call_method(v.as_obj(), "setToolbar", "([I[Ljava/lang/String;)V", &[JValue::Object(&jcodes), JValue::Object(&labels)])
            .ok()?;
        Some(())
    });
}

/// SF Symbol → Material Icons ligature for the toolbar glyphs.
fn material(sym: &str) -> Option<&'static str> {
    Some(match sym {
        "bold" => "format_bold",
        "italic" => "format_italic",
        "strikethrough" => "format_strikethrough",
        "chevron.left.forwardslash.chevron.right" => "code",
        "list.bullet" => "format_list_bulleted",
        "list.number" => "format_list_numbered",
        "checklist" => "checklist",
        "text.quote" => "format_quote",
        "curlybraces" => "data_object",
        "link" => "link",
        "minus" => "horizontal_rule",
        "arrow.uturn.backward" => "undo",
        "arrow.uturn.forward" => "redo",
        "photo" | "photo.fill" | "photo.badge.plus" => "add_photo_alternate",
        "camera" | "camera.fill" => "photo_camera",
        "paperclip" => "attach_file",
        "tablecells" => "table_chart",
        "star" | "star.fill" => "star",
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Kotlin → Rust (registered natives)

/// Styled runs, 7 ints each: start, len, flags, color, code_bg, block, arg.
/// color: 0 text 1 muted 2 faint 3 accent. block: 0 normal, 1 heading(arg =
/// level), 2 quote, 3 list(arg = marker width), 4 code, 5 rule.
extern "system" fn native_scan<'l>(mut env: JNIEnv<'l>, _cls: JClass<'l>, text: JString<'l>) -> jintArray {
    let t: Vec<u16> = match env.get_string(&text) {
        Ok(s) => String::from(s).encode_utf16().collect(),
        Err(_) => Vec::new(),
    };
    let runs = markdown::scan(&t);
    let mut out: Vec<jint> = Vec::with_capacity(runs.len() * 7);
    for r in runs.iter().filter(|r| r.len > 0) {
        let color = match r.style.color {
            Color::Text => 0,
            Color::Muted => 1,
            Color::Faint => 2,
            Color::Accent => 3,
        };
        let (block, arg) = match r.style.block {
            Block::Normal => (0, 0),
            Block::Heading(l) => (1, l as jint),
            Block::Quote => (2, 0),
            Block::List(n) => (3, n as jint),
            Block::Code => (4, 0),
            Block::Rule => (5, 0),
        };
        out.extend_from_slice(&[r.start as jint, r.len as jint, r.style.flags as jint, color, r.style.code_bg as jint, block, arg]);
    }
    match env.new_int_array(out.len() as i32) {
        Ok(a) => {
            let _ = env.set_int_array_region(&a, 0, &out);
            a.into_raw()
        }
        Err(_) => std::ptr::null_mut(),
    }
}

/// List continuation for a newline typed at `at` in `text` (the text without
/// that newline). Returns "start,len,selStart,selLen,<replacement>" or null.
extern "system" fn native_newline<'l>(mut env: JNIEnv<'l>, _cls: JClass<'l>, text: JString<'l>, at: jint) -> jstring {
    let t: Vec<u16> = match env.get_string(&text) {
        Ok(s) => String::from(s).encode_utf16().collect(),
        Err(_) => return std::ptr::null_mut(),
    };
    match format::newline(&t, at.max(0) as usize) {
        Some(e) => {
            let s = format!("{},{},{},{},{}", e.start, e.len, e.sel_start, e.sel_len, e.text);
            env.new_string(s).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
        }
        None => std::ptr::null_mut(),
    }
}

extern "system" fn native_changed<'l>(_env: JNIEnv<'l>, _cls: JClass<'l>, id: jlong) {
    fire(id, false, 0.0);
}

/// Toolbar tap for codes Kotlin doesn't handle itself (undo/redo/dismiss).
extern "system" fn native_toolbar<'l>(_env: JNIEnv<'l>, _cls: JClass<'l>, id: jlong, code: jint) {
    if code >= 1000 {
        fire(id, true, (code - 1000) as f64);
    } else if let Some(cmd) = Command::from_code(code) {
        command(id, cmd);
    }
}
