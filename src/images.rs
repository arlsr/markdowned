//! Local-only image loading for the markdown preview. Never touches the network.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;

const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;
const MAX_SIDE: u32 = 2048;
const RECHECK_EVERY: Duration = Duration::from_secs(2);

/// Load state of an image referenced from markdown.
#[derive(Clone)]
pub enum ImageState {
    /// Queued or decoding.
    Loading,
    /// Decoded and uploaded; `size` is the decoded pixel size after downscaling.
    Ready { tex: egui::TextureHandle, size: egui::Vec2 },
    /// Failed with a short human-readable reason.
    Failed(#[allow(dead_code)] String),
}

type Decoded = Result<(u32, u32, Vec<u8>), String>;

struct Entry {
    state: ImageState,
    /// File modification time when the current job was queued.
    mtime: Option<SystemTime>,
    last_check: Instant,
}

/// Cache of local images keyed by resolved path, decoded on one background thread.
pub struct ImageCache {
    ctx: egui::Context,
    jobs: Sender<PathBuf>,
    results: Receiver<(PathBuf, Decoded)>,
    entries: HashMap<PathBuf, Entry>,
    dests: HashMap<(Option<PathBuf>, String), Result<PathBuf, String>>,
}

fn spawn_worker(ctx: egui::Context, jobs: Receiver<PathBuf>, out: Sender<(PathBuf, Decoded)>) {
    thread::spawn(move || {
        while let Ok(path) = jobs.recv() {
            let res = decode(&path);
            if out.send((path, res)).is_err() {
                break;
            }
            ctx.request_repaint();
        }
    });
}

fn mtime_of(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Reads and decodes a local image, downscaling large ones. Runs on the worker thread.
fn decode(path: &Path) -> Decoded {
    let meta = std::fs::metadata(path).map_err(|_| "cannot read file".to_string())?;
    if !meta.is_file() {
        return Err("not a file".into());
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err("image too large".into());
    }
    let bytes = std::fs::read(path).map_err(|_| "cannot read file".to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8000);
    limits.max_image_height = Some(8000);
    limits.max_alloc = Some(256 * 1024 * 1024);
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| "unknown image format".to_string())?;
    reader.limits(limits);
    let img = reader.decode().map_err(|e| match e {
        image::ImageError::Limits(_) => "image too large".to_string(),
        image::ImageError::Unsupported(_) => "unsupported image format".to_string(),
        _ => "failed to decode image".to_string(),
    })?;
    let img = if img.width() > MAX_SIDE || img.height() > MAX_SIDE {
        img.thumbnail(MAX_SIDE, MAX_SIDE)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    Ok((rgba.width(), rgba.height(), rgba.into_raw()))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = ((b[i + 1] as char).to_digit(16), (b[i + 2] as char).to_digit(16)) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// True for UNC and other network-style paths (`//host`, `\\host`, `\??\`). On Windows these make
/// the OS contact a remote server, which can leak credentials.
pub fn is_network_path(s: &str) -> bool {
    let b = s.as_bytes();
    let sep = |c: u8| c == b'/' || c == b'\\';
    (b.len() >= 2 && sep(b[0]) && sep(b[1])) || s.starts_with(r"\??\")
}

/// Resolves a raw markdown image destination to a local path, rejecting remote and data URLs.
pub fn resolve(base_dir: Option<&Path>, dest: &str) -> Result<PathBuf, String> {
    let mut s = dest.trim();
    if let Some(inner) = s.strip_prefix('<').and_then(|t| t.strip_suffix('>')) {
        s = inner.trim();
    }
    if s.starts_with("//") {
        return Err("remote images are disabled".into());
    }
    if let Some((scheme, rest)) = s.split_once("://") {
        if !scheme.eq_ignore_ascii_case("file") {
            return Err("remote images are disabled".into());
        }
        s = rest;
    } else if let Some((scheme, _)) = s.split_once(':') {
        if scheme.eq_ignore_ascii_case("data") {
            return Err("data URIs not supported".into());
        }
        if scheme.len() >= 2 && scheme.bytes().all(|b| b.is_ascii_alphabetic()) {
            return Err("unsupported image URL scheme".into());
        }
    }
    let s = s.split(['#', '?']).next().unwrap_or("");
    let decoded = percent_decode(s);
    if is_network_path(&decoded) {
        return Err("network paths are disabled".into());
    }
    let p = PathBuf::from(decoded);
    if p.is_absolute() {
        return Ok(p);
    }
    match base_dir {
        Some(b) => Ok(b.join(p)),
        None => Err("save the document to resolve relative images".into()),
    }
}

impl ImageCache {
    /// Creates a cache and spawns its single long-lived decode worker.
    pub fn new(ctx: egui::Context) -> Self {
        let (job_tx, job_rx) = mpsc::channel::<PathBuf>();
        let (res_tx, res_rx) = mpsc::channel();
        spawn_worker(ctx.clone(), job_rx, res_tx);
        Self {
            ctx,
            jobs: job_tx,
            results: res_rx,
            entries: HashMap::new(),
            dests: HashMap::new(),
        }
    }

    /// Non-blocking lookup. Uploads finished decodes and queues new ones as needed.
    pub fn get(&mut self, base_dir: Option<&Path>, dest: &str) -> ImageState {
        self.drain();
        let key = (base_dir.map(Path::to_path_buf), dest.to_string());
        let resolved = self
            .dests
            .entry(key)
            .or_insert_with(|| resolve(base_dir, dest))
            .clone();
        let path = match resolved {
            Ok(p) => p,
            Err(e) => return ImageState::Failed(e),
        };
        let now = Instant::now();
        if let Some(entry) = self.entries.get_mut(&path) {
            if !matches!(entry.state, ImageState::Loading) && now.duration_since(entry.last_check) >= RECHECK_EVERY {
                entry.last_check = now;
                let mtime = mtime_of(&path);
                if mtime != entry.mtime {
                    entry.state = ImageState::Loading;
                    entry.mtime = mtime;
                    let _ = self.jobs.send(path.clone());
                }
            }
            return entry.state.clone();
        }
        let mtime = mtime_of(&path);
        self.entries.insert(
            path.clone(),
            Entry { state: ImageState::Loading, mtime, last_check: now },
        );
        let _ = self.jobs.send(path);
        ImageState::Loading
    }

    /// Drops all cached entries and resolutions, e.g. after opening another file.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.dests.clear();
    }

    /// Uploads finished decodes to textures. Results for evicted paths are ignored.
    fn drain(&mut self) {
        while let Ok((path, res)) = self.results.try_recv() {
            if !self.entries.contains_key(&path) {
                continue;
            }
            let state = match res {
                Ok((w, h, rgba)) => {
                    let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                    let name = path.display().to_string();
                    let tex = self.ctx.load_texture(name, img, egui::TextureOptions::LINEAR);
                    ImageState::Ready { tex, size: egui::vec2(w as f32, h as f32) }
                }
                Err(e) => ImageState::Failed(e),
            };
            if let Some(entry) = self.entries.get_mut(&path) {
                entry.state = state;
                entry.last_check = Instant::now();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Option<&'static Path> {
        Some(Path::new("/docs"))
    }

    #[test]
    fn relative_joins_base() {
        assert_eq!(resolve(base(), "img/a.png"), Ok(PathBuf::from("/docs/img/a.png")));
    }

    #[test]
    fn absolute_used_as_is() {
        assert_eq!(resolve(base(), "/x/a.png"), Ok(PathBuf::from("/x/a.png")));
    }

    #[test]
    fn http_and_https_blocked() {
        let err = Err("remote images are disabled".to_string());
        assert_eq!(resolve(base(), "http://e.com/a.png"), err);
        assert_eq!(resolve(base(), "HTTPS://e.com/a.png"), err);
    }

    #[test]
    fn protocol_relative_blocked() {
        assert_eq!(resolve(base(), "//e.com/a.png"), Err("remote images are disabled".to_string()));
    }

    #[test]
    fn data_uri_blocked() {
        assert_eq!(
            resolve(base(), "data:image/png;base64,AAAA"),
            Err("data URIs not supported".to_string())
        );
    }

    #[test]
    fn file_scheme_stripped() {
        assert_eq!(resolve(None, "file:///home/x/a.png"), Ok(PathBuf::from("/home/x/a.png")));
    }

    #[test]
    fn percent_decoded() {
        assert_eq!(resolve(base(), "my%20pic%2B.png"), Ok(PathBuf::from("/docs/my pic+.png")));
        assert_eq!(resolve(base(), "bad%zz.png"), Ok(PathBuf::from("/docs/bad%zz.png")));
    }

    #[test]
    fn fragment_and_query_stripped() {
        assert_eq!(resolve(base(), "a.png#frag?x=1"), Ok(PathBuf::from("/docs/a.png")));
        assert_eq!(resolve(base(), "a.png?v=2"), Ok(PathBuf::from("/docs/a.png")));
    }

    #[test]
    fn no_base_dir_errors() {
        assert_eq!(
            resolve(None, "a.png"),
            Err("save the document to resolve relative images".to_string())
        );
    }

    #[test]
    fn windows_drive_treated_as_path() {
        assert!(resolve(base(), "C:/x.png").is_ok());
    }

    #[test]
    fn angle_brackets_stripped() {
        assert_eq!(resolve(base(), "<my pic.png>"), Ok(PathBuf::from("/docs/my pic.png")));
    }
}

#[cfg(test)]
mod security_tests {
    use super::*;

    #[test]
    fn rejects_network_paths() {
        let base = Some(Path::new("/docs"));
        for d in [r"\\host\share\a.png", "//host/a.png", "%5C%5Chost/a.png", "%2F%2Fhost/a.png", "file:////host/a.png", r"\%3F%3F\UNC\host\a.png"] {
            assert!(resolve(base, d).is_err(), "{d} should be rejected");
        }
        assert!(resolve(base, "img/a.png").is_ok());
        assert!(resolve(base, "/abs/a.png").is_ok());
    }
}
