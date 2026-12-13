//! Builds the egui `LayoutJob`: the active line (or active table) is shown raw with
//! markers visible; every other line is rendered with markup collapsed.
use crate::parse::{LineKind, Parsed, Table, f};
use eframe::egui::text::{LayoutJob, LayoutSection, TextFormat, TextWrapping};
use eframe::egui::{Color32, FontFamily, FontId, Stroke, Visuals};
use pulldown_cmark::Alignment;

/// Font size used for collapsed markup (near-zero width, transparent).
pub const HIDDEN: f32 = 0.5;
pub const CELL_PAD: f32 = 8.0;
/// Extra space added after a list or task item that is followed by another item.
pub const ITEM_GAP: f32 = 8.0;

pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

#[derive(Clone, PartialEq)]
pub struct Theme {
    pub text: Color32,
    pub strong: Color32,
    pub dim: Color32,
    pub marker: Color32,
    pub link: Color32,
    pub code_bg: Color32,
    pub size: f32,
    pub mono: f32,
    pub bold: FontFamily,
}

impl Theme {
    pub fn new(v: &Visuals) -> Self {
        Self {
            text: if v.dark_mode { Color32::from_gray(225) } else { v.text_color() },
            strong: v.strong_text_color(),
            dim: v.weak_text_color(),
            marker: if v.dark_mode { Color32::from_rgb(150, 130, 200) } else { Color32::from_rgb(120, 90, 170) },
            link: v.hyperlink_color,
            code_bg: v.code_bg_color,
            size: 16.0,
            mono: 14.0,
            bold: bold(),
        }
    }

    pub fn heading_size(&self, level: u8) -> f32 {
        self.size * [1.75, 1.5, 1.3, 1.15, 1.0, 0.9][(level.max(1) - 1).min(5) as usize]
    }

    fn base_font(&self, kind: LineKind) -> FontId {
        match kind {
            LineKind::Heading(n) => FontId::new(self.heading_size(n), self.bold.clone()),
            LineKind::Code => FontId::monospace(self.mono),
            _ => FontId::proportional(self.size),
        }
    }

    fn hidden(&self) -> TextFormat {
        TextFormat { font_id: FontId::proportional(HIDDEN), color: Color32::TRANSPARENT, ..Default::default() }
    }

    /// Text format for a run of bytes sharing the same flags.
    fn format(&self, fl: u16, kind: LineKind, raw: bool, header: bool) -> TextFormat {
        let mut tf = TextFormat { font_id: self.base_font(kind), color: self.text, ..Default::default() };
        if fl & f::CONTENT == 0 {
            if raw {
                tf.color = self.marker;
            } else if fl & f::GHOST != 0 {
                tf.color = Color32::TRANSPARENT;
            } else {
                return self.hidden();
            }
            return tf;
        }
        if fl & (f::CODE | f::CODEBLOCK) != 0 {
            tf.font_id = FontId::monospace(self.mono);
            if fl & f::CODE != 0 {
                tf.background = self.code_bg;
            }
        } else if fl & f::STRONG != 0 || header {
            tf.font_id.family = self.bold.clone();
            tf.color = self.strong;
        }
        if fl & (f::EMPH | f::IMAGE) != 0 {
            tf.italics = true;
        }
        if fl & (f::RAW | f::HTML | f::IMAGE) != 0 {
            tf.color = self.dim;
        }
        if fl & f::LINK != 0 {
            tf.color = self.link;
            tf.underline = Stroke::new(1.0, self.link);
        }
        if fl & f::STRIKE != 0 {
            tf.strikethrough = Stroke::new(1.0, tf.color);
        }
        tf
    }
}

/// Column boundaries (x relative to the galley's left edge) for each table; empty when shown raw.
#[derive(Default, Clone)]
pub struct Extra {
    pub table_cols: Vec<Vec<f32>>,
}
pub struct Input<'a> {
    pub text: &'a str,
    pub parsed: &'a Parsed,
    pub active: Option<usize>,
    pub theme: &'a Theme,
    pub wrap: f32,
    /// Reserved display height per block image (0 = render as text).
    pub image_h: &'a [f32],
}

type Measure<'m> = dyn FnMut(&FontId, char) -> f32 + 'm;

/// Width of the visible content of a table cell.
fn cell_width(inp: &Input, r: &std::ops::Range<usize>, kind: LineKind, header: bool, m: &mut Measure) -> f32 {
    let fl = &inp.parsed.flags;
    inp.text[r.clone()]
        .char_indices()
        .filter(|(i, _)| fl[r.start + i] & f::CONTENT != 0)
        .map(|(i, c)| m(&inp.theme.format(fl[r.start + i], kind, false, header).font_id, c))
        .sum()
}

fn columns(inp: &Input, t: &Table, ti: u32, m: &mut Measure) -> Vec<f32> {
    let mut w = vec![0f32; t.aligns.len().max(1)];
    for row in &t.rows {
        for (j, c) in row.cells.iter().enumerate().take(w.len()) {
            w[j] = w[j].max(cell_width(inp, c, LineKind::Table(ti), row.header, m));
        }
    }
    let mut x = vec![0f32];
    for cw in w {
        x.push(x.last().copied().unwrap_or(0.0) + cw + 2.0 * CELL_PAD);
    }
    x
}

pub fn build(inp: &Input, m: &mut Measure) -> (LayoutJob, Extra) {
    let (text, p, t) = (inp.text, inp.parsed, inp.theme);
    let mut job = LayoutJob {
        text: text.to_owned(),
        wrap: TextWrapping { max_width: inp.wrap, ..Default::default() },
        ..Default::default()
    };
    let active_table = inp.active.and_then(|a| match p.lines.get(a)?.kind {
        LineKind::Table(ti) => Some(ti),
        _ => None,
    });
    let extra = Extra {
        table_cols: (p.tables.iter().enumerate())
            .map(|(i, tb)| if active_table == Some(i as u32) { vec![] } else { columns(inp, tb, i as u32, m) })
            .collect(),
    };
    let mut breaks: Vec<(usize, f32)> = Vec::new();

    // Lines that start with a bullet or task marker.
    let mut item = vec![false; p.lines.len()];
    for &b in p.bullets.iter().chain(p.tasks.iter().map(|(b, _)| b)) {
        item[p.line_of(b)] = true;
    }
    for (li, l) in p.lines.iter().enumerate() {
        let raw = inp.active == Some(li) || matches!(l.kind, LineKind::Table(ti) if active_table == Some(ti));
        let newline = (l.end < text.len()).then(|| l.end..l.end + 1);
        let push = |job: &mut LayoutJob, r: std::ops::Range<usize>, format: TextFormat, lead: f32| {
            job.sections.push(LayoutSection { leading_space: lead, byte_range: eframe::egui::text::ByteIndex(r.start)..eframe::egui::text::ByteIndex(r.end), format });
        };
        if let (false, LineKind::Image(i)) = (raw, l.kind) {
            let h = inp.image_h.get(i as usize).copied().unwrap_or(0.0);
            if h > 0.0 {
                let tf = TextFormat { line_height: Some(h), ..t.hidden() };
                push(&mut job, l.start..l.end, tf.clone(), 0.0);
                if let Some(r) = newline { push(&mut job, r, tf, 0.0) }
                continue;
            }
        }
        // Cell alignment: leading space before the first content byte of each cell.
        breaks.clear();
        let mut header = false;
        if let (false, LineKind::Table(ti)) = (raw, l.kind) {
            let (tb, cols) = (&p.tables[ti as usize], &extra.table_cols[ti as usize]);
            if let Some(row) = tb.rows.iter().find(|r| r.line == li) {
                header = row.header;
                for (j, c) in row.cells.iter().enumerate().take(cols.len() - 1) {
                    let Some(b0) = (c.start..c.end).find(|&b| p.flags[b] & f::CONTENT != 0) else { continue };
                    let slack = cols[j + 1] - cols[j] - 2.0 * CELL_PAD - cell_width(inp, c, l.kind, header, m);
                    let off = match tb.aligns.get(j) {
                        Some(Alignment::Center) => slack / 2.0,
                        Some(Alignment::Right) => slack,
                        _ => 0.0,
                    };
                    breaks.push((b0, cols[j] + CELL_PAD + off));
                }
            }
        }
        let (mut i, mut x, mut bi, mut visible) = (l.start, 0f32, 0, false);
        while i < l.end {
            let mut j = i + 1;
            while j < l.end && p.flags[j] == p.flags[i] && breaks.get(bi).is_none_or(|b| b.0 != j) {
                j += 1;
            }
            while !text.is_char_boundary(j) {
                j += 1;
            }
            let tf = t.format(p.flags[i], l.kind, raw, header);
            visible |= raw || p.flags[i] & (f::CONTENT | f::GHOST) != 0;
            let mut lead = 0.0;
            if breaks.get(bi).is_some_and(|b| b.0 == i) {
                lead = (breaks[bi].1 - x).max(0.0);
                bi += 1;
            }
            if !breaks.is_empty() {
                x += lead + text[i..j].chars().map(|c| m(&tf.font_id, c)).sum::<f32>();
            }
            push(&mut job, i..j, tf, lead);
            i = j;
        }
        if let Some(r) = newline {
            let collapsed = !visible && l.end > l.start;
            let gap = item[li] && item.get(li + 1) == Some(&true);
            let tf = if collapsed {
                t.hidden()
            } else {
                TextFormat {
                    color: Color32::TRANSPARENT,
                    font_id: t.base_font(l.kind),
                    line_height: gap.then(|| t.size * 1.2 + ITEM_GAP),
                    ..Default::default()
                }
            };
            push(&mut job, r, tf, 0.0);
        }
    }
    (job, extra)
}
