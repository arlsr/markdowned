//! Keystroke latency benchmark (run with `--ignored --nocapture`).
use crate::{layout, parse};
use eframe::egui::{self, FontDefinitions, FontFamily, FontId};
use std::time::Instant;

const BLOCK: &str = r#"# Heading 1

Paragraph with **bold**, _emph_, `code` and [link](https://example.com/x).

- item one
- item two with *star*
  - nested item

1. first
2. second

- [x] done task
- [ ] open task

> quoted **text**
> second quote line

```rust
fn main() { let x = 1; }
```

| a | b | c | d |
|---|:-:|--:|---|
| 1 | 2 | 3 | 4 |
| 5 | **6** | 7 | 8 |
| 9 | 10 | 11 | 12 |
| 13 | 14 | 15 | 16 |

"#;

fn corpus() -> String {
    let mut s = String::with_capacity(1_100_000);
    let mut n = 0;
    while s.len() < 1_000_000 {
        s.push_str(BLOCK);
        s.push_str(&format!("## Section {n}\n\n_Some_ `inline` **strong** text ~~gone~~ here.\n\n"));
        n += 1;
    }
    s
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1e3
}

fn input<'a>(
    text: &'a str,
    parsed: &'a parse::Parsed,
    active: Option<usize>,
    theme: &'a layout::Theme,
    image_h: &'a [f32],
) -> layout::Input<'a> {
    layout::Input { text, parsed, active, theme, wrap: 800.0, image_h }
}

#[test]
#[ignore]
fn keystroke_1mb() {
    let text = corpus();
    let ctx = egui::Context::default();
    let mut defs = FontDefinitions::default();
    let prop = defs.families[&FontFamily::Proportional].clone();
    defs.families.insert(layout::bold(), prop);
    ctx.set_fonts(defs);
    let _ = ctx.run_ui(Default::default(), |_| {});
    let theme = layout::Theme::new(&eframe::egui::Visuals::dark());
    let empty: &[f32] = &[];
    eprintln!("corpus: {} bytes", text.len());

    // (a) parse
    let t = Instant::now();
    let parsed = parse::parse(&text);
    eprintln!("(a) parse: {:.3} ms", ms(t));

    // (b) build
    let t = Instant::now();
    let job = ctx.fonts_mut(|fv| {
        layout::build(&input(&text, &parsed, None, &theme, empty), &mut |id: &FontId, c: char| fv.glyph_width(id, c)).0
    });
    eprintln!("(b) build: {:.3} ms", ms(t));

    // (c) first layout
    let t = Instant::now();
    let _galley = ctx.fonts_mut(|fv| fv.layout_job(job));
    eprintln!("(c) first layout_job: {:.3} ms", ms(t));

    // (d) keystroke: insert one char mid-document, then reparse + build + layout
    let mid = text.len() / 2;
    let mut edited = text.clone();
    edited.insert(mid, 'x');
    let (mut tp, mut tb, mut tl) = (0.0, 0.0, 0.0);
    for _ in 0..20 {
        let t = Instant::now();
        let p2 = parse::parse(&edited);
        tp += ms(t);
        let t = Instant::now();
        let job = ctx.fonts_mut(|fv| {
            layout::build(&input(&edited, &p2, None, &theme, empty), &mut |id: &FontId, c: char| fv.glyph_width(id, c)).0
        });
        tb += ms(t);
        let t = Instant::now();
        let _g = ctx.fonts_mut(|fv| fv.layout_job(job));
        tl += ms(t);
    }
    eprintln!(
        "(d) keystroke avg of 20: parse {:.3} ms, build {:.3} ms, layout {:.3} ms, total {:.3} ms",
        tp / 20.0,
        tb / 20.0,
        tl / 20.0,
        (tp + tb + tl) / 20.0
    );

    // (e) active-line move: build + layout only, no reparse
    let parsed = parse::parse(&edited);
    let li = parsed.line_of(mid);
    let (mut tb, mut tl) = (0.0, 0.0);
    for i in 0..20 {
        let active = Some(li + (i % 2));
        let t = Instant::now();
        let job = ctx.fonts_mut(|fv| {
            layout::build(&input(&edited, &parsed, active, &theme, empty), &mut |id: &FontId, c: char| fv.glyph_width(id, c)).0
        });
        tb += ms(t);
        let t = Instant::now();
        let _g = ctx.fonts_mut(|fv| fv.layout_job(job));
        tl += ms(t);
    }
    eprintln!(
        "(e) active-line move avg of 20: build {:.3} ms, layout {:.3} ms, total {:.3} ms",
        tb / 20.0,
        tl / 20.0,
        (tb + tl) / 20.0
    );
}
