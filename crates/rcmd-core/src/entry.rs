use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Dir,
    File,
    SymlinkDir,
    SymlinkFile,
    SymlinkBroken,
}

/// Extended stat data for the info panel and the long listing; `None`
/// where the provider cannot supply it (archives, partly sftp).
#[derive(Debug, Clone, Default)]
pub struct EntryStat {
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub atime: Option<SystemTime>,
    pub ctime: Option<SystemTime>,
    pub nlink: Option<u64>,
    pub inode: Option<u64>,
    /// A process's share of a CPU since the listing before, in tenths
    /// of a percent: `proc://` has it, nothing else.
    pub cpu: Option<u32>,
    /// What a volume in `disks://` is: its device, type and how full.
    pub volume: Option<std::sync::Arc<crate::disks::Volume>>,
    /// A FIFO, a socket or a device, which lists as a file
    /// ([`EntryKind::File`]) but is none.
    pub special: Option<Special>,
}

/// A file that is neither a regular file, a directory nor a link: what
/// `ls` gives a type letter of its own and mc a mark of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Special {
    Fifo,
    Socket,
    CharDevice,
    BlockDevice,
}

impl Special {
    /// From `st_mode`'s type bits, as a server's listing sends them too.
    pub fn from_mode(mode: u32) -> Option<Special> {
        match mode & 0o170_000 {
            0o010_000 => Some(Special::Fifo),
            0o140_000 => Some(Special::Socket),
            0o020_000 => Some(Special::CharDevice),
            0o060_000 => Some(Special::BlockDevice),
            _ => None,
        }
    }

    /// From `ls -l`'s type letter, which an FTP or a shell listing has.
    pub fn from_letter(letter: u8) -> Option<Special> {
        match letter {
            b'p' => Some(Special::Fifo),
            b's' => Some(Special::Socket),
            b'c' => Some(Special::CharDevice),
            b'b' => Some(Special::BlockDevice),
            _ => None,
        }
    }

    /// `ls -l`'s type letter.
    pub fn letter(self) -> char {
        match self {
            Special::Fifo => 'p',
            Special::Socket => 's',
            Special::CharDevice => 'c',
            Special::BlockDevice => 'b',
        }
    }

    /// mc's mark before the name.
    pub fn mark(self) -> &'static str {
        match self {
            Special::Fifo => "|",
            Special::Socket => "=",
            Special::CharDevice => "-",
            Special::BlockDevice => "+",
        }
    }

    /// Whether the viewer may open it. A block device reads like a
    /// disk, and looking at one is a reason to have a hex viewer; a FIFO
    /// waits for a writer, a socket is not opened at all, and a
    /// character device may be endless (`/dev/zero`) or wait for input
    /// (a terminal). mc views none of them.
    pub fn viewable(self) -> bool {
        self == Special::BlockDevice
    }

    /// What the info pane calls it.
    pub fn describe(self) -> &'static str {
        match self {
            Special::Fifo => "FIFO (named pipe)",
            Special::Socket => "socket",
            Special::CharDevice => "character device",
            Special::BlockDevice => "block device",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: OsString,
    pub kind: EntryKind,
    pub size: u64,
    pub mtime: Option<SystemTime>,
    /// Unix permission bits (0 where unavailable).
    pub mode: u32,
    pub link_target: Option<PathBuf>,
    pub extra: EntryStat,
}

impl Entry {
    pub fn parent() -> Self {
        Entry {
            name: OsString::from(".."),
            kind: EntryKind::Dir,
            size: 0,
            mtime: None,
            mode: 0,
            link_target: None,
            extra: EntryStat::default(),
        }
    }

    pub fn is_dir(&self) -> bool {
        matches!(self.kind, EntryKind::Dir | EntryKind::SymlinkDir)
    }

    pub fn is_parent(&self) -> bool {
        self.name == ".."
    }

    pub fn is_executable(&self) -> bool {
        self.kind == EntryKind::File && self.extra.special.is_none() && self.mode & 0o111 != 0
    }

    pub fn is_hidden(&self) -> bool {
        !self.is_parent() && self.name.as_encoded_bytes().starts_with(b".")
    }

    /// ls-style permission string, e.g. "drwxr-xr-x".
    pub fn perm_string(&self) -> String {
        let type_ch = match self.kind {
            EntryKind::Dir => 'd',
            EntryKind::SymlinkDir | EntryKind::SymlinkFile | EntryKind::SymlinkBroken => 'l',
            EntryKind::File => self.extra.special.map_or('-', Special::letter),
        };
        let mut s = String::with_capacity(10);
        s.push(type_ch);
        for shift in [6, 3, 0] {
            let bits = (self.mode >> shift) & 7;
            s.push(if bits & 4 != 0 { 'r' } else { '-' });
            s.push(if bits & 2 != 0 { 'w' } else { '-' });
            s.push(if bits & 1 != 0 { 'x' } else { '-' });
        }
        s
    }

    /// Extension for sorting, lowercased; empty for dotfiles and no-ext names.
    pub fn ext(&self) -> String {
        Path::new(&self.name)
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    }
}

#[cfg(unix)]
fn mode_of(meta: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o7777
}

#[cfg(not(unix))]
fn mode_of(_meta: &fs::Metadata) -> u32 {
    0
}

#[cfg(unix)]
fn extra_of(meta: &fs::Metadata) -> EntryStat {
    use std::os::unix::fs::MetadataExt;
    let ctime = u64::try_from(meta.ctime()).ok().and_then(|secs| {
        SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::new(secs, meta.ctime_nsec() as u32))
    });
    EntryStat {
        special: Special::from_mode(meta.mode()),
        uid: Some(meta.uid()),
        gid: Some(meta.gid()),
        atime: meta.accessed().ok(),
        ctime,
        nlink: Some(meta.nlink()),
        inode: Some(meta.ino()),
        cpu: None,
        volume: None,
    }
}

#[cfg(not(unix))]
fn extra_of(meta: &fs::Metadata) -> EntryStat {
    EntryStat {
        atime: meta.accessed().ok(),
        ..EntryStat::default()
    }
}

fn classify(meta: &fs::Metadata, path: &Path) -> (EntryKind, Option<PathBuf>) {
    if meta.is_symlink() {
        let kind = match fs::metadata(path) {
            Ok(target) if target.is_dir() => EntryKind::SymlinkDir,
            Ok(_) => EntryKind::SymlinkFile,
            Err(_) => EntryKind::SymlinkBroken,
        };
        (kind, fs::read_link(path).ok())
    } else if meta.is_dir() {
        (EntryKind::Dir, None)
    } else {
        (EntryKind::File, None)
    }
}

/// List a directory without following symlinks for the entries themselves;
/// symlink targets are stat'ed only to classify the link as dir/file/broken.
/// Entries that vanish between readdir and stat are skipped.
pub fn read_dir(path: &Path) -> io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for dent in fs::read_dir(path)? {
        let dent = dent?;
        let Ok(meta) = dent.metadata() else { continue };
        let (kind, link_target) = classify(&meta, &dent.path());
        out.push(Entry {
            name: dent.file_name(),
            kind,
            size: meta.len(),
            mtime: meta.modified().ok(),
            mode: mode_of(&meta),
            link_target,
            extra: extra_of(&meta),
        });
    }
    Ok(out)
}

/// Entry for one path (lstat semantics), classified like [`read_dir`].
pub fn stat(path: &Path) -> io::Result<Entry> {
    let meta = fs::symlink_metadata(path)?;
    let (kind, link_target) = classify(&meta, path);
    Ok(Entry {
        name: path.file_name().unwrap_or_default().to_os_string(),
        kind,
        size: meta.len(),
        mtime: meta.modified().ok(),
        mode: mode_of(&meta),
        link_target,
        extra: extra_of(&meta),
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    /// A FIFO, a socket and a device are not regular files: `ls` gives
    /// each its own type letter, mc its own mark. They all listed as
    /// `-rw-...`, and a FIFO with an x bit was marked executable.
    #[test]
    fn special_files_say_what_they_are() {
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("pipe");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        assert!(made.is_ok_and(|s| s.success()), "mkfifo");
        std::fs::set_permissions(&fifo, fs::Permissions::from_mode(0o755)).unwrap();
        let sock = tmp.path().join("sock");
        let _listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();

        let fifo = stat(&fifo).unwrap();
        assert_eq!(fifo.extra.special, Some(Special::Fifo));
        assert_eq!(fifo.perm_string(), "prwxr-xr-x");
        assert!(!fifo.is_executable());
        let sock = stat(&sock).unwrap();
        assert_eq!(sock.extra.special, Some(Special::Socket));
        assert!(sock.perm_string().starts_with('s'));
        let null = stat(Path::new("/dev/null")).unwrap();
        assert_eq!(null.extra.special, Some(Special::CharDevice));
        assert!(null.perm_string().starts_with('c'));
        // a plain file is none of them
        let plain = tmp.path().join("plain");
        std::fs::write(&plain, b"x").unwrap();
        let plain = stat(&plain).unwrap();
        assert_eq!(plain.extra.special, None);
        assert!(plain.perm_string().starts_with('-'));
        // and the mode bits a server sends say the same
        assert_eq!(Special::from_mode(0o010644), Some(Special::Fifo));
        assert_eq!(Special::from_mode(0o060660), Some(Special::BlockDevice));
        assert_eq!(Special::from_mode(0o100644), None);
        assert_eq!(Special::from_letter(b'c'), Some(Special::CharDevice));
        assert_eq!(Special::from_letter(b'-'), None);
    }
}
