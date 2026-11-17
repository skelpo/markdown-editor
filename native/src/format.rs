//! Formatting commands as pure text edits.
//!
//! Each command looks at the text and the selection (UTF-16 offsets) and
//! returns one replacement plus the selection to set afterwards. The platform
//! layer applies it through the text view's undo-aware replace, so every
//! command is a single undo step.

use crate::markdown::{heading_prefix, list_prefix, quote_prefix, ListKind};

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Edit {
    pub start: usize,
    pub len: usize,
    pub text: String,
    pub sel_start: usize,
    pub sel_len: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Bold,
    Italic,
    Strike,
    Code,
    Heading(u8),
    Bullet,
    Numbered,
    Task,
    Quote,
    CodeBlock,
    Link,
    Rule,
}

impl Command {
    pub fn from_code(c: i32) -> Option<Command> {
        Some(match c {
            1 => Command::Bold,
            2 => Command::Italic,
            3 => Command::Strike,
            4 => Command::Code,
            11 => Command::Heading(1),
            12 => Command::Heading(2),
            13 => Command::Heading(3),
            14 => Command::Heading(4),
            20 => Command::Bullet,
            21 => Command::Numbered,
            22 => Command::Task,
            23 => Command::Quote,
            30 => Command::CodeBlock,
            31 => Command::Link,
            32 => Command::Rule,
            _ => return None,
        })
    }
}

fn s16(t: &[u16]) -> String {
    String::from_utf16_lossy(t)
}
fn ulen(s: &str) -> usize {
    s.encode_utf16().count()
}
fn is_ws(c: u16) -> bool {
    c == b' ' as u16 || c == b'\t' as u16 || c == b'\n' as u16 || c == 0xa0
}
fn is_word(c: u16) -> bool {
    !is_ws(c) && !matches!(c, 0x2e | 0x2c | 0x3b | 0x3a | 0x21 | 0x3f | 0x28 | 0x29 | 0x5b | 0x5d | 0x22 | 0x27 | 0x2a | 0x5f | 0x7e | 0x60)
}

pub fn line_start(t: &[u16], i: usize) -> usize {
    let mut i = i.min(t.len());
    while i > 0 && t[i - 1] != b'\n' as u16 {
        i -= 1;
    }
    i
}
pub fn line_end(t: &[u16], i: usize) -> usize {
    let mut i = i.min(t.len());
    while i < t.len() && t[i] != b'\n' as u16 {
        i += 1;
    }
    i
}

pub fn apply(cmd: Command, t: &[u16], sel_start: usize, sel_len: usize) -> Option<Edit> {
    let a = sel_start.min(t.len());
    let b = (sel_start + sel_len).min(t.len());
    match cmd {
        Command::Bold => Some(wrap(t, a, b, "**")),
        Command::Italic => Some(wrap(t, a, b, "_")),
        Command::Strike => Some(wrap(t, a, b, "~~")),
        Command::Code => Some(wrap(t, a, b, "`")),
        Command::Heading(n) => Some(heading(t, a, b, n)),
        Command::Bullet | Command::Numbered | Command::Task | Command::Quote => Some(line_prefix(t, a, b, cmd)),
        Command::CodeBlock => Some(code_block(t, a, b)),
        Command::Link => Some(link(t, a, b)),
        Command::Rule => {
            let ls = line_start(t, a);
            let le = line_end(t, b);
            let empty = t[ls..le].iter().all(|&c| is_ws(c));
            let text = if empty { "---\n".to_string() } else { format!("{}\n\n---\n", s16(&t[ls..le])) };
            let n = ulen(&text);
            Some(Edit { start: ls, len: le - ls, text, sel_start: ls + n, sel_len: 0 })
        }
    }
}

/// Toggle an inline delimiter around the selection (or the word at the caret).
fn wrap(t: &[u16], mut a: usize, mut b: usize, d: &str) -> Edit {
    let k = ulen(d);
    let dd: Vec<u16> = d.encode_utf16().collect();
    let has = |i: usize| i + k <= t.len() && t[i..i + k] == dd[..];

    if a == b {
        // Caret inside a word: use the word.
        let mut s = a;
        while s > 0 && is_word(t[s - 1]) {
            s -= 1;
        }
        let mut e = b;
        while e < t.len() && is_word(t[e]) {
            e += 1;
        }
        if s < e {
            a = s;
            b = e;
        }
    } else {
        // Don't wrap surrounding whitespace: "**word **" is not bold.
        while a < b && is_ws(t[a]) {
            a += 1;
        }
        while b > a && is_ws(t[b - 1]) {
            b -= 1;
        }
    }

    // Already wrapped just outside the selection → unwrap.
    if a >= k && has(a - k) && has(b) {
        return Edit { start: a - k, len: b - a + 2 * k, text: s16(&t[a..b]), sel_start: a - k, sel_len: b - a };
    }
    // Selection includes the delimiters → unwrap.
    if b - a >= 2 * k && has(a) && has(b - k) {
        return Edit { start: a, len: b - a, text: s16(&t[a + k..b - k]), sel_start: a, sel_len: b - a - 2 * k };
    }
    if a == b {
        return Edit { start: a, len: 0, text: format!("{d}{d}"), sel_start: a + k, sel_len: 0 };
    }
    Edit { start: a, len: b - a, text: format!("{d}{}{d}", s16(&t[a..b])), sel_start: a + k, sel_len: b - a }
}

/// Strip any block prefix (heading, list, quote) from a line.
fn strip_prefix(t: &[u16], s: usize, e: usize) -> usize {
    if let Some((_, pe)) = heading_prefix(t, s, e) {
        return pe;
    }
    if let Some(qe) = quote_prefix(t, s, e) {
        return qe;
    }
    if let Some((_, _, me)) = list_prefix(t, s, e) {
        return me;
    }
    s
}

struct LineEdit {
    text: String,
    caret_shift: isize,
}

fn rewrite_lines(t: &[u16], a: usize, b: usize, f: &mut dyn FnMut(usize, usize, usize) -> (String, usize)) -> Edit {
    let ls = line_start(t, a);
    let le = line_end(t, if b > a && b > 0 && t[b - 1] == b'\n' as u16 { b - 1 } else { b });
    let mut out = String::new();
    let mut i = ls;
    let mut idx = 0;
    let mut first = LineEdit { text: String::new(), caret_shift: 0 };
    loop {
        let e = line_end(t, i);
        let (prefix, content_start) = f(idx, i, e);
        let line = format!("{}{}", prefix, s16(&t[content_start..e]));
        if idx == 0 {
            first.caret_shift = ulen(&prefix) as isize - (content_start - i) as isize;
            first.text = line.clone();
        }
        out.push_str(&line);
        idx += 1;
        if e >= le {
            break;
        }
        out.push('\n');
        i = e + 1;
    }
    let n = ulen(&out);
    if idx == 1 {
        // One line: keep the caret / selection where it was in the content.
        let s = (a as isize + first.caret_shift).max(ls as isize) as usize;
        let s = s.min(ls + n);
        let len = (b - a).min(ls + n - s);
        return Edit { start: ls, len: le - ls, text: out, sel_start: s, sel_len: len };
    }
    Edit { start: ls, len: le - ls, text: out, sel_start: ls, sel_len: n }
}

fn heading(t: &[u16], a: usize, b: usize, n: u8) -> Edit {
    let ls = line_start(t, a);
    let le = line_end(t, ls);
    let same = matches!(heading_prefix(t, ls, le), Some((lvl, _)) if lvl == n);
    rewrite_lines(t, a, b, &mut |_, s, e| {
        let c = strip_prefix(t, s, e);
        if same {
            (String::new(), c)
        } else {
            (format!("{} ", "#".repeat(n as usize)), c)
        }
    })
}

fn line_prefix(t: &[u16], a: usize, b: usize, cmd: Command) -> Edit {
    // Toggle off when every line already has this kind of prefix.
    let ls = line_start(t, a);
    let le = line_end(t, b.max(a));
    let mut all = true;
    let mut i = ls;
    loop {
        let e = line_end(t, i);
        let ok = match cmd {
            Command::Quote => quote_prefix(t, i, e).is_some(),
            _ => match list_prefix(t, i, e) {
                Some((ListKind::Bullet(_), _, _)) => cmd == Command::Bullet,
                Some((ListKind::Ordered(_), _, _)) => cmd == Command::Numbered,
                Some((ListKind::Task(..), _, _)) => cmd == Command::Task,
                None => false,
            },
        };
        all &= ok;
        if e >= le {
            break;
        }
        i = e + 1;
    }
    rewrite_lines(t, a, b, &mut |idx, s, e| {
        let c = strip_prefix(t, s, e);
        if all {
            return (String::new(), c);
        }
        let p = match cmd {
            Command::Bullet => "- ".to_string(),
            Command::Numbered => format!("{}. ", idx + 1),
            Command::Task => "- [ ] ".to_string(),
            _ => "> ".to_string(),
        };
        (p, c)
    })
}

fn code_block(t: &[u16], a: usize, b: usize) -> Edit {
    let ls = line_start(t, a);
    let le = line_end(t, b.max(a));
    let body = s16(&t[ls..le]);
    let text = format!("```\n{body}\n```");
    Edit { start: ls, len: le - ls, text, sel_start: ls + 4, sel_len: ulen(&body) }
}

fn link(t: &[u16], a: usize, b: usize) -> Edit {
    let sel = s16(&t[a..b]);
    if sel.starts_with("http://") || sel.starts_with("https://") || sel.starts_with('/') {
        // [](url) with the caret in the label.
        return Edit { start: a, len: b - a, text: format!("[]({sel})"), sel_start: a + 1, sel_len: 0 };
    }
    let label = if sel.is_empty() { "Link".to_string() } else { sel };
    let n = ulen(&label);
    let text = format!("[{label}](https://)");
    // Select "https://" so typing or pasting replaces it.
    Edit { start: a, len: b - a, text, sel_start: a + n + 3, sel_len: 8 }
}

/// Return pressed with the caret at `at`: continue or end a list / quote.
pub fn newline(t: &[u16], at: usize) -> Option<Edit> {
    let ls = line_start(t, at);
    let le = line_end(t, at);
    let (prefix_end, next) = if let Some((kind, ind, me)) = list_prefix(t, ls, le) {
        let indent = s16(&t[ls..ind]);
        let next = match kind {
            ListKind::Bullet(m) => format!("{indent}{} ", char::from_u32(m as u32).unwrap_or('-')),
            ListKind::Ordered(n) => {
                let sep = t[me.saturating_sub(2)];
                let sep = if sep == b')' as u16 { ')' } else { '.' };
                format!("{indent}{}{sep} ", n + 1)
            }
            ListKind::Task(m, _) => format!("{indent}{} [ ] ", char::from_u32(m as u32).unwrap_or('-')),
        };
        (me, next)
    } else if let Some(qe) = quote_prefix(t, ls, le) {
        (qe, s16(&t[ls..qe]))
    } else {
        return None;
    };
    if at < prefix_end {
        return None;
    }
    if t[prefix_end..le].iter().all(|&c| is_ws(c)) {
        // Empty item: Return ends the list (drop the marker).
        return Some(Edit { start: ls, len: le - ls, text: String::new(), sel_start: ls, sel_len: 0 });
    }
    let text = format!("\n{next}");
    let n = ulen(&text);
    Some(Edit { start: at, len: 0, text, sel_start: at + n, sel_len: 0 })
}

/// Words and characters, for a status line.
pub fn counts(t: &[u16]) -> (usize, usize) {
    let mut words = 0;
    let mut in_word = false;
    for &c in t {
        let w = !is_ws(c) && !matches!(c, 0x23 | 0x2a | 0x5f | 0x3e | 0x2d | 0x60 | 0x7e);
        if w && !in_word {
            words += 1;
        }
        in_word = w;
    }
    (words, t.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
    fn run(cmd: Command, s: &str, a: usize, b: usize) -> (String, usize, usize) {
        let t = u(s);
        let e = apply(cmd, &t, a, b - a).unwrap();
        let mut out: Vec<u16> = t[..e.start].to_vec();
        out.extend(e.text.encode_utf16());
        out.extend(&t[e.start + e.len..]);
        (String::from_utf16(&out).unwrap(), e.sel_start, e.sel_len)
    }

    #[test]
    fn bold_toggle() {
        assert_eq!(run(Command::Bold, "a word b", 2, 6), ("a **word** b".into(), 4, 4));
        assert_eq!(run(Command::Bold, "a **word** b", 4, 8), ("a word b".into(), 2, 4));
        // caret in word
        assert_eq!(run(Command::Bold, "a word b", 4, 4).0, "a **word** b");
        // empty
        assert_eq!(run(Command::Italic, "a  b", 2, 2), ("a __ b".into(), 3, 0));
        // trailing space not wrapped
        assert_eq!(run(Command::Bold, "a word b", 2, 7).0, "a **word** b");
    }

    #[test]
    fn headings() {
        assert_eq!(run(Command::Heading(2), "Title", 3, 3), ("## Title".into(), 6, 0));
        assert_eq!(run(Command::Heading(2), "## Title", 5, 5), ("Title".into(), 2, 0));
        assert_eq!(run(Command::Heading(3), "## Title", 5, 5).0, "### Title");
        assert_eq!(run(Command::Heading(2), "- item", 3, 3).0, "## item");
    }

    #[test]
    fn lists() {
        assert_eq!(run(Command::Bullet, "a\nb", 0, 3).0, "- a\n- b");
        assert_eq!(run(Command::Bullet, "- a\n- b", 0, 7).0, "a\nb");
        assert_eq!(run(Command::Numbered, "a\nb\nc", 0, 5).0, "1. a\n2. b\n3. c");
        assert_eq!(run(Command::Quote, "x", 0, 0), ("> x".into(), 2, 0));
    }

    #[test]
    fn links() {
        assert_eq!(run(Command::Link, "see docs", 4, 8), ("see [docs](https://)".into(), 11, 8));
        assert_eq!(run(Command::Link, "https://a.de", 0, 12), ("[](https://a.de)".into(), 1, 0));
    }

    #[test]
    fn enter() {
        let t = u("- one");
        let e = newline(&t, 5).unwrap();
        assert_eq!(e.text, "\n- ");
        let t = u("3. three");
        assert_eq!(newline(&t, 8).unwrap().text, "\n4. ");
        let t = u("- ");
        let e = newline(&t, 2).unwrap();
        assert_eq!((e.start, e.len, e.text.as_str()), (0, 2, ""));
        let t = u("- [x] done");
        assert_eq!(newline(&t, 10).unwrap().text, "\n- [ ] ");
        assert!(newline(&u("plain"), 5).is_none());
        assert_eq!(newline(&u("> quote"), 7).unwrap().text, "\n> ");
    }

    #[test]
    fn umlauts_and_emoji() {
        // UTF-16 offsets: 😀 is two units.
        assert_eq!(run(Command::Bold, "😀 schön", 3, 8).0, "😀 **schön**");
    }
}
