//! Keyboard-toolbar items, shared by the platform layers.

/// Default item list (what `markdownEditor()` installs).
pub const DEFAULT: &str = "h2,h3,bold,italic,link,bullet,numbered,quote,code,strike,task,rule,undo,redo";

/// `(command code, SF Symbol name or title, is_symbol)` for a named item.
/// Codes: see `format::Command::from_code`; 90 undo, 91 redo.
pub fn item(name: &str) -> Option<(i64, &'static str, bool)> {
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

/// Parse a comma-separated spec into `(code, symbol-or-title, is_symbol)`.
/// `action:<sf-symbol>:<code>` becomes code `1000 + code` (→ onAction(code)).
pub fn parse(spec: &str) -> Vec<(i64, String, bool)> {
    let mut out = Vec::new();
    for it in spec.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if let Some(rest) = it.strip_prefix("action:") {
            let mut parts = rest.rsplitn(2, ':');
            let code: i64 = parts.next().and_then(|c| c.parse().ok()).unwrap_or(0);
            let sym = parts.next().unwrap_or("star");
            out.push((1000 + code, sym.to_string(), true));
        } else if let Some((code, sym, symbol)) = item(it) {
            out.push((code, sym.to_string(), symbol));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_items_and_actions() {
        let v = parse("h2, bold,action:photo:1,nope,undo");
        assert_eq!(
            v,
            vec![
                (12, "H2".to_string(), false),
                (1, "bold".to_string(), true),
                (1001, "photo".to_string(), true),
                (90, "arrow.uturn.backward".to_string(), true),
            ]
        );
    }
}
