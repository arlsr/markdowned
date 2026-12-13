# markdowned

markdowned is a fast, low-memory Markdown editor built with Rust and egui. The line you are editing is shown as raw Markdown, and every other line is rendered, so you can see formatting without leaving the document.

## Features

- Open, edit, save, and create new files, with a prompt before discarding unsaved changes.
- Inline formatting: **bold**, *italic*, ~~strikethrough~~, `inline code`.
- Headings, bulleted and numbered lists, task lists, block quotes, horizontal rules, and fenced code blocks.
- Tables rendered as grids, with left, centre, and right alignment.
- Images are loaded from local paths only. Remote images are never fetched.
- Ctrl+click links: `http`, `https`, and `mailto` links open in your browser. Relative `.md` links open in the editor.
- Drag and drop files onto the window to open them.

## Shortcuts

| Shortcut | Action |
|----------|--------|
| Ctrl+N | New file |
| Ctrl+O | Open file |
| Ctrl+S | Save |
| Ctrl+Shift+S | Save as |

## Build

```sh
cargo build --release
```

On Linux, install the development packages for libxkbcommon, X11, and Wayland. The UI renders through OpenGL using glow, so OpenGL development libraries are also required (for example, `libgl1-mesa-dev` on Debian and Ubuntu). The binary is written to `target/release/markdowned`.

## Usage

```sh
markdowned [file.md]
```

Run without arguments to start with an empty document. A sample document that uses every feature is in `sample/showcase.md`.

## Fonts and Licence

Body text uses Ubuntu Light, which is bundled with egui. DejaVu Sans Bold, used for headings and bold text, is embedded from `assets/fonts`. Its licence is in `assets/fonts/LICENSE-DejaVu.txt`.
