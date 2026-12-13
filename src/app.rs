//! Application state, the editor widget, file actions and dialogs.
#![allow(deprecated)]
use crate::doc::{self, LineEnding, LoadedFile};
use crate::images::{ImageCache, ImageState};
use crate::layout::{self, Extra, Input, Theme};
use crate::overlay::{self, ImgDisp, Overlay};
use crate::parse::{self, Parsed};
use eframe::egui::{self, Galley, Key, KeyboardShortcut, Modifiers, Shape, TextBuffer, ViewportCommand};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc::Receiver, mpsc::TryRecvError};

pub type Pending = Receiver<(PathBuf, std::io::Result<LoadedFile>)>;

#[derive(Clone)]
enum Action {
    New,
    Open(Option<PathBuf>),
    Close,
}

/// Parse + layout cache used by the TextEdit layouter. Rebuilt only when the text,
/// active line, wrap width, theme or image sizes change.
#[derive(Default)]
struct View {
    text: String,
    parsed: Parsed,
    key: Option<(Option<usize>, u32, Vec<u32>)>,
    theme: Option<Theme>,
    galley: Option<Arc<Galley>>,
    extra: Extra,
    rows: Vec<Range<u32>>,
    images: Vec<ImgDisp>,
}

impl View {
    fn sync(&mut self, text: &str) {
        if self.text != text || self.parsed.lines.is_empty() {
            self.text.clear();
            self.text.push_str(text);
            self.parsed = parse::parse(text);
            self.key = None;
        }
    }

    fn active(&self) -> Option<usize> {
        self.key.as_ref().and_then(|k| k.0)
    }

    fn layout(&mut self, ui: &egui::Ui, text: &str, wrap: f32, active: Option<usize>, imgs: &mut ImageCache, base: Option<&Path>) -> Arc<Galley> {
        self.sync(text);
        let theme = Theme::new(ui.visuals());
        self.images.clear();
        let mut heights = Vec::with_capacity(self.parsed.images.len());
        for im in &self.parsed.images {
            let d = match imgs.get(base, &im.dest) {
                ImageState::Ready { tex, size } => {
                    let s = (wrap / size.x).min(600.0 / size.y).min(1.0);
                    Some((Some(tex.id()), size * s))
                }
                ImageState::Loading => Some((None, egui::vec2(wrap.min(200.0), 32.0))),
                ImageState::Failed(_) => None,
            };
            heights.push(d.map_or(0f32, |d| d.1.y).to_bits());
            self.images.push(d);
        }
        let key = (active, wrap.to_bits(), heights);
        if self.key.as_ref() == Some(&key) && self.theme.as_ref() == Some(&theme) {
            if let Some(g) = &self.galley {
                return g.clone();
            }
        }
        let image_h: Vec<f32> = key.2.iter().map(|b| f32::from_bits(*b)).collect();
        let inp = Input { text, parsed: &self.parsed, active, theme: &theme, wrap, image_h: &image_h };
        let (job, extra) = ui.ctx().fonts_mut(|fv| layout::build(&inp, &mut |id, c| fv.glyph_width(id, c)));
        let galley = ui.ctx().fonts_mut(|fv| fv.layout_job(job));
        self.rows = overlay::line_rows(&galley);
        self.extra = extra;
        self.key = Some(key);
        self.theme = Some(theme);
        self.galley = Some(galley.clone());
        galley
    }

    /// Link under a screen position, if any.
    fn link_at(&self, galley: &Galley, origin: egui::Pos2, pos: egui::Pos2) -> Option<String> {
        let ci = galley.cursor_from_pos(pos - origin).index.0;
        let b = self.parsed.char_to_byte(&self.text, ci);
        self.parsed.links.iter().find(|l| l.range.contains(&b)).map(|l| l.url.clone())
    }
}
pub struct App {
    text: String,
    path: Option<PathBuf>,
    line_ending: LineEnding,
    dirty: bool,
    pending: Option<Pending>,
    images: ImageCache,
    view: View,
    active: Option<usize>,
    confirm: Option<Action>,
    allow_close: bool,
    status: String,
    title: String,
    focus_pending: bool,
    /// Cursor line and its top relative to the viewport, from the last pass (only while visible).
    anchor: Option<(usize, f32)>,
    last_galley: Option<Arc<Galley>>,
    /// Scroll offset to apply on the next pass.
    scroll_fix: Option<f32>,
}

/// Editor geometry from one pass, in scroll-content coordinates.
struct Geo {
    galley: Arc<Galley>,
    /// Layout changed without an edit (line switched raw/rendered, image loaded, resize).
    relayout: bool,
    /// New top of the previous pass's anchor line.
    anchor_y: Option<f32>,
    /// Top of the current cursor line.
    line_y: Option<f32>,
    /// Cursor top and bottom.
    cursor: Option<(f32, f32)>,
}

fn install_fonts(ctx: &egui::Context) {
    use egui::{FontData, FontFamily};
    let mut fd = egui::FontDefinitions::default();
    fd.font_data.insert("dejavu-bold".into(), Arc::new(FontData::from_static(include_bytes!("../assets/fonts/DejaVuSans-Bold.ttf"))));
    let prop = fd.families.entry(FontFamily::Proportional).or_default();
    let mut bold = vec!["dejavu-bold".to_owned()];
    bold.extend(prop.iter().cloned());
    fd.families.insert(layout::bold(), bold);
    ctx.set_fonts(fd);
}

fn md_dialog() -> rfd::FileDialog {
    rfd::FileDialog::new().add_filter("Markdown", &["md", "markdown", "mdown", "txt"]).add_filter("All files", &["*"])
}

impl App {
    pub fn new(cc: &eframe::CreationContext, path: Option<PathBuf>, pending: Option<Pending>) -> Self {
        install_fonts(&cc.egui_ctx);
        Self {
            text: String::new(),
            path,
            line_ending: LineEnding::default(),
            dirty: false,
            pending,
            images: ImageCache::new(cc.egui_ctx.clone()),
            view: View::default(),
            active: None,
            confirm: None,
            allow_close: false,
            status: String::new(),
            title: String::new(),
            focus_pending: true,
            anchor: None,
            last_galley: None,
            scroll_fix: None,
        }
    }

    fn base_dir(&self) -> Option<PathBuf> {
        self.path.as_deref().and_then(Path::parent).map(|p| if p.as_os_str().is_empty() { PathBuf::from(".") } else { p.to_path_buf() })
    }

    fn set_doc(&mut self, path: Option<PathBuf>, text: String, line_ending: LineEnding) {
        self.text = text;
        self.path = path;
        self.line_ending = line_ending;
        self.dirty = false;
        self.active = None;
        self.status.clear();
        self.images.clear();
        self.focus_pending = true;
        self.anchor = None;
    }

    /// Unsaved changes exist only if the text differs from the file on disk.
    /// A whitespace-only document with no path is discarded without a prompt.
    /// Clears the dirty flag when the text already matches the file.
    fn needs_save(&mut self) -> bool {
        if !self.dirty {
            return false;
        }
        let changed = match &self.path {
            Some(p) => !doc::matches_disk(p, &self.text, self.line_ending),
            None => !self.text.trim().is_empty(),
        };
        if !changed {
            self.dirty = false;
        }
        changed
    }

    fn request(&mut self, ctx: &egui::Context, a: Action) {
        if self.needs_save() { self.confirm = Some(a) } else { self.perform(ctx, a) }
    }

    fn perform(&mut self, ctx: &egui::Context, a: Action) {
        match a {
            Action::New => self.set_doc(None, String::new(), LineEnding::Lf),
            Action::Open(p) => {
                let p = p.or_else(|| {
                    let d = md_dialog();
                    match self.base_dir() { Some(dir) => d.set_directory(dir), None => d }.pick_file()
                });
                if let Some(p) = p {
                    self.pending = Some(doc::spawn_load(p));
                }
            }
            Action::Close => {
                self.allow_close = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    /// Returns true if the document was saved.
    fn save(&mut self, save_as: bool) -> bool {
        let target = match (&self.path, save_as) {
            (Some(p), false) => Some(p.clone()),
            _ => md_dialog().set_file_name(doc::display_name(self.path.as_deref())).save_file(),
        };
        let Some(p) = target else { return false };
        match doc::save_atomic(&p, &self.text, self.line_ending) {
            Ok(()) => {
                if self.path.as_ref() != Some(&p) {
                    self.images.clear();
                }
                self.path = Some(p);
                self.dirty = false;
                self.status = "Saved".into();
                true
            }
            Err(e) => {
                self.status = format!("Save failed: {e}");
                false
            }
        }
    }
    fn poll_load(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.pending else { return };
        let msg = match rx.try_recv() {
            Ok(m) => m,
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(5));
                return;
            }
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                return;
            }
        };
        self.pending = None;
        match msg {
            (p, Ok(f)) => self.set_doc(Some(p), f.text, f.line_ending),
            (p, Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                self.set_doc(Some(p), String::new(), LineEnding::Lf);
                self.status = "New file".into();
            }
            (p, Err(e)) => self.status = format!("Open failed: {}: {e}", p.display()),
        }
    }

    fn handle_input(&mut self, ctx: &egui::Context) {
        let sc = KeyboardShortcut::new;
        let (save_as, save, new, open, close, dropped) = ctx.input_mut(|i| {
            (
                i.consume_shortcut(&sc(Modifiers::COMMAND | Modifiers::SHIFT, Key::S)),
                i.consume_shortcut(&sc(Modifiers::COMMAND, Key::S)),
                i.consume_shortcut(&sc(Modifiers::COMMAND, Key::N)),
                i.consume_shortcut(&sc(Modifiers::COMMAND, Key::O)),
                i.viewport().close_requested(),
                i.raw.dropped_files.first().map(|f| f.path().to_path_buf()),
            )
        });
        if close && self.needs_save() && !self.allow_close {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.confirm = Some(Action::Close);
        }
        if save_as {
            self.save(true);
        } else if save {
            self.save(false);
        }
        if new {
            self.request(ctx, Action::New);
        }
        if open {
            self.request(ctx, Action::Open(None));
        }
        if let Some(p) = dropped {
            self.request(ctx, Action::Open(Some(p)));
        }
    }

    fn menu(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                let item = |ui: &mut egui::Ui, label: &str, keys: &str| ui.add(egui::Button::new(label).shortcut_text(keys)).clicked();
                if item(ui, "New", "Ctrl+N") { self.request(&ctx, Action::New) }
                if item(ui, "Open…", "Ctrl+O") { self.request(&ctx, Action::Open(None)) }
                if item(ui, "Save", "Ctrl+S") { self.save(false); }
                if item(ui, "Save As…", "Ctrl+Shift+S") { self.save(true); }
                ui.separator();
                if item(ui, "Quit", "") { self.request(&ctx, Action::Close) }
            });
        });
    }

    /// Returns a link URL that was Ctrl+clicked.
    fn editor(&mut self, ui: &mut egui::Ui) -> Option<String> {
        let id = egui::Id::new("md-editor");
        let ctx = ui.ctx().clone();
        let base = self.base_dir();
        let mut sa = egui::ScrollArea::vertical().auto_shrink(false);
        if let Some(y) = self.scroll_fix.take() {
            sa = sa.vertical_scroll_offset(y);
        }
        let prev_line = self.anchor.map(|a| a.0);
        let prev_galley = self.last_galley.clone();
        let mut geo: Option<Geo> = None;
        let sa_out = sa.show(ui, |ui| {
            let origin = ui.max_rect().top();
            let bg = ui.painter().add(Shape::Noop);
            let act = if ctx.memory(|m| m.has_focus(id)) { self.active } else { None };
            let width = ui.available_width();
            let Self { text, view, images, dirty, active, focus_pending, .. } = self;
            let out = egui::TextEdit::multiline(text)
                .id(id)
                .frame(egui::Frame::NONE)
                .desired_width(width)
                .lock_focus(true)
                .layouter(&mut |ui: &egui::Ui, buf: &dyn TextBuffer, wrap: f32| view.layout(ui, buf.as_str(), wrap, act, images, base.as_deref()))
                .show(ui);
            let has_sel = out.cursor_range.is_some_and(|c| c.primary != c.secondary);
            let len = text.chars().count();
            let resp = out.response.clone();
            resp.context_menu(|ui| {
                let item = |ui: &mut egui::Ui, label: &str, enabled: bool, ev: egui::Event| {
                    if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                        ui.ctx().memory_mut(|m| m.request_focus(id));
                        ui.ctx().input_mut(|i| i.events.push(ev));
                    }
                };
                item(ui, "Cut", has_sel, egui::Event::Cut);
                item(ui, "Copy", has_sel, egui::Event::Copy);
                if ui.button("Paste").clicked() {
                    ui.ctx().memory_mut(|m| m.request_focus(id));
                    ui.ctx().send_viewport_cmd(ViewportCommand::RequestPaste);
                }
                ui.separator();
                if ui.button("Select All").clicked() {
                    let mut st = egui::TextEdit::load_state(&ctx, id).unwrap_or_default();
                    st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(len))));
                    st.store(&ctx, id);
                    ctx.memory_mut(|m| m.request_focus(id));
                }
            });
            if out.response.changed() {
                *dirty = true;
            }
            view.sync(text);
            if std::mem::take(focus_pending) {
                // Doc taller than the view: start at the top. Otherwise it fits, so put the cursor on the last line.
                let tall = out.galley.rect.height() > ui.clip_rect().height();
                let idx = if tall { 0 } else { text.chars().count() };
                ctx.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(id));
                let mut st = egui::TextEdit::load_state(&ctx, id).unwrap_or_default();
                let c = egui::text::CCursor::new(idx);
                st.cursor.set_char_range(Some(egui::text::CCursorRange::two(c, c)));
                st.store(&ctx, id);
                ctx.memory_mut(|m| m.request_focus(id));
                ctx.request_repaint();
            }
            let focused = out.response.has_focus();
            let new_active = out.cursor_range.filter(|_| focused).map(|c| {
                let b = view.parsed.char_to_byte(&view.text, c.primary.index.0);
                view.parsed.line_of(b)
            });
            if new_active != *active {
                *active = new_active;
                ctx.request_repaint();
            }
            {
                let rel = out.galley_pos.y - origin;
                let g = &out.galley;
                let line_y = |l: usize| view.parsed.lines.get(l).map(|ln| rel + g.pos_from_cursor(egui::text::CCursor::new(ln.char_start)).top());
                geo = Some(Geo {
                    galley: g.clone(),
                    relayout: !out.response.changed() && prev_galley.as_ref().is_some_and(|p| !Arc::ptr_eq(p, g)),
                    anchor_y: prev_line.and_then(line_y),
                    line_y: (*active).and_then(line_y),
                    cursor: out.cursor_range.filter(|_| focused).map(|c| {
                        let r = g.pos_from_cursor(c.primary);
                        (rel + r.top(), rel + r.bottom())
                    }),
                });
            }
            if let (Some(g), Some(theme)) = (&view.galley, &view.theme) {
                if Arc::ptr_eq(&out.galley, g) {
                    let (mut under, mut over) = (Vec::new(), Vec::new());
                    let ov = Overlay { galley: g, origin: out.galley_pos, text: &view.text, p: &view.parsed, rows: &view.rows, extra: &view.extra, theme, active: view.active(), width, images: &view.images };
                    ov.paint(ui.clip_rect(), &mut under, &mut over);
                    ui.painter().set(bg, Shape::Vec(under));
                    ui.painter().extend(over);
                }
            }
            let pos = out.response.hover_pos().filter(|_| ui.input(|i| i.modifiers.command))?;
            let url = view.link_at(&out.galley, out.galley_pos, pos)?;
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            out.response.clicked().then_some(url)
        });
        if let Some(g) = geo {
            self.keep_cursor_line(&ctx, sa_out.state.offset().y, sa_out.inner_rect.height(), sa_out.content_size.y, g);
        }
        sa_out.inner
    }

    /// A relayout moves text without the user scrolling. Pin the cursor line to its previous
    /// screen position, keep the cursor visible, and re-run the pass so there is no visible jump.
    /// Does nothing if the user had scrolled the cursor line out of view.
    fn keep_cursor_line(&mut self, ctx: &egui::Context, off: f32, view_h: f32, content_h: f32, g: Geo) {
        let mut fix = None;
        if let (true, Some((_, sy)), Some(y)) = (g.relayout, self.anchor, g.anchor_y) {
            let mut t = y - sy;
            if let Some((top, bot)) = g.cursor {
                if bot - t > view_h {
                    t = bot - view_h;
                }
                if top < t {
                    t = top;
                }
            }
            t = t.clamp(0.0, (content_h - view_h).max(0.0));
            if (t - off).abs() > 0.5 {
                fix = Some(t);
                ctx.request_discard("keep cursor line in view");
                ctx.request_repaint();
            }
        }
        let final_off = fix.unwrap_or(off);
        self.scroll_fix = fix;
        self.anchor = self.active.zip(g.line_y).map(|(l, y)| (l, y - final_off)).filter(|&(_, sy)| (0.0..view_h).contains(&sy));
        self.last_galley = Some(g.galley);
    }
}

impl App {
    fn update_title(&mut self, ctx: &egui::Context) {
        let t = format!("{}{} - markdowned", if self.dirty { "• " } else { "" }, doc::display_name(self.path.as_deref()));
        if t != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(t.clone()));
            self.title = t;
        }
    }

    fn status_bar(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(doc::display_name(self.path.as_deref()));
            if let Some(a) = self.active {
                ui.separator();
                ui.label(format!("Ln {}", a + 1));
            }
            ui.separator();
            ui.label(match self.line_ending { LineEnding::Lf => "LF", LineEnding::CrLf => "CRLF" });
            if self.pending.is_some() {
                ui.separator();
                ui.label("Loading…");
            }
            if !self.status.is_empty() {
                ui.separator();
                ui.label(self.status.as_str());
            }
        });
    }

    fn open_link(&mut self, ctx: &egui::Context, url: &str) {
        if url.chars().any(char::is_control) {
            self.status = "Refused to open a link containing control characters".into();
            return;
        }
        let lower = url.to_ascii_lowercase();
        if ["http://", "https://", "mailto:"].iter().any(|s| lower.starts_with(s)) {
            if url.chars().any(char::is_whitespace) {
                self.status = "Refused to open a link containing spaces".into();
                return;
            }
            if let Err(e) = open::that_detached(url) {
                self.status = format!("Could not open link: {e}");
            }
            return;
        }
        let file = url.split(['#', '?']).next().unwrap_or("");
        let p = Path::new(file);
        let ext = p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
        let is_md = matches!(ext.as_deref(), Some("md" | "markdown" | "mdown"));
        if !is_md || url.contains(':') || crate::images::is_network_path(file) {
            self.status = format!("Refused to open {url}");
            return;
        }
        match self.base_dir() {
            Some(d) => self.request(ctx, Action::Open(Some(d.join(p)))),
            None => self.status = "Save the document to follow relative links".into(),
        }
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(action) = self.confirm.clone() else { return };
        let name = doc::display_name(self.path.as_deref());
        let mut choice = 0;
        let resp = egui::Modal::new(egui::Id::new("confirm")).show(ctx, |ui| {
            ui.heading("Unsaved changes");
            ui.label(format!("Save changes to {name}?"));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() { choice = 1 }
                if ui.button("Don't Save").clicked() { choice = 2 }
                if ui.button("Cancel").clicked() { choice = 3 }
            });
        });
        if choice == 0 && resp.should_close() {
            choice = 3;
        }
        match choice {
            1 if self.save(false) => {
                self.confirm = None;
                self.perform(ctx, action);
            }
            2 => {
                self.confirm = None;
                self.dirty = false;
                self.perform(ctx, action);
            }
            3 => self.confirm = None,
            _ => {}
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_load(&ctx);
        self.handle_input(&ctx);
        egui::Panel::top("menu").show(ui, |ui| self.menu(ui));
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        let link = egui::CentralPanel::default().show(ui, |ui| self.editor(ui)).inner;
        if let Some(u) = link {
            self.open_link(&ctx, &u);
        }
        self.confirm_dialog(&ctx);
        self.update_title(&ctx);
    }
}
