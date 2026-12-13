//! File loading and atomic saving for markdown documents.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};

const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

/// Line ending style detected on load and reapplied on save.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LineEnding {
    #[default]
    Lf,
    CrLf,
}

/// A file read from disk, normalised to `\n` line endings.
#[derive(Debug)]
pub struct LoadedFile {
    pub text: String,
    pub line_ending: LineEnding,
}

/// Read a file, stripping a UTF-8 BOM and normalising line endings to `\n`.
///
/// Invalid UTF-8 is replaced lossily rather than rejected.
pub fn load(path: &Path) -> io::Result<LoadedFile> {
    let raw = std::fs::read(path)?;
    let body = raw.strip_prefix(BOM).unwrap_or(&raw[..]);
    let text = String::from_utf8_lossy(body).into_owned();
    let line_ending = match text.find('\n') {
        Some(i) if i > 0 && text.as_bytes()[i - 1] == b'\r' => LineEnding::CrLf,
        _ => LineEnding::Lf,
    };
    Ok(LoadedFile {
        text: text.replace("\r\n", "\n"),
        line_ending,
    })
}

/// Load a file on a background thread. The receiver yields exactly one result.
pub fn spawn_load(path: PathBuf) -> Receiver<(PathBuf, io::Result<LoadedFile>)> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = load(&path);
        let _ = tx.send((path, result));
    });
    rx
}

/// Atomically write `text` to `path`, converting `\n` to `\r\n` for CrLf.
///
/// Writes a sibling temp file, syncs it, copies permissions from the existing
/// target on unix, then renames it over `path`. The temp file is removed on error.
pub fn save_atomic(path: &Path, text: &str, line_ending: LineEnding) -> io::Result<()> {
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let name = path
        .file_name()
        .map_or_else(|| "untitled".to_owned(), |n| n.to_string_lossy().into_owned());
    let (tmp, file) = create_temp(dir, &name, path)?;
    let result = write_and_rename(file, &tmp, path, text, line_ending);
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Creates the temp file exclusively (O_EXCL), so an existing file or planted symlink at that
/// name is never followed or overwritten. On unix it is created with the target's permission
/// bits (umask default for new files), so a private document is never briefly world-readable.
fn create_temp(dir: &Path, name: &str, target: &Path) -> io::Result<(PathBuf, std::fs::File)> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        opts.mode(std::fs::metadata(target).map_or(0o666, |m| m.permissions().mode() & 0o777));
    }
    #[cfg(not(unix))]
    let _ = target;
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    for i in 0..100u32 {
        let tmp = dir.join(format!(".{name}.markdowned-tmp-{}-{nonce:x}-{i}", std::process::id()));
        match opts.open(&tmp) {
            Ok(f) => return Ok((tmp, f)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "could not create a temporary file"))
}

fn write_and_rename(mut file: std::fs::File, tmp: &Path, path: &Path, text: &str, line_ending: LineEnding) -> io::Result<()> {
    use std::io::Write;
    let body = match line_ending {
        LineEnding::Lf => text.to_owned(),
        LineEnding::CrLf => text.replace('\n', "\r\n"),
    };
    file.write_all(body.as_bytes())?;
    file.sync_all()?;
    drop(file);
    #[cfg(unix)]
    {
        if let Ok(meta) = std::fs::metadata(path) {
            std::fs::set_permissions(tmp, meta.permissions())?;
        }
    }
    std::fs::rename(tmp, path)
}

/// True if the file on disk already holds exactly what saving `text` would write.
/// A BOM on disk is ignored, matching how `load` reads files. Unreadable files count as different.
pub fn matches_disk(path: &Path, text: &str, line_ending: LineEnding) -> bool {
    let Ok(raw) = std::fs::read(path) else {
        return false;
    };
    let disk = raw.strip_prefix(BOM).unwrap_or(&raw[..]);
    let body = match line_ending {
        LineEnding::Lf => text.replace("\r\n", "\n"),
        LineEnding::CrLf => text.replace('\n', "\r\n"),
    };
    disk == body.as_bytes()
}

/// Title-bar name: the file name (e.g. `notes.md`), or `Untitled` without a path.
pub fn display_name(path: Option<&Path>) -> String {
    path.and_then(Path::file_name)
        .map_or_else(|| "Untitled".to_owned(), |n| n.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("markdowned-doc-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn strips_bom() {
        let dir = temp_dir("bom");
        let p = dir.join("bom.md");
        std::fs::write(&p, b"\xEF\xBB\xBFhello\n").unwrap();
        let f = load(&p).unwrap();
        assert_eq!(f.text, "hello\n");
        assert_eq!(f.line_ending, LineEnding::Lf);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn detects_and_normalises_crlf() {
        let dir = temp_dir("crlf");
        let p = dir.join("crlf.md");
        std::fs::write(&p, b"a\r\nb\r\n").unwrap();
        let f = load(&p).unwrap();
        assert_eq!(f.text, "a\nb\n");
        assert_eq!(f.line_ending, LineEnding::CrLf);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn lf_passthrough_keeps_lone_cr() {
        let dir = temp_dir("lf");
        let p = dir.join("lf.md");
        std::fs::write(&p, b"a\nb\rc").unwrap();
        let f = load(&p).unwrap();
        assert_eq!(f.text, "a\nb\rc");
        assert_eq!(f.line_ending, LineEnding::Lf);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn save_roundtrip_both_endings() {
        let dir = temp_dir("rt");
        let p = dir.join("rt.md");
        save_atomic(&p, "x\ny\n", LineEnding::CrLf).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"x\r\ny\r\n");
        let f = load(&p).unwrap();
        assert_eq!((f.text.as_str(), f.line_ending), ("x\ny\n", LineEnding::CrLf));

        save_atomic(&p, "x\ny\n", LineEnding::Lf).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"x\ny\n");
        let f = load(&p).unwrap();
        assert_eq!((f.text.as_str(), f.line_ending), ("x\ny\n", LineEnding::Lf));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn overwrites_existing_and_leaves_no_temp() {
        let dir = temp_dir("over");
        let p = dir.join("over.md");
        std::fs::write(&p, "old contents that are longer").unwrap();
        save_atomic(&p, "new", LineEnding::Lf).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "new");
        let leftovers = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(leftovers, 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn spawn_load_yields_one_result() {
        let dir = temp_dir("spawn");
        let p = dir.join("s.md");
        std::fs::write(&p, "hi").unwrap();
        let (path, res) = spawn_load(p.clone()).recv().unwrap();
        assert_eq!(path, p);
        assert_eq!(res.unwrap().text, "hi");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn display_name_cases() {
        assert_eq!(display_name(None), "Untitled");
        assert_eq!(display_name(Some(Path::new("/a/b/notes.md"))), "notes.md");
        assert_eq!(display_name(Some(Path::new("x.md"))), "x.md");
    }
}

#[cfg(all(test, unix))]
mod security_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn save_keeps_private_permissions() {
        let dir = std::env::temp_dir().join(format!("markdowned-perm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("secret.md");
        std::fs::write(&p, "a").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        save_atomic(&p, "b\n", LineEnding::Lf).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "b\n");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "temp file left behind");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
