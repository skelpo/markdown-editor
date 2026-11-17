//! Markdown scanner: turns the editor text into styled runs.
//!
//! Platform-neutral. Works on UTF-16 code units (what NSString indexes), so
//! run offsets go straight into `NSRange`s. Every Markdown marker is ASCII,
//! i.e. one unit; anything else (including surrogate halves) is plain text.
//!
//! This is a highlighter, not a renderer: the markers stay in the text and are
//! only dimmed. It covers what articles use — ATX headings, emphasis, strong,
//! strikethrough, inline code, fenced code, links, images, autolinks, quotes,
//! bullet / numbered / task lists, horizontal rules — and errs on the side of
//! not styling when the input is ambiguous.

pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 2;
pub const MONO: u8 = 4;
pub const STRIKE: u8 = 8;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Color {
    Text,
    Muted,
    Faint,
    Accent,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Block {
    Normal,
    Heading(u8),
    Quote,
    /// Hanging indent, in units of the marker prefix (e.g. `- ` = 2, `10. ` = 4).
    List(u8),
    Code,
    Rule,
}

/// Everything that decides a run's attributes. Runs never span lines, so the
/// paragraph style (from `block`) is part of the key.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Style {
    pub flags: u8,
    pub color: Color,
    pub code_bg: bool,
    pub block: Block,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Run {
    pub start: usize,
    pub len: usize,
    pub style: Style,
}

struct Line {
    start: usize,
    /// Exclusive, without the newline.
    end: usize,
    /// Exclusive, including the newline (if any).
    next: usize,
}

fn lines(t: &[u16]) -> Vec<Line> {
    let mut out = Vec::new();
    let mut s = 0;
    for (i, &c) in t.iter().enumerate() {
        if c == b'\n' as u16 {
            out.push(Line { start: s, end: i, next: i + 1 });
            s = i + 1;
        }
    }
    out.push(Line { start: s, end: t.len(), next: t.len() });
    out
}

#[inline]
fn is(t: &[u16], i: usize, c: u8) -> bool {
    i < t.len() && t[i] == c as u16
}
#[inline]
fn is_space(c: u16) -> bool {
    c == b' ' as u16 || c == b'\t' as u16
}
#[inline]
fn is_alnum(c: u16) -> bool {
    // Non-ASCII letters count as word characters for `_` intraword checks.
    (c >= b'0' as u16 && c <= b'9' as u16)
        || (c >= b'a' as u16 && c <= b'z' as u16)
        || (c >= b'A' as u16 && c <= b'Z' as u16)
        || c > 0x7f
}
#[inline]
fn is_digit(c: u16) -> bool {
    c >= b'0' as u16 && c <= b'9' as u16
}

/// Up to three leading spaces (CommonMark's indentation allowance).
fn indent(t: &[u16], s: usize, e: usize) -> usize {
    let mut i = s;
    while i < e && i - s < 3 && t[i] == b' ' as u16 {
        i += 1;
    }
    i
}

/// `#`..`######` followed by a space or end of line → (level, prefix end).
pub fn heading_prefix(t: &[u16], s: usize, e: usize) -> Option<(u8, usize)> {
    let i0 = indent(t, s, e);
    let mut i = i0;
    while i < e && t[i] == b'#' as u16 {
        i += 1;
    }
    let n = i - i0;
    if n == 0 || n > 6 {
        return None;
    }
    if i == e {
        return Some((n as u8, i));
    }
    if is_space(t[i]) {
        let mut j = i;
        while j < e && is_space(t[j]) {
            j += 1;
        }
        return Some((n as u8, j));
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ListKind {
    Bullet(u16),
    Ordered(u32),
    Task(u16, bool),
}

/// List item prefix → (kind, indent end, marker end incl. trailing space).
pub fn list_prefix(t: &[u16], s: usize, e: usize) -> Option<(ListKind, usize, usize)> {
    let mut i = s;
    while i < e && is_space(t[i]) {
        i += 1;
    }
    let ind = i;
    if i < e && (t[i] == b'-' as u16 || t[i] == b'*' as u16 || t[i] == b'+' as u16) {
        let m = t[i];
        if i + 1 < e && is_space(t[i + 1]) {
            let mut j = i + 2;
            // Task: `- [ ] ` / `- [x] `
            if j + 3 <= e && t[j] == b'[' as u16 && t[j + 2] == b']' as u16 {
                let x = t[j + 1];
                let checked = x == b'x' as u16 || x == b'X' as u16;
                if (checked || x == b' ' as u16) && (j + 3 == e || is_space(t[j + 3])) {
                    j += 3;
                    if j < e {
                        j += 1;
                    }
                    return Some((ListKind::Task(m, checked), ind, j));
                }
            }
            return Some((ListKind::Bullet(m), ind, j));
        }
        if i + 1 == e {
            return Some((ListKind::Bullet(m), ind, e));
        }
        return None;
    }
    let d0 = i;
    let mut n: u32 = 0;
    while i < e && is_digit(t[i]) && i - d0 < 9 {
        n = n * 10 + (t[i] - b'0' as u16) as u32;
        i += 1;
    }
    if i > d0 && i < e && (t[i] == b'.' as u16 || t[i] == b')' as u16) {
        if i + 1 == e {
            return Some((ListKind::Ordered(n), ind, e));
        }
        if is_space(t[i + 1]) {
            return Some((ListKind::Ordered(n), ind, i + 2));
        }
    }
    None
}

/// `>` quote markers (nested allowed) → prefix end.
pub fn quote_prefix(t: &[u16], s: usize, e: usize) -> Option<usize> {
    let mut i = indent(t, s, e);
    if !is(t, i, b'>') {
        return None;
    }
    while i < e && (t[i] == b'>' as u16 || is_space(t[i])) {
        i += 1;
    }
    Some(i)
}

fn is_rule(t: &[u16], s: usize, e: usize) -> bool {
    let i = indent(t, s, e);
    if i >= e {
        return false;
    }
    let m = t[i];
    if m != b'-' as u16 && m != b'*' as u16 && m != b'_' as u16 {
        return false;
    }
    let mut n = 0;
    for &c in &t[i..e] {
        if c == m {
            n += 1;
        } else if !is_space(c) {
            return false;
        }
    }
    n >= 3
}

fn fence(t: &[u16], s: usize, e: usize) -> Option<u16> {
    let i = indent(t, s, e);
    if i + 3 <= e {
        let c = t[i];
        if (c == b'`' as u16 || c == b'~' as u16) && t[i + 1] == c && t[i + 2] == c {
            return Some(c);
        }
    }
    None
}

struct Paint {
    flags: Vec<u8>,
    color: Vec<Color>,
    bg: Vec<bool>,
    /// Inline markers and code/URL bodies: no further inline matching.
    taken: Vec<bool>,
}

impl Paint {
    fn set_color(&mut self, a: usize, b: usize, c: Color) {
        for i in a..b {
            self.color[i] = c;
        }
    }
    fn add_flag(&mut self, a: usize, b: usize, f: u8) {
        for i in a..b {
            self.flags[i] |= f;
        }
    }
    fn take(&mut self, a: usize, b: usize) {
        for i in a..b {
            self.taken[i] = true;
        }
    }
    fn marker(&mut self, a: usize, b: usize) {
        self.set_color(a, b, Color::Faint);
        self.take(a, b);
    }
}

fn inline(t: &[u16], s: usize, e: usize, p: &mut Paint) {
    // 1. Code spans (backtick runs of equal length).
    let mut i = s;
    while i < e {
        if t[i] == b'\\' as u16 && i + 1 < e {
            p.take(i, i + 2);
            p.set_color(i, i + 1, Color::Faint);
            i += 2;
            continue;
        }
        if t[i] == b'`' as u16 && !p.taken[i] {
            let mut n = 0;
            while i + n < e && t[i + n] == b'`' as u16 {
                n += 1;
            }
            let mut j = i + n;
            let mut found = None;
            while j < e {
                if t[j] == b'`' as u16 {
                    let mut m = 0;
                    while j + m < e && t[j + m] == b'`' as u16 {
                        m += 1;
                    }
                    if m == n {
                        found = Some(j);
                        break;
                    }
                    j += m;
                } else {
                    j += 1;
                }
            }
            if let Some(j) = found {
                p.marker(i, i + n);
                p.marker(j, j + n);
                p.add_flag(i, j + n, MONO);
                for k in i..j + n {
                    p.bg[k] = true;
                }
                p.take(i + n, j);
                i = j + n;
                continue;
            }
            i += n;
            continue;
        }
        i += 1;
    }

    // 2. Links and images: [text](url) / ![alt](url).
    let mut i = s;
    while i < e {
        if p.taken[i] {
            i += 1;
            continue;
        }
        let img = t[i] == b'!' as u16 && is(t, i + 1, b'[');
        if t[i] == b'[' as u16 || img {
            let open = if img { i + 1 } else { i };
            let mut j = open + 1;
            let mut depth = 0;
            while j < e && !(t[j] == b']' as u16 && depth == 0) {
                if t[j] == b'[' as u16 {
                    depth += 1;
                } else if t[j] == b']' as u16 {
                    depth -= 1;
                }
                j += 1;
            }
            if j < e && is(t, j + 1, b'(') {
                let mut k = j + 2;
                while k < e && t[k] != b')' as u16 && !is_space(t[k]) {
                    k += 1;
                }
                // Optional title: [a](url "title")
                if k < e && is_space(t[k]) {
                    while k < e && t[k] != b')' as u16 {
                        k += 1;
                    }
                }
                if k < e {
                    p.marker(i, open + 1);
                    p.set_color(open + 1, j, if img { Color::Muted } else { Color::Accent });
                    p.marker(j, k + 1);
                    i = k + 1;
                    continue;
                }
            }
        }
        i += 1;
    }

    // 3. Bare URLs.
    let mut i = s;
    while i + 8 <= e {
        if !p.taken[i] && (starts(t, i, "https://") || starts(t, i, "http://")) && (i == s || !is_alnum(t[i - 1])) {
            let mut j = i;
            while j < e && !is_space(t[j]) && t[j] != b')' as u16 && t[j] != b'>' as u16 {
                j += 1;
            }
            while j > i && matches!(t[j - 1], 0x2e | 0x2c | 0x3b | 0x3a | 0x21 | 0x3f) {
                j -= 1;
            }
            p.set_color(i, j, Color::Accent);
            p.take(i, j);
            i = j;
            continue;
        }
        i += 1;
    }

    // 4. Delimiter pairs, longest first.
    pairs(t, s, e, p, "**", BOLD);
    pairs(t, s, e, p, "__", BOLD);
    pairs(t, s, e, p, "~~", STRIKE);
    pairs(t, s, e, p, "*", ITALIC);
    pairs(t, s, e, p, "_", ITALIC);
}

fn starts(t: &[u16], i: usize, lit: &str) -> bool {
    let b = lit.as_bytes();
    i + b.len() <= t.len() && b.iter().enumerate().all(|(k, &c)| t[i + k] == c as u16)
}

fn pairs(t: &[u16], s: usize, e: usize, p: &mut Paint, d: &str, flag: u8) {
    let k = d.len();
    let under = d.as_bytes()[0] == b'_';
    let single = k == 1;
    let dc = d.as_bytes()[0] as u16;
    let at = |p: &Paint, i: usize| -> bool {
        if i + k > e || !starts(t, i, d) || (i..i + k).any(|x| p.taken[x]) {
            return false;
        }
        // A lone `*` that's half of an unmatched `**` is still usable; a `*`
        // adjacent to another free `*` is part of a longer run → skip.
        if single && ((i > s && t[i - 1] == dc && !p.taken[i - 1]) || (i + 1 < e && t[i + 1] == dc && !p.taken[i + 1])) {
            return false;
        }
        true
    };
    let mut i = s;
    while i < e {
        let open_ok = at(p, i)
            && i + k < e
            && !is_space(t[i + k])
            && (!under || i == s || !is_alnum(t[i - 1]));
        if open_ok {
            let mut j = i + k + 1;
            let mut found = None;
            while j + k <= e {
                if at(p, j) && !is_space(t[j - 1]) && (!under || j + k == e || !is_alnum(t[j + k])) {
                    found = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(j) = found {
                p.marker(i, i + k);
                p.marker(j, j + k);
                p.add_flag(i + k, j, flag);
                i = j + k;
                continue;
            }
        }
        i += 1;
    }
}

/// Scan `t` into styled runs covering every unit exactly once, in order.
pub fn scan(t: &[u16]) -> Vec<Run> {
    let n = t.len();
    let mut p = Paint {
        flags: vec![0; n],
        color: vec![Color::Text; n],
        bg: vec![false; n],
        taken: vec![false; n],
    };
    let ls = lines(t);
    let mut blocks: Vec<Block> = Vec::with_capacity(ls.len());
    let mut in_fence: Option<u16> = None;

    for l in &ls {
        let (s, e) = (l.start, l.end);
        if let Some(fc) = in_fence {
            p.add_flag(s, l.next, MONO);
            for i in s..l.next {
                p.bg[i] = true;
            }
            if fence(t, s, e) == Some(fc) {
                p.set_color(s, e, Color::Faint);
                in_fence = None;
            }
            blocks.push(Block::Code);
            continue;
        }
        if let Some(fc) = fence(t, s, e) {
            in_fence = Some(fc);
            p.add_flag(s, l.next, MONO);
            for i in s..l.next {
                p.bg[i] = true;
            }
            p.set_color(s, e, Color::Faint);
            blocks.push(Block::Code);
            continue;
        }
        if let Some((lvl, pe)) = heading_prefix(t, s, e) {
            p.marker(s, pe);
            p.add_flag(s, e, BOLD);
            // Closing #'s: "## Title ##"
            let mut ce = e;
            while ce > pe && is_space(t[ce - 1]) {
                ce -= 1;
            }
            let mut cs = ce;
            while cs > pe && t[cs - 1] == b'#' as u16 {
                cs -= 1;
            }
            if cs < ce && cs > pe && is_space(t[cs - 1]) {
                p.marker(cs, ce);
            }
            inline(t, pe, e, &mut p);
            blocks.push(Block::Heading(lvl));
            continue;
        }
        if is_rule(t, s, e) && list_prefix(t, s, e).is_none() {
            p.set_color(s, e, Color::Faint);
            blocks.push(Block::Rule);
            continue;
        }
        if let Some(qe) = quote_prefix(t, s, e) {
            p.marker(s, qe);
            p.set_color(qe, e, Color::Muted);
            // A list inside a quote keeps its marker colour.
            if let Some((_, _, me)) = list_prefix(t, qe, e) {
                p.set_color(qe, me, Color::Accent);
                p.take(qe, me);
            }
            inline(t, qe, e, &mut p);
            blocks.push(Block::Quote);
            continue;
        }
        if let Some((kind, ind, me)) = list_prefix(t, s, e) {
            p.set_color(ind, me, Color::Accent);
            p.take(s, me);
            if let ListKind::Task(_, true) = kind {
                p.set_color(me, e, Color::Muted);
                p.add_flag(me, e, STRIKE);
            }
            inline(t, me, e, &mut p);
            blocks.push(Block::List((me - s).min(255) as u8));
            continue;
        }
        inline(t, s, e, &mut p);
        blocks.push(Block::Normal);
    }

    // Coalesce per line.
    let mut runs = Vec::new();
    for (li, l) in ls.iter().enumerate() {
        let block = blocks[li];
        let mut i = l.start;
        while i < l.next {
            let st = Style { flags: p.flags[i], color: p.color[i], code_bg: p.bg[i], block };
            let mut j = i + 1;
            while j < l.next && p.flags[j] == st.flags && p.color[j] == st.color && p.bg[j] == st.code_bg {
                j += 1;
            }
            runs.push(Run { start: i, len: j - i, style: st });
            i = j;
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
    fn style_at(runs: &[Run], i: usize) -> Style {
        runs.iter().find(|r| r.start <= i && i < r.start + r.len).unwrap().style
    }

    #[test]
    fn covers_every_unit() {
        for s in ["", "a", "# H\n\ntext **b** _i_\n- x\n> q\n```\ncode\n```\n", "äöü 😀 **ß**"] {
            let t = u(s);
            let r = scan(&t);
            let mut pos = 0;
            for run in &r {
                assert_eq!(run.start, pos);
                pos += run.len;
            }
            assert_eq!(pos, t.len());
        }
    }

    #[test]
    fn heading() {
        let t = u("## Hello world");
        let r = scan(&t);
        let s = style_at(&r, 5);
        assert_eq!(s.block, Block::Heading(2));
        assert!(s.flags & BOLD != 0);
        assert_eq!(style_at(&r, 0).color, Color::Faint);
        assert_eq!(scan(&u("#nope"))[0].style.block, Block::Normal);
    }

    #[test]
    fn emphasis() {
        let t = u("a **bold** and _it_ and ***both*** snake_case_name");
        let r = scan(&t);
        assert!(style_at(&r, 4).flags & BOLD != 0);
        assert_eq!(style_at(&r, 2).color, Color::Faint);
        assert!(style_at(&r, 16).flags & ITALIC != 0);
        let both = 27;
        assert!(style_at(&r, both).flags & BOLD != 0 && style_at(&r, both).flags & ITALIC != 0);
        // intraword underscores stay plain
        let sc = t.len() - 5;
        assert_eq!(style_at(&r, sc).flags, 0);
    }

    #[test]
    fn code_span_blocks_emphasis() {
        let t = u("`**not bold**` x");
        let r = scan(&t);
        assert!(style_at(&r, 3).flags & MONO != 0);
        assert!(style_at(&r, 3).flags & BOLD == 0);
    }

    #[test]
    fn link_and_url() {
        let t = u("see [Skelpo](https://skelpo.com) or https://x.de.");
        let r = scan(&t);
        assert_eq!(style_at(&r, 6).color, Color::Accent);
        assert_eq!(style_at(&r, 20).color, Color::Faint);
        assert_eq!(style_at(&r, t.len() - 3).color, Color::Accent);
        assert_eq!(style_at(&r, t.len() - 1).color, Color::Text);
    }

    #[test]
    fn fenced_code() {
        let t = u("```ts\nlet **a** = 1\n```\nafter");
        let r = scan(&t);
        assert_eq!(style_at(&r, 8).block, Block::Code);
        assert!(style_at(&r, 8).flags & BOLD == 0);
        assert_eq!(style_at(&r, t.len() - 1).block, Block::Normal);
    }

    #[test]
    fn lists() {
        assert!(matches!(list_prefix(&u("- a"), 0, 3), Some((ListKind::Bullet(_), 0, 2))));
        assert!(matches!(list_prefix(&u("12. a"), 0, 5), Some((ListKind::Ordered(12), 0, 4))));
        assert!(matches!(list_prefix(&u("- [x] done"), 0, 10), Some((ListKind::Task(_, true), 0, 6))));
        assert!(list_prefix(&u("-a"), 0, 2).is_none());
        let t = u("---");
        assert_eq!(scan(&t)[0].style.block, Block::Rule);
    }
}
