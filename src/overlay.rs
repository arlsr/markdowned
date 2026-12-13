//! Painting the text layout can't express: code block backgrounds, bullets,
//! checkboxes, quote bars, rules, table grids and block images.
use crate::layout::{Extra, Theme};
use crate::parse::{LineKind, Parsed};
use eframe::egui::text::{CCursor, CharIndex};
use eframe::egui::{Color32, Galley, Pos2, Rect, Shape, Stroke, TextureId, Vec2, pos2, vec2};
use std::ops::Range;

/// Row index range of each source line in the galley.
pub fn line_rows(g: &Galley) -> Vec<Range<u32>> {
    let mut out = Vec::new();
    let mut start = 0u32;
    for (i, r) in g.rows.iter().enumerate() {
        if r.ends_with_newline {
            out.push(start..i as u32 + 1);
            start = i as u32 + 1;
        }
    }
    out.push(start..g.rows.len() as u32);
    out
}

/// Display info for each block image: texture (None while loading) and size.
pub type ImgDisp = Option<(Option<TextureId>, Vec2)>;

pub struct Overlay<'a> {
    pub galley: &'a Galley,
    pub origin: Pos2,
    pub text: &'a str,
    pub p: &'a Parsed,
    pub rows: &'a [Range<u32>],
    pub extra: &'a Extra,
    pub theme: &'a Theme,
    pub active: Option<usize>,
    pub width: f32,
    pub images: &'a [ImgDisp],
}

impl Overlay<'_> {
    fn line_rect(&self, li: usize) -> Rect {
        let Some(r) = self.rows.get(li) else { return Rect::NOTHING };
        (r.start..r.end)
            .map(|i| self.galley.rows[i as usize].rect())
            .fold(Rect::NOTHING, |a, b| a.union(b))
            .translate(self.origin.to_vec2())
    }

    /// Screen rect covering `n` chars starting at byte `b`.
    fn glyph_rect(&self, b: usize, n: usize) -> Rect {
        let ci = self.p.byte_to_char(self.text, b);
        let a = self.galley.pos_from_cursor(CCursor::new(CharIndex(ci)));
        let z = self.galley.pos_from_cursor(CCursor::new(CharIndex(ci + n)));
        Rect::from_min_max(a.min, pos2(z.min.x.max(a.min.x), a.max.y)).translate(self.origin.to_vec2())
    }

    fn active_table(&self) -> Option<u32> {
        match self.p.lines.get(self.active?)?.kind {
            LineKind::Table(t) => Some(t),
            _ => None,
        }
    }

    /// Visible source lines given a clip rect in screen space.
    fn visible(&self, clip: Rect) -> Range<usize> {
        let (top, bot) = (clip.top() - self.origin.y, clip.bottom() - self.origin.y);
        let rows = &self.galley.rows;
        let r0 = rows.partition_point(|r| r.rect().max.y < top) as u32;
        let r1 = rows.partition_point(|r| r.rect().min.y <= bot) as u32;
        let l0 = self.rows.partition_point(|lr| lr.end <= r0);
        let l1 = self.rows.partition_point(|lr| lr.start < r1);
        l0..l1.max(l0)
    }

    /// Items (sorted byte positions) that fall inside `lines` and not on the active line.
    fn items<'b, T>(&self, v: &'b [T], key: impl Fn(&T) -> usize, lines: &Range<usize>) -> &'b [T] {
        let (Some(a), Some(z)) = (self.p.lines.get(lines.start), self.p.lines.get(lines.end.saturating_sub(1))) else {
            return &[];
        };
        let i = v.partition_point(|x| key(x) < a.start);
        let j = v.partition_point(|x| key(x) <= z.end);
        &v[i..j.max(i)]
    }
    /// Fills `under` (painted below the text) and `over` (painted on top) for the visible area.
    pub fn paint(&self, clip: Rect, under: &mut Vec<Shape>, over: &mut Vec<Shape>) {
        let t = self.theme;
        let lines = self.visible(clip);
        let active_table = self.active_table();
        let (left, right) = (self.origin.x, self.origin.x + self.width);
        let grid = Stroke::new(1.0, t.dim.gamma_multiply(0.5));
        let mut drawn_table = None;
        for li in lines.clone() {
            let kind = self.p.lines[li].kind;
            let is_active = self.active == Some(li);
            let lr = self.line_rect(li);
            match kind {
                LineKind::Code => {
                    let r = Rect::from_x_y_ranges(left - 4.0..=right, lr.y_range());
                    under.push(Shape::rect_filled(r, 0.0, t.code_bg));
                }
                LineKind::Rule if !is_active => {
                    under.push(Shape::hline(left..=right, lr.center().y, Stroke::new(1.5, t.dim)));
                }
                LineKind::Image(i) if !is_active => match self.images.get(i as usize).copied().flatten() {
                    Some((Some(tex), size)) => {
                        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                        over.push(Shape::image(tex, Rect::from_min_size(lr.min, size), uv, Color32::WHITE));
                    }
                    Some((None, size)) => {
                        under.push(Shape::rect_filled(Rect::from_min_size(lr.min, size), 4.0, t.code_bg));
                    }
                    None => {}
                },
                LineKind::Table(ti) if active_table != Some(ti) && drawn_table != Some(ti) => {
                    drawn_table = Some(ti);
                    self.table(ti, grid, under, over);
                }
                _ => {}
            }
        }
        let skip = |b: usize| self.active == Some(self.p.line_of(b));
        for &b in self.items(&self.p.bullets, |x| *x, &lines) {
            if !skip(b) {
                over.push(Shape::circle_filled(self.glyph_rect(b, 1).center(), 2.5, t.text));
            }
        }
        for &(b, done) in self.items(&self.p.tasks, |x| x.0, &lines) {
            if skip(b) {
                continue;
            }
            let g = self.glyph_rect(b, 3);
            let s = (g.height() * 0.6).min(14.0);
            let r = Rect::from_center_size(g.center(), vec2(s, s));
            if done {
                over.push(Shape::rect_filled(r, 3.0, t.link));
                let pts = [r.left_center() + vec2(s * 0.2, 0.0), r.center_bottom() - vec2(s * 0.1, s * 0.25), r.right_top() + vec2(-s * 0.2, s * 0.25)];
                over.push(Shape::line(pts.to_vec(), Stroke::new(2.0, Color32::WHITE)));
            } else {
                over.push(Shape::rect_stroke(r, 3.0, Stroke::new(1.5, t.dim), eframe::egui::StrokeKind::Inside));
            }
        }
        for &b in self.items(&self.p.quotes, |x| *x, &lines) {
            if !skip(b) {
                let (g, lr) = (self.glyph_rect(b, 1), self.line_rect(self.p.line_of(b)));
                under.push(Shape::vline(g.center().x, lr.y_range(), Stroke::new(3.0, t.dim.gamma_multiply(0.6))));
            }
        }
    }

    fn table(&self, ti: u32, grid: Stroke, under: &mut Vec<Shape>, over: &mut Vec<Shape>) {
        let (tb, cols) = (&self.p.tables[ti as usize], &self.extra.table_cols[ti as usize]);
        let (Some(&c0), Some(&cn)) = (cols.first(), cols.last()) else { return };
        let x = |c: f32| self.origin.x + c;
        let top = self.line_rect(tb.first_line).top();
        let bot = self.line_rect(tb.last_line).bottom();
        for row in &tb.rows {
            let r = self.line_rect(row.line);
            if row.header {
                let hr = Rect::from_x_y_ranges(x(c0)..=x(cn), r.y_range());
                under.push(Shape::rect_filled(hr, 0.0, self.theme.code_bg));
            }
            over.push(Shape::hline(x(c0)..=x(cn), r.top(), grid));
        }
        over.push(Shape::hline(x(c0)..=x(cn), bot, grid));
        for &c in cols {
            over.push(Shape::vline(x(c), top..=bot, grid));
        }
    }
}
