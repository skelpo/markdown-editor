/**
 * @skelpo/markdown-editor — a native Markdown editor widget for Perry apps.
 *
 * The platform's own text view (UITextView on iOS, NSTextView on macOS) with
 * live Markdown styling, formatting commands, list continuation, a keyboard
 * toolbar on iOS and ⌘B / ⌘I / ⌘K shortcuts. Autocorrect, spell check,
 * dictation, selection, the loupe and undo are the system's.
 *
 *   import { markdownEditor, getMarkdown, Format, runFormat } from "@skelpo/markdown-editor";
 *
 *   const ed = markdownEditor({
 *     text: post.body,
 *     placeholder: "Write your article…",
 *     onChange: () => { dirty = true; },
 *   });
 *   widgetSetHeight(ed.widget, 420);
 *   widgetAddChild(column, ed.widget);
 *   …
 *   save(getMarkdown(ed));
 */

import { embedNSView } from "perry/ui";
import type { Widget } from "perry/ui";

declare function js_mdedit_create(fontSize: number): number;
declare function js_mdedit_view(id: number): number;
declare function js_mdedit_destroy(id: number): void;
declare function js_mdedit_set_text(id: number, text: string): void;
declare function js_mdedit_get_text(id: number): string;
declare function js_mdedit_set_placeholder(id: number, text: string): void;
declare function js_mdedit_on_change(id: number, cb: () => void): void;
declare function js_mdedit_on_action(id: number, cb: (code: number) => void): void;
declare function js_mdedit_command(id: number, code: number): void;
declare function js_mdedit_insert(id: number, text: string): void;
declare function js_mdedit_selected_text(id: number): string;
declare function js_mdedit_set_selection(id: number, start: number, len: number): void;
declare function js_mdedit_focus(id: number, on: number): void;
declare function js_mdedit_set_editable(id: number, on: number): void;
declare function js_mdedit_set_font_size(id: number, size: number): void;
declare function js_mdedit_set_accent(id: number, r: number, g: number, b: number): void;
declare function js_mdedit_set_toolbar(id: number, spec: string): void;
declare function js_mdedit_word_count(id: number): number;
declare function js_mdedit_set_preview(id: number, on: number): void;

/** Formatting commands for `runFormat`. */
export const Format = {
  Bold: 1,
  Italic: 2,
  Strikethrough: 3,
  InlineCode: 4,
  Heading1: 11,
  Heading2: 12,
  Heading3: 13,
  Heading4: 14,
  BulletList: 20,
  NumberedList: 21,
  TaskList: 22,
  Quote: 23,
  CodeBlock: 30,
  Link: 31,
  Rule: 32,
  Undo: 90,
  Redo: 91,
};

/**
 * iOS keyboard toolbar items, in order. Names: h1 h2 h3 bold italic strike
 * code bullet numbered task quote codeblock link rule undo redo, plus
 * `action:<SF Symbol>:<code>` for an app button that calls
 * `onAction(code)` — e.g. `action:photo:1` for an image picker.
 */
export const DEFAULT_TOOLBAR = [
  "h2", "h3", "bold", "italic", "link", "bullet", "numbered",
  "quote", "code", "strike", "task", "rule", "undo", "redo",
];

export interface MarkdownEditorOptions {
  /** Initial Markdown. */
  text?: string;
  placeholder?: string;
  /** Body size in points (default 17 on iOS, 15 on macOS). Headings scale from it. */
  fontSize?: number;
  /** Links, list markers and the caret; RGB components 0–1. */
  accent?: number[];
  /** iOS keyboard toolbar items (see DEFAULT_TOOLBAR); [] hides it. */
  toolbar?: string[];
  editable?: boolean;
  /** Called after every edit (on a later main-loop turn). Read the text with getMarkdown. */
  onChange?: () => void;
  /** Called with the code of an `action:<symbol>:<code>` toolbar button. */
  onAction?: (code: number) => void;
}

export interface MarkdownEditor {
  /** Native editor id. */
  id: number;
  /** Add this to your layout; size it with widgetSetHeight / widgetMatchParentWidth. */
  widget: Widget;
}

/** Create an editor. The widget scrolls its own content. */
export function markdownEditor(opts: MarkdownEditorOptions): MarkdownEditor {
  const id = js_mdedit_create(opts.fontSize ?? 0);
  if (opts.accent && opts.accent.length >= 3) js_mdedit_set_accent(id, opts.accent[0], opts.accent[1], opts.accent[2]);
  if (opts.text && opts.text.length > 0) js_mdedit_set_text(id, opts.text);
  if (opts.placeholder && opts.placeholder.length > 0) js_mdedit_set_placeholder(id, opts.placeholder);
  if (opts.toolbar) js_mdedit_set_toolbar(id, opts.toolbar.join(","));
  if (opts.editable === false) js_mdedit_set_editable(id, 0);
  const onChange = opts.onChange;
  if (onChange) js_mdedit_on_change(id, onChange);
  const onAction = opts.onAction;
  if (onAction) js_mdedit_on_action(id, onAction);
  const widget = embedNSView(js_mdedit_view(id));
  return { id: id, widget: widget };
}

export function getMarkdown(ed: MarkdownEditor): string {
  return js_mdedit_get_text(ed.id);
}

/** Replace the whole text (clears undo history; doesn't call onChange). */
export function setMarkdown(ed: MarkdownEditor, text: string): void {
  js_mdedit_set_text(ed.id, text);
}

/** Apply a Format command to the selection / current line (one undo step). */
export function runFormat(ed: MarkdownEditor, command: number): void {
  js_mdedit_command(ed.id, command);
}

/** Replace the selection with Markdown (e.g. an image tag); caret after it. */
export function insertMarkdown(ed: MarkdownEditor, text: string): void {
  js_mdedit_insert(ed.id, text);
}

export function selectedText(ed: MarkdownEditor): string {
  return js_mdedit_selected_text(ed.id);
}

/** Select `length` UTF-16 units from `start`. */
export function setSelection(ed: MarkdownEditor, start: number, length: number): void {
  js_mdedit_set_selection(ed.id, start, length);
}

export function focusEditor(ed: MarkdownEditor): void {
  js_mdedit_focus(ed.id, 1);
}

/** Dismiss the keyboard / give up focus. */
export function blurEditor(ed: MarkdownEditor): void {
  js_mdedit_focus(ed.id, 0);
}

export function setEditable(ed: MarkdownEditor, editable: boolean): void {
  js_mdedit_set_editable(ed.id, editable ? 1 : 0);
}

export function setFontSize(ed: MarkdownEditor, size: number): void {
  js_mdedit_set_font_size(ed.id, size);
}

export function setAccent(ed: MarkdownEditor, r: number, g: number, b: number): void {
  js_mdedit_set_accent(ed.id, r, g, b);
}

/** iOS keyboard toolbar items; [] removes the toolbar. No-op on macOS. */
export function setToolbar(ed: MarkdownEditor, items: string[]): void {
  js_mdedit_set_toolbar(ed.id, items.join(","));
}

/** Words in the text, not counting Markdown markers. */
export function wordCount(ed: MarkdownEditor): number {
  return js_mdedit_word_count(ed.id);
}

/** Drop the editor's callbacks. The widget itself belongs to the layout. */
export function destroyEditor(ed: MarkdownEditor): void {
  js_mdedit_destroy(ed.id);
}

/**
 * Reading mode: read-only, Markdown markers hidden, so the text reads like
 * the rendered article (headings, emphasis, links, lists, quotes, code).
 */
export function setPreview(ed: MarkdownEditor, preview: boolean): void {
  js_mdedit_set_preview(ed.id, preview ? 1 : 0);
}
