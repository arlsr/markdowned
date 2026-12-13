//! Markdown -> per-byte style flags + block metadata (lines, tables, images, links).
//! Rendering rule: bytes with `CONTENT` are shown styled; `GHOST` bytes keep their
//! width but are transparent (overlays paint bullets/quote bars over them); all
//! other bytes are markup and collapse to near-zero width on inactive lines.
use pulldown_cmark::{Alignment, Event, Options, Parser, Tag, TagEnd};
use std::ops::Range;

pub mod f {
    pub const CONTENT: u16 = 1;
    pub const GHOST: u16 = 1 << 1;
    pub const STRONG: u16 = 1 << 2;
    pub const EMPH: u16 = 1 << 3;
    pub const STRIKE: u16 = 1 << 4;
    pub const CODE: u16 = 1 << 5;
    pub const LINK: u16 = 1 << 6;
    pub const IMAGE: u16 = 1 << 7;
    pub const HTML: u16 = 1 << 8;
    pub const CODEBLOCK: u16 = 1 << 9;
    pub const RAW: u16 = 1 << 10;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LineKind {
    #[default]
    Text,
    Heading(u8),
    Code,
    Rule,
    Table(u32),
    Image(u32),
}

#[derive(Clone, Debug, Default)]
pub struct Line {
    pub start: usize,
    /// Exclusive, excludes the '\n'.
    pub end: usize,
    pub char_start: usize,
    pub kind: LineKind,
}

#[derive(Clone, Debug)]
pub struct Link {
    pub range: Range<usize>,
    pub url: String,
}

#[derive(Clone, Debug)]
pub struct ImageLine {
    #[allow(dead_code)]
    pub line: usize,
    pub dest: String,
}

#[derive(Clone, Debug, Default)]
pub struct TableRow {
    #[allow(dead_code)]
    pub line: usize,
    pub header: bool,
    pub cells: Vec<Range<usize>>,
}

#[derive(Clone, Debug, Default)]
pub struct Table {
    pub first_line: usize,
    pub last_line: usize,
    pub aligns: Vec<Alignment>,
    pub rows: Vec<TableRow>,
}

#[derive(Default)]
pub struct Parsed {
    pub flags: Vec<u16>,
    pub lines: Vec<Line>,
    pub links: Vec<Link>,
    pub images: Vec<ImageLine>,
    pub tables: Vec<Table>,
    pub bullets: Vec<usize>,
    pub tasks: Vec<(usize, bool)>,
    pub quotes: Vec<usize>,
}

impl Parsed {
    pub fn line_of(&self, byte: usize) -> usize {
        self.lines.partition_point(|l| l.start <= byte).saturating_sub(1)
    }

    pub fn byte_to_char(&self, text: &str, byte: usize) -> usize {
        let l = &self.lines[self.line_of(byte)];
        l.char_start + text[l.start..byte.min(text.len())].chars().count()
    }

    pub fn char_to_byte(&self, text: &str, ch: usize) -> usize {
        let i = self.lines.partition_point(|l| l.char_start <= ch).saturating_sub(1);
        let l = &self.lines[i];
        let seg = &text[l.start..];
        seg.char_indices().nth(ch - l.char_start).map_or(text.len(), |(b, _)| l.start + b)
    }

    fn set(&mut self, r: Range<usize>, bits: u16) {
        let end = r.end.min(self.flags.len());
        self.flags[r.start.min(end)..end].iter_mut().for_each(|b| *b |= bits);
    }
}
fn split_lines(text: &str) -> Vec<Line> {
    let mut lines = Vec::with_capacity(text.len() / 40 + 1);
    let (mut start, mut chars) = (0, 0);
    for seg in text.split('\n') {
        let end = start + seg.len();
        lines.push(Line { start, end, char_start: chars, kind: LineKind::Text });
        chars += seg.chars().count() + 1;
        start = end + 1;
    }
    lines
}

/// Line index span of a byte range.
fn span(p: &Parsed, r: &Range<usize>) -> Range<usize> {
    p.line_of(r.start)..p.line_of(r.end.saturating_sub(1).max(r.start)) + 1
}

fn set_kind(p: &mut Parsed, r: &Range<usize>, kind: LineKind) {
    for i in span(p, r) {
        p.lines[i].kind = kind;
    }
}

pub fn parse(text: &str) -> Parsed {
    let b = text.as_bytes();
    let mut p = Parsed { flags: vec![0; text.len()], lines: split_lines(text), ..Default::default() };
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let (mut stack, mut inline, mut depth, mut quote_depth) = (Vec::<u16>::new(), 0u16, 0, 0);
    let mut in_code = false;
    let mut covered: Vec<Range<usize>> = Vec::new();

    for (ev, r) in Parser::new_ext(text, opts).into_offset_iter() {
        if depth == 0 && !matches!(ev, Event::End(_)) {
            covered.push(r.clone());
        }
        match ev {
            Event::Start(tag) => {
                depth += 1;
                let bit = match tag {
                    Tag::Heading { level, .. } => { set_kind(&mut p, &r, LineKind::Heading(level as u8)); 0 }
                    Tag::CodeBlock(_) => { in_code = true; set_kind(&mut p, &r, LineKind::Code); 0 }
                    Tag::BlockQuote(_) => {
                        if quote_depth == 0 {
                            mark_quotes(&mut p, b, &r);
                        }
                        quote_depth += 1;
                        0
                    }
                    Tag::Item => {
                        if matches!(b.get(r.start), Some(b'-' | b'*' | b'+')) {
                            p.set(r.start..r.start + 1, f::GHOST);
                            gap_after(&mut p, b, r.start + 1);
                            p.bullets.push(r.start);
                        } else {
                            let n = b[r.start..].iter().take_while(|c| c.is_ascii_digit()).count();
                            p.set(r.start..(r.start + n + 1).min(r.end), f::CONTENT);
                            gap_after(&mut p, b, (r.start + n + 1).min(r.end));
                        }
                        0
                    }
                    Tag::Table(aligns) => {
                        let s = span(&p, &r);
                        let idx = p.tables.len() as u32;
                        p.tables.push(Table { first_line: s.start, last_line: s.end - 1, aligns, rows: vec![] });
                        set_kind(&mut p, &r, LineKind::Table(idx));
                        0
                    }
                    Tag::TableHead | Tag::TableRow => {
                        let row = TableRow { line: p.line_of(r.start), header: matches!(tag, Tag::TableHead), cells: vec![] };
                        if let Some(t) = p.tables.last_mut() { t.rows.push(row) }
                        0
                    }
                    Tag::TableCell => {
                        if let Some(row) = p.tables.last_mut().and_then(|t| t.rows.last_mut()) { row.cells.push(r.clone()) }
                        0
                    }
                    Tag::Strong => f::STRONG,
                    Tag::Emphasis => f::EMPH,
                    Tag::Strikethrough => f::STRIKE,
                    Tag::Link { dest_url, .. } => {
                        p.links.push(Link { range: r.clone(), url: dest_url.to_string() });
                        f::LINK
                    }
                    Tag::Image { dest_url, .. } => {
                        image_line(&mut p, text, &r, &dest_url);
                        f::IMAGE
                    }
                    _ => 0,
                };
                stack.push(bit);
                inline = stack.iter().fold(0, |a, x| a | x);
            }
            Event::End(end) => {
                depth -= 1;
                match end {
                    TagEnd::CodeBlock => in_code = false,
                    TagEnd::BlockQuote(_) => quote_depth -= 1,
                    _ => {}
                }
                stack.pop();
                inline = stack.iter().fold(0, |a, x| a | x);
            }
            Event::Text(_) => p.set(r, f::CONTENT | inline | if in_code { f::CODEBLOCK } else { 0 }),
            Event::Code(_) => p.set(code_inner(b, r), f::CONTENT | f::CODE | inline),
            Event::Html(_) | Event::InlineHtml(_) => p.set(r, f::CONTENT | f::HTML),
            Event::Rule => { set_kind(&mut p, &r, LineKind::Rule); p.set(r, f::GHOST) }
            Event::TaskListMarker(done) => { p.tasks.push((r.start, done)); p.set(r.clone(), f::GHOST); gap_after(&mut p, b, r.end) }
            Event::SoftBreak | Event::HardBreak => {}
            _ => p.set(r, f::CONTENT | inline),
        }
    }
    finish(&mut p, b, &covered);
    p
}
/// Keeps the spaces after a list marker visible so the marker is separated from its text.
fn gap_after(p: &mut Parsed, b: &[u8], mut i: usize) {
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
        p.flags[i] |= f::CONTENT;
        i += 1;
    }
}

/// Ghost the `>` markers at the start of each line in a block quote.
fn mark_quotes(p: &mut Parsed, b: &[u8], r: &Range<usize>) {
    for li in span(p, r) {
        let (mut i, end) = (p.lines[li].start, p.lines[li].end);
        loop {
            while i < end && b[i] == b' ' {
                i += 1;
            }
            if i < end && b[i] == b'>' {
                p.set(i..i + 1, f::GHOST);
                p.quotes.push(i);
                i += 1;
            } else {
                break;
            }
        }
    }
}

/// If the image is the only thing on its line, record it as a block image.
fn image_line(p: &mut Parsed, text: &str, r: &Range<usize>, dest: &str) {
    let li = p.line_of(r.start);
    let l = &p.lines[li];
    if l.kind != LineKind::Text || r.end > l.end {
        return;
    }
    let s = &text[l.start..l.end];
    let lead = s.len() - s.trim_start().len();
    let trail = s.len() - s.trim_end().len();
    if l.start + lead == r.start && l.end - trail == r.end {
        p.lines[li].kind = LineKind::Image(p.images.len() as u32);
        p.images.push(ImageLine { line: li, dest: dest.to_string() });
    }
}

/// Content range of an inline code span (strip backtick fences and one padding space).
fn code_inner(b: &[u8], r: Range<usize>) -> Range<usize> {
    let s = &b[r.clone()];
    let n = s.iter().take_while(|&&c| c == b'`').count();
    let m = s.iter().rev().take_while(|&&c| c == b'`').count().min(n);
    let (mut a, mut z) = (r.start + n, r.end - m);
    if z >= a + 2 && b[a] == b' ' && b[z - 1] == b' ' && b[a..z].iter().any(|&c| c != b' ') {
        a += 1;
        z -= 1;
    }
    a..z.max(a)
}

/// Bytes outside any block (e.g. link reference definitions) are shown raw;
/// leading indentation keeps its width so nested lists stay indented.
fn finish(p: &mut Parsed, b: &[u8], covered: &[Range<usize>]) {
    let mut pos = 0;
    for r in covered.iter().chain(std::iter::once(&(b.len()..b.len()))) {
        for i in pos..r.start.min(b.len()) {
            if b[i] != b'\n' && p.flags[i] == 0 {
                p.flags[i] = f::RAW | f::CONTENT;
            }
        }
        pos = pos.max(r.end);
    }
    for li in 0..p.lines.len() {
        let (s, e) = (p.lines[li].start, p.lines[li].end);
        for i in s..e {
            if !matches!(b[i], b' ' | b'\t') || p.flags[i] != 0 {
                break;
            }
            p.flags[i] = f::GHOST;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(text: &str) -> String {
        let p = parse(text);
        text.char_indices().filter(|(i, c)| *c == '\n' || p.flags[*i] & f::CONTENT != 0).map(|(_, c)| c).collect()
    }

    #[test]
    fn inline_markers_hidden() {
        assert_eq!(shown("a **b** _c_ ~~d~~ `e` [f](g)"), "a b c d e f");
    }

    #[test]
    fn blocks() {
        let t = "# H\n\n- item\n> q\n\n---\n\n```rs\nx\n```\n\n![a](p.png)\n\n[r]: http://x";
        let p = parse(t);
        assert_eq!(p.lines[0].kind, LineKind::Heading(1));
        assert_eq!(p.bullets, vec![5]);
        assert_eq!(p.quotes.len(), 1);
        assert_eq!(p.lines[5].kind, LineKind::Rule);
        assert_eq!(p.lines[8].kind, LineKind::Code);
        assert!(matches!(p.lines[11].kind, LineKind::Image(0)));
        assert_eq!(p.images[0].dest, "p.png");
        assert!(shown(t).ends_with("[r]: http://x"));
    }

    #[test]
    fn table_and_tasks() {
        let p = parse("| a | b |\n|---|:-:|\n| 1 | 2 |\n\n- [x] done");
        assert_eq!(p.tables[0].rows.len(), 2);
        assert_eq!(p.tables[0].rows[1].cells.len(), 2);
        assert_eq!(p.tables[0].aligns[1], Alignment::Center);
        assert_eq!(p.tasks[0].1, true);
    }

    #[test]
    fn char_mapping() {
        let t = "héllo\nwörld";
        let p = parse(t);
        for (ci, (bi, _)) in t.char_indices().enumerate() {
            assert_eq!(p.byte_to_char(t, bi), ci);
            assert_eq!(p.char_to_byte(t, ci), bi);
        }
    }
}
