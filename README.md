# @skelpo/markdown-editor

A native Markdown editor widget for [Perry](https://github.com/PerryTS/perry)
apps (`perry/ui`), for writing articles and pages on iPhone, iPad, Mac, Android and Windows.

It is the platform's own text view — `UITextView` on iOS, `NSTextView` on
macOS — with Markdown styled live as you type, so everything the system gives
a text view keeps working: autocorrect, spell check, dictation, IME
composition, selection handles and the loupe, Writing Tools, drag and drop,
find, undo and redo.

- **Live styling.** Headings render larger and bold, `**bold**`, `_italic_`
  and `~~strike~~` show their style, and the markers fade back. Links, list
  markers, quotes, inline code and fenced code blocks each get their own
  colour. Uses the system's dynamic colours, so light and dark mode just work.
- **Formatting commands.** Bold, italic, strikethrough, inline code, H1–H4,
  bullet / numbered / task lists, quote, code block, link and horizontal rule.
  Each toggles (run it twice to undo the formatting) and is a single undo step.
  On a caret with no selection, bold and italic apply to the word under it.
- **Smart Return.** Return continues a list or quote (numbered lists count
  up). Return on an empty item ends the list.
- **iOS keyboard toolbar.** A scrollable row of formatting buttons above the
  keyboard, plus a dismiss button. You choose the items, and can add your own
  buttons (e.g. an image picker) that call back into your app.
- **Shortcuts.** ⌘B, ⌘I and ⌘K on Mac and on iPad with a hardware keyboard.
- **Reading mode.** `setPreview(ed, true)` hides the markers and makes the
  view read-only, so the text reads like the rendered article.

Platforms: iOS 15+, macOS 11+, Android and Windows 10+. The package declares
Linux and web as unavailable for now.

**Android** hosts the editor in an `EditText`-based Kotlin view
(`android/MarkdownEditorView.kt`, compiled into the APK by Perry) with the same
live styling, formatting commands, smart Return, reading mode and accent
colour as on Apple platforms. The formatting toolbar sits under the text, and
the view keeps its own undo/redo history.

**Windows** uses the system's multiline edit control: the Markdown source is
shown as plain text (no live styling, no reading mode beyond read-only). The
formatting commands, smart Return, word count, `insertMarkdown`, selection
and Ctrl+B / Ctrl+I / Ctrl+K work as on Apple platforms; the edit control has a
single level of undo (Ctrl+Z toggles it). `accent` and `toolbar` are ignored.
Light or dark colours follow the Windows app mode at creation.

## Install

```sh
npm install @skelpo/markdown-editor
```

Perry links native code only from packages you allow. Add this to your app's
`package.json`:

```json
{
  "perry": { "allow": { "nativeLibrary": ["@skelpo/markdown-editor"] } }
}
```

The native half is a small Rust crate that Perry builds with `cargo` the
first time you compile for a target. It depends on Perry's `perry-ffi`, which
needs Perry's pinned nightly toolchain. Run Perry with:

```sh
RUSTUP_TOOLCHAIN=nightly-2026-10-04 perry compile app.ts --target ios
```

`perry-ffi` is fetched from `github.com/PerryTS/perry`. To build against a
local Perry checkout instead, add `.cargo/config.toml` to your app:

```toml
[patch."https://github.com/PerryTS/perry"]
perry-ffi = { path = "../perry/crates/perry-ffi" }
```

## Use

```ts
import { VStack, widgetAddChild, widgetSetHeight, widgetMatchParentWidth } from "perry/ui";
import { markdownEditor, getMarkdown, insertMarkdown, runFormat, Format } from "@skelpo/markdown-editor";

const ed = markdownEditor({
  text: post.body,
  placeholder: "Write your article…",
  accent: [0.76, 0.33, 0.0],          // links, list markers, caret
  toolbar: ["h2", "h3", "bold", "italic", "link", "action:photo:1",
            "bullet", "numbered", "quote", "code", "undo", "redo"],
  onChange: () => { post.body = getMarkdown(ed); },
  onAction: (code) => {
    if (code === 1) pickImage((url, alt) => insertMarkdown(ed, `![${alt}](${url})`));
  },
});

widgetSetHeight(ed.widget, 480);   // or let a stack stretch it
widgetAddChild(column, ed.widget);
widgetMatchParentWidth(ed.widget);

// A Mac formatting bar:
boldButton.onClick(() => runFormat(ed, Format.Bold));
```

The widget scrolls its own content. Give it a fixed height, or put it in a
stack that stretches it. Don't put it inside a `ScrollView`.

### API

| Function | |
|---|---|
| `markdownEditor(options)` | Create an editor → `{ id, widget }` |
| `getMarkdown(ed)` / `setMarkdown(ed, text)` | Read / replace the text (`setMarkdown` clears undo and doesn't fire `onChange`) |
| `runFormat(ed, Format.X)` | Apply a formatting command to the selection or current line |
| `insertMarkdown(ed, text)` | Replace the selection, caret after (undoable) |
| `selectedText(ed)`, `setSelection(ed, start, length)` | Selection, in UTF-16 units |
| `focusEditor(ed)`, `blurEditor(ed)` | Show / dismiss the keyboard |
| `setPreview(ed, on)` | Reading mode |
| `setEditable(ed, on)`, `setFontSize(ed, pt)`, `setAccent(ed, r, g, b)` | |
| `setToolbar(ed, items)` | iOS keyboard toolbar (`[]` removes it) |
| `wordCount(ed)` | Words, not counting Markdown markers |
| `destroyEditor(ed)` | Release the editor's callbacks |

Options: `text`, `placeholder`, `fontSize` (default 17 on iOS, 15 on macOS),
`accent`, `toolbar`, `editable`, `onChange()`, `onAction(code)`.

Toolbar items: `h1 h2 h3 bold italic strike code bullet numbered task quote
codeblock link rule undo redo`, and `action:<SF Symbol>:<code>` for your own
buttons. Those call `onAction(code)`.

`Format`: `Bold Italic Strikethrough InlineCode Heading1–Heading4 BulletList
NumberedList TaskList Quote CodeBlock Link Rule Undo Redo`.

Callbacks run on a later main-loop turn, never during UIKit or AppKit event
delivery, so it is safe to rebuild your UI from them.

## How it works

- `native/src/markdown.rs` scans the text into styled runs. It is a
  highlighter, not a renderer: the characters are never changed, only their
  attributes.
- `native/src/format.rs` turns commands into plain text edits.
- `native/src/apple.rs` hosts both in the system text view.

The scanner and the commands are plain Rust with unit tests:

```sh
cd native && cargo test
```

## License

MIT © Skelpo GmbH
