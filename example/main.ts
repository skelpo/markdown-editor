// Example: a Markdown editor with a formatting bar (macOS) / keyboard
// toolbar (iOS). Build from this directory:
//   npm install && RUSTUP_TOOLCHAIN=nightly-2026-10-04 perry compile main.ts -o build/example
import { App, Button, HStack, VStack, Spacer, setPadding, widgetMatchParentWidth, widgetSetHugging } from "perry/ui";
import { Format, markdownEditor, runFormat, setPreview } from "@skelpo/markdown-editor";

const SAMPLE = `# Spring menu

Our **new seasonal menu** is here, with _wild garlic_ from the Odenwald and ~~winter~~ spring vegetables.

## What's new

- Wild garlic soup with \`crème fraîche\`
- Asparagus, three ways
- [ ] Rhubarb tart (coming soon)

1. Book a table
2. Bring friends

> "The best asparagus in town." — Frankfurter Rundschau

Read more on [our blog](https://example.com/blog) or at https://example.com.

\`\`\`
opening hours: Tue–Sun 12:00–22:00
\`\`\`

---

![The terrace](/api/v1/media/12/raw)
`;

let preview = false;
const ed = markdownEditor({
  text: SAMPLE,
  placeholder: "Write something…",
  accent: [0.76, 0.33, 0.0],
  toolbar: ["h2", "h3", "bold", "italic", "link", "action:photo:1", "bullet", "numbered", "quote", "code", "undo", "redo"],
  onChange: () => {},
  onAction: (code: number) => {
    console.log(`toolbar action ${code}`);
  },
});

const bar = HStack(6, [
  Button("H2", () => runFormat(ed, Format.Heading2)),
  Button("Bold", () => runFormat(ed, Format.Bold)),
  Button("Italic", () => runFormat(ed, Format.Italic)),
  Button("Link", () => runFormat(ed, Format.Link)),
  Button("List", () => runFormat(ed, Format.BulletList)),
  Button("Quote", () => runFormat(ed, Format.Quote)),
  Spacer(),
  Button("Preview", () => {
    preview = !preview;
    setPreview(ed, preview);
  }),
]);
setPadding(bar, 8, 12, 8, 12);
widgetSetHugging(ed.widget, 1);
const root = VStack(0, [bar, ed.widget]);
widgetMatchParentWidth(bar);
widgetMatchParentWidth(ed.widget);

App({ title: "Markdown editor", width: 760, height: 820, body: root });
