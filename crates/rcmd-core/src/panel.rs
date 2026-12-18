use std::cmp::Ordering;
use std::collections::HashSet;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use crate::archive::ArchiveFs;
use crate::entry::{Entry, EntryKind};
use crate::vfs::{FsProvider, LocalFs, is_archive_name};

/// How long a directory listing may take before the panel switches to a
/// non-blocking pending load (spinner, old listing stays visible).
const LOAD_GRACE: Duration = Duration::from_millis(100);

/// What triggered a listing request - decides where the cursor lands.
pub enum LoadKind {
    Reload,
    Enter,
    GoUp,
    Cd,
}

struct PendingLoad {
    target: PathBuf,
    kind: LoadKind,
    rx: mpsc::Receiver<io::Result<Vec<Entry>>>,
    cancel: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Ext,
    Size,
    Mtime,
    /// Last read. Cheap to have and the only way to answer "what have I
    /// actually been using in here".
    Atime,
    /// Last inode change - a rename or a chmod moves it and a write to
    /// the contents does not.
    Ctime,
    /// By the name the panel shows, not the number behind it, so the
    /// order and the column agree.
    Owner,
    Group,
    /// No order at all: whatever the listing arrived in. On a panelized
    /// listing that order *is* the answer - `git ls-files -m` says what
    /// changed and in which order - and sorting it throws that away.
    Unsorted,
    /// mc's version sort: the name, with runs of digits compared as
    /// numbers, so `file2` comes before `file10`.
    Version,
    /// A process's share of a CPU: `proc://` has one, and elsewhere
    /// this is the name order.
    Cpu,
}

/// How a listing is ordered: the key, and mc's switches beside it.
#[derive(Debug, Clone)]
pub struct Order {
    pub key: SortKey,
    pub reverse: bool,
    /// mc's "Mix all files": directories among the files, not ahead.
    pub mix_dirs: bool,
    /// Names compared as they are spelled; off, case is folded.
    pub case_sensitive: bool,
    /// Far's sort groups, when they are on.
    pub groups: Option<Arc<SortGroups>>,
}

/// Far's sort groups: classes of file pinned ahead of the rest of a
/// listing, or behind it, whatever the sort key - sources first, build
/// output last. A group is a mask list on the name, as `[[highlight]]`
/// takes, or what the entry is. The groups placed first come in the
/// order given, then everything no group took, then the groups placed
/// last; within each the sort key decides, and a reversed sort
/// reverses inside the groups, not the groups themselves. Directories
/// still come ahead of files unless they are mixed in.
#[derive(Debug, Default)]
pub struct SortGroups {
    rules: Vec<GroupRule>,
}

#[derive(Debug)]
struct GroupRule {
    test: GroupTest,
    last: bool,
    /// What the listing calls what it takes, in the Kind column.
    name: Option<String>,
}

#[derive(Debug)]
enum GroupTest {
    Masks(crate::pattern::Masks),
    Kind(EntryClass),
}

/// What an entry is, as `type =` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryClass {
    Dir,
    LinkDir,
    Exe,
    Link,
    Broken,
    File,
}

impl EntryClass {
    fn parse(name: &str) -> Option<EntryClass> {
        Some(match name {
            "dir" => EntryClass::Dir,
            "linkdir" => EntryClass::LinkDir,
            "exe" => EntryClass::Exe,
            "link" => EntryClass::Link,
            "broken" => EntryClass::Broken,
            "file" => EntryClass::File,
            _ => return None,
        })
    }

    fn of(entry: &Entry) -> EntryClass {
        match entry.kind {
            EntryKind::Dir => EntryClass::Dir,
            EntryKind::SymlinkDir => EntryClass::LinkDir,
            EntryKind::SymlinkFile => EntryClass::Link,
            EntryKind::SymlinkBroken => EntryClass::Broken,
            EntryKind::File if entry.is_executable() => EntryClass::Exe,
            EntryKind::File => EntryClass::File,
        }
    }
}

impl SortGroups {
    /// Add a group: `masks` on the name or `kind` (`dir linkdir exe
    /// link broken file`), one of the two; placed after the rest of
    /// the listing when `last`, and called `name` where it is shown.
    pub fn push(
        &mut self,
        name: Option<&str>,
        masks: Option<&str>,
        kind: Option<&str>,
        last: bool,
    ) -> Result<(), String> {
        let test = match (masks, kind) {
            (Some(masks), None) => GroupTest::Masks(crate::pattern::Masks::parse(masks, false)),
            (None, Some(kind)) => GroupTest::Kind(
                EntryClass::parse(kind).ok_or_else(|| format!("unknown type '{kind}'"))?,
            ),
            (Some(_), Some(_)) => return Err("a group has both match and type".into()),
            (None, None) => return Err("a group has neither match nor type".into()),
        };
        let name = name
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(String::from);
        self.rules.push(GroupRule { test, last, name });
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Whether any group has a name to show: none, and there is no
    /// Kind column to give room to.
    pub fn has_names(&self) -> bool {
        self.rules.iter().any(|r| r.name.is_some())
    }

    /// The group that takes an entry: the first whose test it passes.
    fn which(&self, entry: &Entry, name: &str) -> Option<usize> {
        self.rules.iter().position(|rule| match &rule.test {
            GroupTest::Masks(masks) => masks.matches(name),
            GroupTest::Kind(class) => *class == EntryClass::of(entry),
        })
    }

    /// What the group that takes an entry is called, if it is called
    /// anything. `name` is the name as shown, as for the sort.
    pub fn name_of(&self, entry: &Entry, name: &str) -> Option<&str> {
        if entry.is_parent() {
            return None;
        }
        self.rules[self.which(entry, name)?].name.as_deref()
    }

    /// Where an entry goes: the groups placed first rank from 0 in the
    /// order given, what none takes ranks after them, and the groups
    /// placed last after that. The first group that takes it wins.
    fn rank(&self, entry: &Entry, name: &str) -> usize {
        let first = self.rules.iter().filter(|r| !r.last).count();
        let Some(at) = self.which(entry, name) else {
            return first;
        };
        let rule = &self.rules[at];
        let before = self.rules[..at]
            .iter()
            .filter(|r| r.last == rule.last)
            .count();
        match rule.last {
            false => before,
            true => first + 1 + before,
        }
    }
}

/// Panel listing format: name-only, the classic three columns, an
/// ls -l style long format, mc's directory tree, or whatever the user's
/// own `listing_format` says. Pure presentation - rendering reads it.
/// `Tree` draws a figure of directories instead of the panel's entries,
/// which is why it is the one mode that ignores the listing underneath
/// it entirely.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListMode {
    Brief,
    Full,
    Long,
    Tree,
    User,
}

/// One side of the two-panel view: a directory listing with a cursor and
/// per-directory marks. Pure state + logic, no rendering concerns.
pub struct Panel {
    /// Filesystem behind this panel; [`LocalFs`] normally, an
    /// [`ArchiveFs`] while browsing inside an archive, an `SftpFs`
    /// while connected to a remote host.
    pub fs: Arc<dyn FsProvider>,
    /// Path of the archive file when `fs` is an archive VFS.
    pub archive: Option<PathBuf>,
    /// `sftp://user@host[:port]` when `fs` is a remote filesystem.
    pub remote: Option<String>,
    /// Local directory, or the path *inside* the archive ("" = its root).
    pub cwd: PathBuf,
    pub entries: Vec<Entry>,
    pub cursor: usize,
    pub marked: HashSet<OsString>,
    pub sort_key: SortKey,
    pub sort_reverse: bool,
    pub mix_dirs: bool,
    pub sort_case: bool,
    /// Whether this panel's listing keeps to the sort groups.
    pub use_groups: bool,
    /// The sort groups there are, the same for both panels; `None`
    /// when none are configured.
    pub sort_groups: Option<Arc<SortGroups>>,
    pub show_hidden: bool,
    pub list_mode: ListMode,
    /// MC's "filter": which entries the listing shows at all, as the
    /// pattern and the answers beside it.
    pub filter: Option<crate::pattern::Pattern>,
    /// Codepage the filenames in this directory are written in (M-e).
    /// None = UTF-8, read leniently, which is every modern filesystem.
    pub charset: Option<&'static crate::charset::Encoding>,
    /// When Some(label), the listing is an external result set (find /
    /// command output) instead of the directory; any reload restores the
    /// normal listing.
    pub panelized: Option<String>,
    pending: Option<PendingLoad>,
    /// Visited locations as display paths (`/dir` or `sftp://…/dir`);
    /// `history[hist_pos]` is the current one. Archive stops are not
    /// recorded - leaving the archive returns to its parent directory.
    history: Vec<String>,
    hist_pos: usize,
    /// Target index of an in-flight Alt+←/→ navigation; committed by
    /// [`Self::hist_note`] once the matching listing lands.
    hist_pending: Option<usize>,
    /// Archives entered from somewhere a panel cannot open one where it
    /// lies - a server, or another archive - through a local copy: what
    /// each one was entered from, innermost last, so `..` at its top
    /// goes back there.
    outer: Vec<Outer>,
}

/// Where a nested archive was entered from.
struct Outer {
    fs: Arc<dyn FsProvider>,
    archive: Option<PathBuf>,
    remote: Option<String>,
    cwd: PathBuf,
    /// The archive's name there, for the cursor to land on.
    name: std::ffi::OsString,
    /// The local copy the archive is read from.
    copy: PathBuf,
    /// How the panel title calls the archive: where it really is.
    shown: String,
}

impl Panel {
    pub fn new(cwd: PathBuf) -> io::Result<Self> {
        let mut panel = Panel {
            fs: Arc::new(LocalFs),
            archive: None,
            remote: None,
            outer: Vec::new(),
            cwd,
            entries: Vec::new(),
            cursor: 0,
            marked: HashSet::new(),
            sort_key: SortKey::Name,
            sort_reverse: false,
            mix_dirs: false,
            sort_case: false,
            use_groups: true,
            sort_groups: None,
            show_hidden: true,
            list_mode: ListMode::Full,
            filter: None,
            charset: None,
            panelized: None,
            pending: None,
            history: Vec::new(),
            hist_pos: 0,
            hist_pending: None,
        };
        panel.reload()?;
        Ok(panel)
    }

    pub fn is_loading(&self) -> bool {
        self.pending.is_some()
    }

    pub fn cancel_pending(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.cancel.store(true, AtomicOrdering::Relaxed);
        }
    }

    /// List `target` on a worker thread. Fast results (within the grace
    /// window) apply before returning - Ok(true) - so ordinary local
    /// navigation feels synchronous. Slow filesystems leave the panel
    /// untouched with a pending load (Ok(false)), resolved later by
    /// [`poll_pending`]; typing never blocks.
    pub fn request_dir(&mut self, target: PathBuf, kind: LoadKind) -> io::Result<bool> {
        self.cancel_pending();
        let fs = self.fs.clone();
        let dir = target.clone();
        let show_hidden = self.show_hidden;
        let filter = self.filter.clone();
        let order = self.order();
        let charset = self.charset;
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let result = prepare_listing(&*fs, &dir, show_hidden, filter.as_ref(), order, charset);
            if !flag.load(AtomicOrdering::Relaxed) {
                let _ = tx.send(result);
            }
        });
        match rx.recv_timeout(LOAD_GRACE) {
            Ok(Ok(entries)) => {
                self.finish_load(target, entries, &kind);
                Ok(true)
            }
            Ok(Err(err)) => Err(err),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.pending = Some(PendingLoad {
                    target,
                    kind,
                    rx,
                    cancel,
                });
                Ok(false)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(io::Error::other("listing worker died"))
            }
        }
    }

    /// Applies a finished pending load. None = still loading or idle.
    pub fn poll_pending(&mut self) -> Option<io::Result<()>> {
        let pending = self.pending.as_ref()?;
        match pending.rx.try_recv() {
            Ok(Ok(entries)) => {
                let pending = self.pending.take().expect("pending load");
                self.finish_load(pending.target, entries, &pending.kind);
                Some(Ok(()))
            }
            Ok(Err(err)) => {
                self.pending = None;
                Some(Err(err))
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                Some(Err(io::Error::other("listing worker died")))
            }
        }
    }

    fn finish_load(&mut self, target: PathBuf, mut entries: Vec<Entry>, kind: &LoadKind) {
        let came_from = match kind {
            LoadKind::GoUp => self.cwd.file_name().map(std::ffi::OsStr::to_os_string),
            _ => None,
        };
        let keep = match kind {
            LoadKind::Reload => self.selected().map(|e| e.name.clone()),
            _ => None,
        };
        self.panelized = None;
        self.cwd = target;
        if self.cwd.parent().is_some() || self.archive.is_some() {
            entries.insert(0, Entry::parent());
        }
        match kind {
            LoadKind::Reload => {
                keep_marks_in(&mut self.marked, &entries);
                self.entries = entries;
                self.cursor = keep
                    .and_then(|name| self.entries.iter().position(|e| e.name == name))
                    .unwrap_or_else(|| self.cursor.min(self.entries.len().saturating_sub(1)));
            }
            LoadKind::GoUp => {
                self.marked.clear();
                self.entries = entries;
                self.cursor = came_from
                    .and_then(|name| self.entries.iter().position(|e| e.name == name))
                    .unwrap_or(0);
            }
            LoadKind::Enter | LoadKind::Cd => {
                self.marked.clear();
                self.entries = entries;
                self.cursor = 0;
            }
        }
        if self.archive.is_none() {
            self.hist_note();
        }
    }

    /// Record the current location in the history (dedup in place; a new
    /// stop drops any forward entries, browser-style). An in-flight
    /// back/forward target is committed instead when it matches.
    fn hist_note(&mut self) {
        let loc = self.display_path();
        if let Some(pos) = self.hist_pending.take()
            && self.history.get(pos) == Some(&loc)
        {
            self.hist_pos = pos;
            return;
        }
        if self.history.get(self.hist_pos) == Some(&loc) {
            return;
        }
        self.history.truncate(self.hist_pos + 1);
        self.history.push(loc);
        self.hist_pos = self.history.len() - 1;
    }

    /// History locations, newest first - feeds the hotlist's recent
    /// list (local paths and sftp:// URLs alike).
    pub fn recent_locations(&self) -> impl Iterator<Item = &str> {
        self.history.iter().rev().map(String::as_str)
    }

    /// Where this panel was before its current location, for `cd -`.
    /// Unlike [`Self::hist_back`] this does not move the history cursor:
    /// the jump is an ordinary cd, so a second `cd -` comes back.
    pub fn previous_location(&self) -> Option<&str> {
        let here = self.display_path();
        self.history[..self.hist_pos.min(self.history.len())]
            .iter()
            .rev()
            .find(|loc| **loc != here)
            .map(String::as_str)
    }

    /// Previous history location to navigate to, if any.
    pub fn hist_back(&mut self) -> Option<String> {
        let pos = self.hist_pos.checked_sub(1)?;
        self.hist_pending = Some(pos);
        Some(self.history[pos].clone())
    }

    /// Next history location to navigate to, if any.
    pub fn hist_forward(&mut self) -> Option<String> {
        let pos = self.hist_pos + 1;
        if pos >= self.history.len() {
            return None;
        }
        self.hist_pending = Some(pos);
        Some(self.history[pos].clone())
    }

    /// The whole history, oldest first, and the index of where the
    /// panel is now - what the M-H list shows.
    pub fn history_entries(&self) -> (&[String], usize) {
        (&self.history, self.hist_pos)
    }

    /// Jump to any history entry, the way the M-H list does: the cursor
    /// moves there rather than a new stop being appended, so Alt+←/→
    /// carry on from that point.
    pub fn hist_goto(&mut self, pos: usize) -> Option<String> {
        let loc = self.history.get(pos)?.clone();
        self.hist_pending = Some(pos);
        Some(loc)
    }

    pub fn is_local(&self) -> bool {
        self.archive.is_none() && self.remote.is_none()
    }

    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    /// Whether the owners in this listing are this machine's, though
    /// the panel is not a local directory: the trash's and the
    /// processes' are, a server's are not.
    pub fn owners_are_local(&self) -> bool {
        matches!(
            self.remote.as_deref(),
            None | Some(crate::trashcan::PREFIX | crate::procs::PREFIX | crate::disks::PREFIX)
        )
    }

    /// Whether this panel lists the running processes.
    pub fn is_processes(&self) -> bool {
        self.remote.as_deref() == Some(crate::procs::PREFIX)
    }

    /// Whether this panel lists the disks.
    pub fn is_disks(&self) -> bool {
        self.remote.as_deref() == Some(crate::disks::PREFIX)
    }

    /// Panel location for titles: `path`, `archive.zip://inside` or
    /// `sftp://user@host/path`.
    pub fn display_path(&self) -> String {
        if let Some(outer) = self.outer.last() {
            return format!("{}://{}", outer.shown, self.cwd.display());
        }
        if let Some(prefix) = &self.remote {
            return format!("{prefix}{}", self.cwd.display());
        }
        match &self.archive {
            Some(archive) => format!("{}://{}", archive.display(), self.cwd.display()),
            None => self.cwd.display().to_string(),
        }
    }

    /// The real directory to run commands in / resolve paths against:
    /// inside an archive, that is the archive's parent directory; on a
    /// remote panel there is no meaningful local directory, use home.
    pub fn local_cwd(&self) -> PathBuf {
        // inside an archive entered from a server or another archive:
        // wherever the outermost of them was
        if let Some(first) = self.outer.first() {
            if first.remote.is_some() {
                return std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("/"));
            }
            return match &first.archive {
                Some(archive) => archive.parent().unwrap_or(Path::new("/")).to_path_buf(),
                None => first.cwd.clone(),
            };
        }
        if self.remote.is_some() {
            return std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/"));
        }
        match &self.archive {
            Some(archive) => archive
                .parent()
                .unwrap_or_else(|| Path::new("/"))
                .to_path_buf(),
            None => self.cwd.clone(),
        }
    }

    /// Switch the panel onto an established remote connection. The first
    /// listing was fetched by the connect worker, so this never blocks
    /// and never fails.
    pub fn adopt_remote(
        &mut self,
        fs: Arc<dyn FsProvider>,
        prefix: String,
        start: PathBuf,
        raw: Vec<Entry>,
    ) {
        self.cancel_pending();
        self.drop_outer();
        self.fs = fs;
        self.archive = None;
        self.remote = Some(prefix);
        self.panelized = None;
        self.marked.clear();
        let mut entries = shape_listing(
            raw,
            self.show_hidden,
            self.filter.as_ref(),
            self.order(),
            self.charset,
        );
        self.cwd = start;
        if self.cwd.parent().is_some() {
            entries.insert(0, Entry::parent());
        }
        self.entries = entries;
        self.cursor = 0;
        self.hist_note();
    }

    /// Leave a remote connection (or an archive) for a local directory;
    /// on failure the panel stays where it was.
    pub fn to_local(&mut self, target: PathBuf) -> io::Result<()> {
        self.drop_outer();
        let prev_fs = std::mem::replace(&mut self.fs, Arc::new(LocalFs));
        let prev_archive = self.archive.take();
        let prev_remote = self.remote.take();
        match self.change_dir(target) {
            Ok(()) => Ok(()),
            Err(err) => {
                self.fs = prev_fs;
                self.archive = prev_archive;
                self.remote = prev_remote;
                Err(err)
            }
        }
    }

    /// Bring the listing up to date without leaving it. A panelized
    /// listing has its files looked at again - what is gone drops out,
    /// the rest show their new size and time - where a reload would
    /// swap the list for the directory it was found under. Anything
    /// else is a reload. What a finished job, a closed editor or a
    /// returning shell calls; Ctrl+R stays the way back to the
    /// directory.
    pub fn refresh(&mut self) -> io::Result<()> {
        if self.panelized.is_none() || self.archive.is_some() || !self.is_local() {
            return self.reload();
        }
        let keep = self.selected().map(|e| e.name.clone());
        let cwd = self.cwd.clone();
        self.entries.retain_mut(|e| {
            if e.is_parent() {
                return true;
            }
            match crate::entry::stat(&cwd.join(&e.name)) {
                Ok(mut fresh) => {
                    fresh.name = std::mem::take(&mut e.name);
                    *e = fresh;
                    true
                }
                Err(_) => false,
            }
        });
        let entries = &self.entries;
        keep_marks_in(&mut self.marked, entries);
        self.cursor = keep
            .and_then(|name| self.entries.iter().position(|e| e.name == name))
            .unwrap_or_else(|| self.cursor.min(self.entries.len().saturating_sub(1)));
        Ok(())
    }

    /// Re-read the current directory, keeping the cursor on the same entry
    /// where possible and pruning marks for entries that no longer exist.
    /// On failure the previous listing is kept. Local reloads go through
    /// the non-blocking loader; archives re-index synchronously (fast,
    /// local file).
    pub fn reload(&mut self) -> io::Result<()> {
        if self.archive.is_none() {
            return self
                .request_dir(self.cwd.clone(), LoadKind::Reload)
                .map(|_| ());
        }
        // re-index the archive so appended members (F5 into a zip) appear
        if let Some(fresh) = self.fs.reopen() {
            self.fs = fresh?;
        }
        self.relist()
    }

    /// List the current directory of an archive again from the index
    /// the panel already has. Moving about inside an archive is this,
    /// not a reload: re-indexing is a whole pass over the archive - for
    /// a .deb or a .tar.xz, decompressing all of it - and nothing in it
    /// changed by walking into a directory.
    fn relist(&mut self) -> io::Result<()> {
        self.panelized = None;
        let keep = self.selected().map(|e| e.name.clone());
        let order = self.order();
        let listing = |dir: &Path, fs: &dyn FsProvider| {
            prepare_listing(
                fs,
                dir,
                self.show_hidden,
                self.filter.as_ref(),
                order.clone(),
                self.charset,
            )
        };
        // the directory this panel is standing in can be renamed or
        // removed by an edit to the archive; falling back to its root
        // beats showing a listing that is no longer there
        let mut entries = match listing(&self.cwd, &*self.fs) {
            Ok(entries) => entries,
            Err(_) if !self.cwd.as_os_str().is_empty() => {
                self.cwd = PathBuf::new();
                self.cursor = 0;
                listing(&self.cwd, &*self.fs)?
            }
            Err(err) => return Err(err),
        };
        // ".." also at an archive's root: it leads back out of the archive
        entries.insert(0, Entry::parent());
        keep_marks_in(&mut self.marked, &entries);
        self.entries = entries;
        self.cursor = keep
            .and_then(|name| self.entries.iter().position(|e| e.name == name))
            .unwrap_or_else(|| self.cursor.min(self.entries.len().saturating_sub(1)));
        Ok(())
    }

    /// An entry's name as text, in this panel's codepage.
    pub fn name_of(&self, entry: &Entry) -> String {
        crate::charset::decode_name(&entry.name, self.charset)
    }

    /// ...and the other way: what the filesystem will hold for a name
    /// typed into a dialog on this panel.
    pub fn name_bytes(&self, text: &str) -> std::ffi::OsString {
        crate::charset::encode_name(text, self.charset)
    }

    /// Put the cursor on a named entry, if it is in this listing.
    /// Silent when it is not: the file may have been deleted between
    /// being listed and being asked for.
    pub fn select_name(&mut self, name: &std::ffi::OsStr) {
        if let Some(pos) = self.entries.iter().position(|e| e.name == name) {
            self.cursor = pos;
        }
    }

    pub fn selected(&self) -> Option<&Entry> {
        self.entries.get(self.cursor)
    }

    pub fn move_up(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn move_down(&mut self) {
        if self.cursor + 1 < self.entries.len() {
            self.cursor += 1;
        }
    }

    pub fn move_top(&mut self) {
        self.cursor = 0;
    }

    pub fn move_bottom(&mut self) {
        self.cursor = self.entries.len().saturating_sub(1);
    }

    pub fn page_up(&mut self, page: usize) {
        self.cursor = self.cursor.saturating_sub(page);
    }

    pub fn page_down(&mut self, page: usize) {
        self.cursor = (self.cursor + page).min(self.entries.len().saturating_sub(1));
    }

    /// Enter the selected entry: a directory, or an archive file (which
    /// switches the panel onto the archive's VFS).
    /// Returns true if the panel changed directory.
    pub fn enter(&mut self) -> io::Result<bool> {
        let Some(entry) = self.selected() else {
            return Ok(false);
        };
        let name = entry.name.clone();
        if entry.is_parent() {
            return self.go_up();
        }
        if entry.is_dir() {
            if self.archive.is_none() {
                self.request_dir(self.cwd.join(&name), LoadKind::Enter)?;
            } else {
                self.change_dir(self.cwd.join(&name))?;
            }
            return Ok(true);
        }
        if self.is_local() && is_archive_name(&name) {
            self.enter_archive(self.cwd.join(&name))?;
            return Ok(true);
        }
        Ok(false)
    }

    /// [`Panel::enter`] for a directory or `..` only: an archive, like
    /// any file, stays where it is. mc's lynx-like Right.
    pub fn enter_dir(&mut self) -> io::Result<bool> {
        match self.selected() {
            Some(entry) if entry.is_parent() || entry.is_dir() => self.enter(),
            _ => Ok(false),
        }
    }

    /// Go to the parent directory, placing the cursor on the directory
    /// we came from (MC behavior). At an archive's root this leaves the
    /// archive. Returns true if the panel moved.
    pub fn go_up(&mut self) -> io::Result<bool> {
        let Some(parent) = self.cwd.parent().map(Path::to_path_buf) else {
            if self.nested() {
                return self.leave_nested().map(|()| true);
            }
            if let Some(archive) = self.archive.clone() {
                return self.exit_archive(&archive).map(|()| true);
            }
            return Ok(false);
        };
        if self.archive.is_none() {
            self.request_dir(parent, LoadKind::GoUp)?;
            return Ok(true);
        }
        let came_from = self.cwd.file_name().map(std::ffi::OsStr::to_os_string);
        self.change_dir(parent)?;
        if let Some(name) = came_from
            && let Some(pos) = self.entries.iter().position(|e| e.name == name)
        {
            self.cursor = pos;
        }
        Ok(true)
    }

    /// Open an archive without going through Enter on a listing - the
    /// active VFS list needs this to send a panel back into one.
    /// Whether this panel is inside an archive that is a local copy of
    /// one on a server or inside another archive - one that cannot be
    /// written back to where it came from.
    pub fn nested(&self) -> bool {
        !self.outer.is_empty()
    }

    /// Go into `copy`, a local copy of the archive `name` under the
    /// cursor - on a server, or inside the archive the panel is in.
    /// `..` at its top comes back to it where it was.
    pub fn enter_nested(&mut self, copy: PathBuf, name: std::ffi::OsString) -> io::Result<()> {
        let fs = Arc::new(ArchiveFs::open(&copy)?);
        let shown = format!(
            "{}/{}",
            self.display_path().trim_end_matches('/'),
            name.to_string_lossy()
        );
        self.cancel_pending();
        self.outer.push(Outer {
            fs: std::mem::replace(&mut self.fs, fs),
            archive: self.archive.replace(copy.clone()),
            remote: self.remote.take(),
            cwd: self.cwd.clone(),
            name,
            copy,
            shown,
        });
        if let Err(err) = self.change_dir(PathBuf::new()) {
            let _ = self.leave_nested();
            return Err(err);
        }
        Ok(())
    }

    /// Back out of the innermost nested archive to where it was entered
    /// from, the cursor on it, its copy gone.
    fn leave_nested(&mut self) -> io::Result<()> {
        let Some(outer) = self.outer.pop() else {
            return Ok(());
        };
        let _ = std::fs::remove_file(&outer.copy);
        self.fs = outer.fs;
        self.archive = outer.archive;
        self.remote = outer.remote;
        self.change_dir(outer.cwd)?;
        if let Some(pos) = self.entries.iter().position(|e| e.name == outer.name) {
            self.cursor = pos;
        }
        Ok(())
    }

    /// Forget every nested archive, their copies with them: the panel is
    /// going somewhere else altogether.
    fn drop_outer(&mut self) {
        for outer in self.outer.drain(..) {
            let _ = std::fs::remove_file(&outer.copy);
        }
    }

    pub fn open_archive(&mut self, path: PathBuf) -> io::Result<()> {
        self.enter_archive(path)
    }

    fn enter_archive(&mut self, path: PathBuf) -> io::Result<()> {
        self.enter_provider(Arc::new(ArchiveFs::open(&path)?), path)
    }

    /// Go into a file as if it were a directory, through a provider
    /// that reads it - an archive, or a user-defined filesystem. `..`
    /// at its top comes back out beside the file.
    pub fn enter_provider(&mut self, fs: Arc<dyn FsProvider>, path: PathBuf) -> io::Result<()> {
        let prev_fs = std::mem::replace(&mut self.fs, fs);
        let prev_archive = self.archive.replace(path);
        match self.change_dir(PathBuf::new()) {
            Ok(()) => Ok(()),
            Err(err) => {
                self.fs = prev_fs;
                self.archive = prev_archive;
                Err(err)
            }
        }
    }

    fn exit_archive(&mut self, archive: &Path) -> io::Result<()> {
        let parent = archive
            .parent()
            .unwrap_or_else(|| Path::new("/"))
            .to_path_buf();
        let prev_fs = std::mem::replace(&mut self.fs, Arc::new(LocalFs));
        let prev_archive = self.archive.take();
        match self.change_dir(parent) {
            Ok(()) => {
                if let Some(name) = archive.file_name()
                    && let Some(pos) = self.entries.iter().position(|e| e.name == name)
                {
                    self.cursor = pos;
                }
                Ok(())
            }
            Err(err) => {
                self.fs = prev_fs;
                self.archive = prev_archive;
                Err(err)
            }
        }
    }

    /// Change directory on the panel's current filesystem (command-line
    /// `cd`): local panels and remote panels stay on their filesystem;
    /// a panel inside an archive leaves it (cd targets are local paths).
    pub fn cd(&mut self, target: PathBuf) -> io::Result<()> {
        if self.archive.is_none() {
            return self.request_dir(target, LoadKind::Cd).map(|_| ());
        }
        self.to_local(target)
    }

    /// Switch to `target`, clearing marks (marks are per-directory); on
    /// failure (e.g. permission denied) the panel stays exactly as it was.
    fn change_dir(&mut self, target: PathBuf) -> io::Result<()> {
        let prev_cwd = std::mem::replace(&mut self.cwd, target);
        let prev_cursor = std::mem::replace(&mut self.cursor, 0);
        let prev_entries = std::mem::take(&mut self.entries);
        let prev_marked = std::mem::take(&mut self.marked);
        // inside an archive the index is at hand; anywhere else - a
        // panel just come out of one included - the loader lists it
        let listed = match self.archive.is_some() {
            true => self.relist(),
            false => self.reload(),
        };
        if let Err(err) = listed {
            self.cwd = prev_cwd;
            self.cursor = prev_cursor;
            self.entries = prev_entries;
            self.marked = prev_marked;
            return Err(err);
        }
        Ok(())
    }

    /// What the sort group that takes `entry` is called, while the
    /// groups are on here: the Kind column and the line under the
    /// panel say it.
    pub fn group_name_of(&self, entry: &Entry) -> Option<&str> {
        let groups = self.sort_groups.as_deref().filter(|_| self.use_groups)?;
        groups.name_of(entry, &self.name_of(entry))
    }

    /// Whether this listing has a Kind column's worth of group names.
    pub fn shows_group_names(&self) -> bool {
        self.use_groups
            && self
                .sort_groups
                .as_deref()
                .is_some_and(SortGroups::has_names)
    }

    /// The order this panel lists in.
    pub fn order(&self) -> Order {
        Order {
            key: self.sort_key,
            reverse: self.sort_reverse,
            mix_dirs: self.mix_dirs,
            case_sensitive: self.sort_case,
            groups: self.sort_groups.clone().filter(|_| self.use_groups),
        }
    }

    /// Same sort key again toggles reverse, like MC's sort dialog.
    pub fn set_sort(&mut self, key: SortKey) {
        if self.sort_key == key {
            self.sort_reverse = !self.sort_reverse;
        } else {
            self.sort_key = key;
            self.sort_reverse = false;
        }
        self.resort();
    }

    /// Re-sort the existing listing in place, keeping the cursor on the
    /// same entry.
    pub fn resort(&mut self) {
        let keep = self.selected().map(|e| e.name.clone());
        let parent = self
            .entries
            .first()
            .is_some_and(Entry::is_parent)
            .then(|| self.entries.remove(0));
        let order = self.order();
        sort_entries(&mut self.entries, order, self.charset);
        if let Some(parent) = parent {
            self.entries.insert(0, parent);
        }
        if let Some(name) = keep
            && let Some(pos) = self.entries.iter().position(|e| e.name == name)
        {
            self.cursor = pos;
        }
    }

    pub fn toggle_hidden(&mut self) -> io::Result<()> {
        self.show_hidden = !self.show_hidden;
        match self.archive.is_some() {
            true => self.relist(),
            false => self.reload(),
        }
    }

    pub fn is_marked(&self, entry: &Entry) -> bool {
        self.marked.contains(&entry.name)
    }

    /// Toggle the mark on the cursor entry and advance, like MC's Insert.
    pub fn toggle_mark(&mut self) {
        if let Some(entry) = self.selected()
            && !entry.is_parent()
        {
            let name = entry.name.clone();
            if !self.marked.remove(&name) {
                self.marked.insert(name);
            }
        }
        self.move_down();
    }

    /// MC's select / unselect group. Returns how many entries the
    /// pattern moved, or why it could not be read.
    pub fn mark_pattern(
        &mut self,
        pattern: &crate::pattern::Pattern,
        mark: bool,
    ) -> Result<usize, String> {
        let matcher = pattern.compile()?;
        let mut moved = 0;
        let hits: Vec<std::ffi::OsString> = self
            .entries
            .iter()
            .filter(|entry| !entry.is_parent())
            .filter(|entry| !(pattern.files_only && entry.is_dir()))
            .filter(|entry| matcher.accepts(entry, &self.name_of(entry)))
            .map(|entry| entry.name.clone())
            .collect();
        for name in hits {
            let changed = match mark {
                true => self.marked.insert(name),
                false => self.marked.remove(&name),
            };
            moved += usize::from(changed);
        }
        Ok(moved)
    }

    pub fn invert_marks(&mut self) {
        for entry in &self.entries {
            if entry.is_parent() {
                continue;
            }
            if !self.marked.remove(&entry.name) {
                self.marked.insert(entry.name.clone());
            }
        }
    }

    pub fn marked_stats(&self) -> (usize, u64) {
        let mut count = 0;
        let mut bytes = 0;
        for entry in &self.entries {
            if self.marked.contains(&entry.name) {
                count += 1;
                bytes += entry.size;
            }
        }
        (count, bytes)
    }

    /// Replace the listing with an external result set (entry names are
    /// paths relative to `cwd`, so marking and file operations work
    /// unchanged). Ctrl+R / any reload restores the directory listing.
    pub fn panelize(&mut self, entries: Vec<Entry>, label: String) {
        self.entries = entries;
        self.panelized = Some(label);
        self.marked.clear();
        self.cursor = 0;
    }

    /// mc's quick search: the row whose name matches `text`, looked for
    /// from `from` and wrapping once. A **glob** when the text has a
    /// `*` or a `?` in it (with mc's trailing `*`, so typing narrows as
    /// you go); otherwise the start of the name, as mc matches, or
    /// anywhere in it when `anywhere` is set. Case is folded unless the
    /// text says otherwise by carrying a capital, which is the same
    /// smartcase rule the editor's replace uses.
    pub fn find_match(
        &self,
        text: &str,
        from: usize,
        forward: bool,
        anywhere: bool,
    ) -> Option<usize> {
        if self.entries.is_empty() || text.is_empty() {
            return None;
        }
        let fold = !text.chars().any(char::is_uppercase);
        let wild = text.contains(['*', '?']);
        let needle = if fold {
            text.to_lowercase()
        } else {
            text.into()
        };
        let pattern = wild.then(|| format!("{needle}*"));
        let n = self.entries.len();
        let step = |i: usize| match forward {
            true => (from + i) % n,
            // backwards, still wrapping: from, from-1, … 0, n-1, …
            false => (from + n - (i % n)) % n,
        };
        (0..n).map(step).find(|&i| {
            let entry = &self.entries[i];
            if entry.is_parent() {
                return false;
            }
            let name = crate::charset::decode_name(&entry.name, self.charset);
            let name = if fold { name.to_lowercase() } else { name };
            match &pattern {
                Some(pattern) => crate::glob::glob_match(pattern, &name),
                None if anywhere => name.contains(&needle),
                None => name.starts_with(&needle),
            }
        })
    }

    pub fn find_prefix(&self, prefix: &str, from: usize) -> Option<usize> {
        if self.entries.is_empty() {
            return None;
        }
        let prefix = prefix.to_lowercase();
        let n = self.entries.len();
        (0..n).map(|i| (from + i) % n).find(|&i| {
            let entry = &self.entries[i];
            !entry.is_parent()
                && crate::charset::decode_name(&entry.name, self.charset)
                    .to_lowercase()
                    .starts_with(&prefix)
        })
    }

    /// Paths the next file operation applies to: the marked entries if any,
    /// otherwise the cursor entry (".." is never a target).
    /// Tagged names (or the cursor entry) as typed-in-place strings -
    /// what C-x t pastes onto the command line.
    pub fn target_names(&self) -> Vec<std::ffi::OsString> {
        if !self.marked.is_empty() {
            self.entries
                .iter()
                .filter(|e| self.marked.contains(&e.name))
                .map(|e| e.name.clone())
                .collect()
        } else {
            self.selected()
                .filter(|e| !e.is_parent())
                .map(|e| vec![e.name.clone()])
                .unwrap_or_default()
        }
    }

    pub fn targets(&self) -> Vec<PathBuf> {
        if !self.marked.is_empty() {
            self.entries
                .iter()
                .filter(|e| self.marked.contains(&e.name))
                .map(|e| self.cwd.join(&e.name))
                .collect()
        } else {
            self.selected()
                .filter(|e| !e.is_parent())
                .map(|e| vec![self.cwd.join(&e.name)])
                .unwrap_or_default()
        }
    }
}

/// Listing + filtering + sorting, without touching panel state - safe to
/// run on a worker thread.
fn prepare_listing(
    fs: &dyn FsProvider,
    dir: &Path,
    show_hidden: bool,
    filter: Option<&crate::pattern::Pattern>,
    order: Order,
    charset: Option<&'static crate::charset::Encoding>,
) -> io::Result<Vec<Entry>> {
    Ok(shape_listing(
        fs.read_dir(dir)?,
        show_hidden,
        filter,
        order,
        charset,
    ))
}

/// The filter/sort half of [`prepare_listing`], for entries that were
/// fetched elsewhere (e.g. by the SFTP connect worker).
fn shape_listing(
    mut entries: Vec<Entry>,
    show_hidden: bool,
    filter: Option<&crate::pattern::Pattern>,
    order: Order,
    charset: Option<&'static crate::charset::Encoding>,
) -> Vec<Entry> {
    if !show_hidden {
        entries.retain(|e| !e.is_hidden());
    }
    // the filter is typed in the panel's codepage, so it is matched
    // against the names as that codepage spells them. A pattern that
    // will not compile filters nothing rather than everything: the
    // dialog has already refused it, and a listing is not the place to
    // report it a second time.
    if let Some(pattern) = filter
        && let Ok(matcher) = pattern.compile()
    {
        entries.retain(|e| {
            (pattern.files_only && e.is_dir())
                || matcher.accepts(e, &crate::charset::decode_name(&e.name, charset))
        });
    }
    sort_entries(&mut entries, order, charset);
    entries
}

/// Directories group first (even reversed) unless the order mixes
/// them in; ties broken bytewise so ordering is total even for names
/// differing only in case. The sort key is computed once per entry,
/// which matters at 100k entries.
fn sort_entries(
    entries: &mut Vec<Entry>,
    order: Order,
    charset: Option<&'static crate::charset::Encoding>,
) {
    let Order { key, reverse, .. } = order;
    let groups = order.groups.as_deref().filter(|g| !g.is_empty());
    // Unsorted means what it says, down to not grouping the directories
    // first: the order the listing arrived in is the whole of it. The
    // parent entry is put in front by the loader, and stays there.
    if key == SortKey::Unsorted {
        if reverse {
            let parent = usize::from(entries.first().is_some_and(Entry::is_parent));
            entries[parent..].reverse();
        }
        return;
    }
    let mut decorated: Vec<Decorated> = std::mem::take(entries)
        .into_iter()
        .map(|e| {
            let name = crate::charset::decode_name(&e.name, charset);
            // the groups test the name as it is shown, as the masks of
            // the select and filter dialogs do
            let group = groups.map_or(0, |g| g.rank(&e, &name));
            let key = match order.case_sensitive {
                true => name,
                false => name.to_lowercase(),
            };
            // The keys that are strings made on the way are made here,
            // once, rather than twice in every comparison.
            let by = match order.key {
                SortKey::Ext => e.ext(),
                SortKey::Owner => owner_of(&e),
                SortKey::Group => group_of(&e),
                _ => String::new(),
            };
            ((!e.is_dir() && !order.mix_dirs, group), key, e, by)
        })
        .collect();
    decorated.sort_by(|a, b| {
        let dirs_first = a.0.cmp(&b.0);
        if dirs_first != Ordering::Equal {
            return dirs_first;
        }
        let ord = match key {
            SortKey::Name | SortKey::Unsorted => name_cmp(a, b),
            SortKey::Version => natural_cmp(&a.1, &b.1).then_with(|| a.2.name.cmp(&b.2.name)),
            SortKey::Ext | SortKey::Owner | SortKey::Group => {
                a.3.cmp(&b.3).then_with(|| name_cmp(a, b))
            }
            SortKey::Size => a.2.size.cmp(&b.2.size).then_with(|| name_cmp(a, b)),
            SortKey::Mtime => a.2.mtime.cmp(&b.2.mtime).then_with(|| name_cmp(a, b)),
            SortKey::Cpu => {
                a.2.extra
                    .cpu
                    .cmp(&b.2.extra.cpu)
                    .then_with(|| name_cmp(a, b))
            }
            SortKey::Atime => {
                a.2.extra
                    .atime
                    .cmp(&b.2.extra.atime)
                    .then_with(|| name_cmp(a, b))
            }
            SortKey::Ctime => {
                a.2.extra
                    .ctime
                    .cmp(&b.2.extra.ctime)
                    .then_with(|| name_cmp(a, b))
            }
        };
        if reverse { ord.reverse() } else { ord }
    });
    *entries = decorated.into_iter().map(|(_, _, e, _)| e).collect();
}

/// The owner as the panel writes it: the name where there is one, the
/// number where there is not, and an empty string where the provider
/// never said - which sorts first, being the least information.
fn owner_of(entry: &Entry) -> String {
    entry
        .extra
        .uid
        .map(crate::users::user_name)
        .unwrap_or_default()
}

fn group_of(entry: &Entry) -> String {
    entry
        .extra
        .gid
        .map(crate::users::group_name)
        .unwrap_or_default()
}

/// Names with their runs of digits compared as numbers: `file2` before
/// `file10`, `v1.9` before `v1.10`. Equal numbers with more leading
/// zeros go after, so the order stays total.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a, b);
    loop {
        match (a.chars().next(), b.chars().next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let run = |s: &str| s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
                let (ra, rb) = (run(a), run(b));
                let (na, nb) = (
                    a[..ra].trim_start_matches('0'),
                    b[..rb].trim_start_matches('0'),
                );
                let ord = na
                    .len()
                    .cmp(&nb.len())
                    .then_with(|| na.cmp(nb))
                    .then_with(|| ra.cmp(&rb));
                if ord != Ordering::Equal {
                    return ord;
                }
                (a, b) = (&a[ra..], &b[rb..]);
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(&y);
                }
                (a, b) = (&a[x.len_utf8()..], &b[y.len_utf8()..]);
            }
        }
    }
}

/// An entry as the sort sees it: whether it goes after the directories
/// and its sort group, which come ahead of the key and are never
/// reversed; its name as compared; the entry; a key made for it.
type Decorated = ((bool, usize), String, Entry, String);

fn name_cmp(a: &Decorated, b: &Decorated) -> Ordering {
    a.1.cmp(&b.1).then_with(|| a.2.name.cmp(&b.2.name))
}

/// Drop the marks on names `entries` no longer holds. A set of the names
/// first: asking the list for each mark was marks times entries, and a
/// reload of a big directory with much of it marked took seconds.
fn keep_marks_in(marked: &mut HashSet<OsString>, entries: &[Entry]) {
    if marked.is_empty() {
        return;
    }
    let names: HashSet<&OsString> = entries.iter().map(|e| &e.name).collect();
    marked.retain(|name| names.contains(name));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reload keeps the marks on names still there and drops the rest,
    /// through a set of the names: 50,000 marked of 100,000 asked the
    /// list once per mark, five billion comparisons.
    #[test]
    fn a_reload_keeps_the_marks_still_listed() {
        let entry = |name: String| Entry {
            name: name.into(),
            ..Entry::parent()
        };
        let entries: Vec<Entry> = (0..100_000).map(|n| entry(format!("f{n}"))).collect();
        let mut marked: HashSet<OsString> = (0..50_000)
            .map(|n| OsString::from(format!("f{}", n * 3)))
            .collect();
        keep_marks_in(&mut marked, &entries);
        // f0, f3 ... f99999: those under 100,000
        assert_eq!(marked.len(), 33_334);
        assert!(marked.contains(&OsString::from("f99999")));
        assert!(!marked.contains(&OsString::from("f100002")));
    }

    #[test]
    fn an_archive_inside_an_archive_opens_through_a_copy_and_leaves_to_it() {
        use std::io::Write;
        let tmp = tempfile::tempdir().unwrap();
        // inner.zip holds a file; outer.zip holds inner.zip in a folder
        let mut inner = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut inner));
            zip.start_file("deep.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"at the bottom").unwrap();
            zip.finish().unwrap();
        }
        let outer_path = tmp.path().join("outer.zip");
        {
            let mut zip = zip::ZipWriter::new(fs::File::create(&outer_path).unwrap());
            zip.start_file("box/inner.zip", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&inner).unwrap();
            zip.finish().unwrap();
        }
        let mut panel = Panel::new(tmp.path().to_path_buf()).unwrap();
        panel.open_archive(outer_path.clone()).unwrap();
        panel.change_dir(PathBuf::from("box")).unwrap();
        // what the TUI does: copy the member out, go into the copy
        let copy = tmp.path().join("copy-inner.zip");
        let mut reader = panel.fs.open_read(Path::new("box/inner.zip")).unwrap();
        std::io::copy(&mut reader, &mut fs::File::create(&copy).unwrap()).unwrap();
        panel
            .enter_nested(copy.clone(), "inner.zip".into())
            .unwrap();
        assert!(panel.nested());
        let names: Vec<_> = panel.entries.iter().map(|e| e.name.clone()).collect();
        assert!(names.contains(&"deep.txt".into()), "{names:?}");
        assert_eq!(
            panel.display_path(),
            format!("{}://box/inner.zip://", outer_path.display())
        );
        // .. at its top: back in the outer archive, on the member
        panel.go_up().unwrap();
        assert!(!panel.nested());
        assert_eq!(panel.cwd, PathBuf::from("box"));
        assert_eq!(panel.selected().unwrap().name, "inner.zip");
        assert!(!copy.exists(), "the copy is cleared away");
    }
    use std::fs;

    fn order(key: SortKey, reverse: bool) -> Order {
        Order {
            key,
            reverse,
            mix_dirs: false,
            case_sensitive: false,
            groups: None,
        }
    }

    #[test]
    fn sort_groups_pin_classes_ahead_and_behind_whatever_the_key() {
        let mut groups = SortGroups::default();
        groups
            .push(Some("Code"), Some("*.rs,*.toml"), None, false)
            .unwrap();
        groups.push(None, Some("*.o|keep.o"), None, true).unwrap();
        groups.push(Some(" "), None, Some("exe"), false).unwrap();
        assert!(groups.push(None, None, Some("sock"), false).is_err());
        assert!(groups.push(None, Some("*"), Some("dir"), false).is_err());
        assert!(groups.has_names());
        let groups = Arc::new(groups);
        let file = |name: &str, size: u64, mode: u32| Entry {
            name: name.into(),
            kind: EntryKind::File,
            size,
            mode,
            ..Entry::parent()
        };
        let entries = vec![
            file("a.o", 1, 0o644),
            file("run", 2, 0o755),
            file("notes.txt", 3, 0o644),
            file("main.rs", 4, 0o644),
            file("Cargo.toml", 5, 0o644),
            file("keep.o", 6, 0o644),
            Entry {
                name: "src".into(),
                kind: EntryKind::Dir,
                ..Entry::parent()
            },
        ];
        let names = |key: SortKey, reverse: bool| {
            let mut copy = entries.clone();
            let order = Order {
                groups: Some(groups.clone()),
                ..order(key, reverse)
            };
            sort_entries(&mut copy, order, None);
            copy.iter()
                .map(|e| e.name.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        // the directory first still; then *.rs and *.toml, then the
        // executable, then what no group took (keep.o, which the
        // group's own exclusion let go), then the object files
        assert_eq!(
            names(SortKey::Name, false),
            [
                "src",
                "Cargo.toml",
                "main.rs",
                "run",
                "keep.o",
                "notes.txt",
                "a.o"
            ]
        );
        // a reversed key reverses inside the groups, not the groups
        assert_eq!(
            names(SortKey::Size, true),
            [
                "src",
                "Cargo.toml",
                "main.rs",
                "run",
                "keep.o",
                "notes.txt",
                "a.o"
            ]
        );
        assert_eq!(
            names(SortKey::Size, false),
            [
                "src",
                "main.rs",
                "Cargo.toml",
                "run",
                "notes.txt",
                "keep.o",
                "a.o"
            ]
        );
        // the name of the group that took it; a blank name is none
        let name_of = |i: usize| groups.name_of(&entries[i], &entries[i].name.to_string_lossy());
        assert_eq!(name_of(3), Some("Code"));
        assert_eq!(name_of(1), None);
        assert_eq!(name_of(0), None);
        assert_eq!(groups.name_of(&Entry::parent(), "*.rs"), None);
    }

    #[test]
    fn walking_about_an_archive_keeps_its_index() {
        // a .tar.gz is decompressed whole to index it; entering and
        // leaving a directory in it used to do that again every time
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("pkg.tar.gz");
        {
            let gz = flate2::write::GzEncoder::new(
                fs::File::create(&path).unwrap(),
                flate2::Compression::fast(),
            );
            let mut tar = tar::Builder::new(gz);
            let mut header = tar::Header::new_gnu();
            header.set_size(2);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, "usr/share/doc/a.txt", &b"hi"[..])
                .unwrap();
            tar.into_inner().unwrap().finish().unwrap();
        }
        let mut panel = Panel::new(tmp.path().to_path_buf()).unwrap();
        panel.open_archive(path).unwrap();
        let index = panel.fs.clone();
        for dir in ["usr", "share", "doc"] {
            panel.select_name(std::ffi::OsStr::new(dir));
            assert!(panel.enter().unwrap(), "into {dir}");
        }
        assert!(panel.entries.iter().any(|e| e.name == "a.txt"));
        panel.go_up().unwrap();
        panel.toggle_hidden().unwrap();
        assert!(
            Arc::ptr_eq(&index, &panel.fs),
            "walking re-read the archive"
        );
        // Ctrl+R is the one that reads it again, for what a copy added
        panel.reload().unwrap();
        assert!(!Arc::ptr_eq(&index, &panel.fs));
        assert_eq!(panel.cwd, Path::new("usr/share"));
    }

    #[test]
    fn version_sort_counts_the_numbers() {
        let mut names = ["file10", "file2", "file1", "v1.10", "v1.9", "file02"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            ["file1", "file2", "file02", "file10", "v1.9", "v1.10"]
        );
    }

    #[test]
    fn mixed_and_case_sensitive_orders() {
        let dir = make_tree();
        let mut panel = Panel::new(dir.path().to_path_buf()).unwrap();
        panel.sort_case = true;
        panel.mix_dirs = true;
        panel.resort();
        let names: Vec<_> = panel
            .entries
            .iter()
            .filter(|e| !e.is_parent())
            .map(|e| e.name.to_string_lossy().into_owned())
            .collect();
        // capitals before small letters, and the directories among them
        assert_eq!(names, [".hidden", "Docs", "README.md", "cargo.lock", "src"]);
    }

    fn make_tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("src")).unwrap();
        fs::create_dir(dir.path().join("Docs")).unwrap();
        fs::write(dir.path().join("README.md"), "hi").unwrap();
        fs::write(dir.path().join("cargo.lock"), "").unwrap();
        fs::write(dir.path().join(".hidden"), "").unwrap();
        dir
    }

    /// A find's panelized result outlived nothing: every finished job
    /// reloaded the panel, and a reload is the directory again.
    #[test]
    fn a_refresh_keeps_a_panelized_listing() {
        let dir = make_tree();
        let root = dir.path().to_path_buf();
        fs::write(root.join("src/a.rs"), "a").unwrap();
        fs::write(root.join("src/b.rs"), "b").unwrap();
        let mut panel = Panel::new(root.clone()).unwrap();
        let found: Vec<Entry> = ["src/a.rs", "src/b.rs"]
            .iter()
            .map(|name| {
                let mut e = crate::entry::stat(&root.join(name)).unwrap();
                e.name = name.into();
                e
            })
            .collect();
        panel.panelize(found, "find: *.rs".into());
        fs::remove_file(root.join("src/a.rs")).unwrap();
        fs::write(root.join("src/b.rs"), "grown").unwrap();

        panel.refresh().unwrap();
        assert!(panel.panelized.is_some(), "still the found list");
        let names: Vec<_> = panel.entries.iter().map(|e| e.name.clone()).collect();
        assert_eq!(names, ["src/b.rs"], "the removed one dropped out");
        assert_eq!(
            panel.entries[0].size, 5,
            "and the other was looked at again"
        );
    }

    #[test]
    fn previous_location_is_where_we_came_from() {
        let dir = make_tree();
        let root = dir.path().to_path_buf();
        let mut panel = Panel::new(root.clone()).unwrap();
        // fresh panel: nowhere to go back to
        assert_eq!(panel.previous_location(), None);

        panel.cd(root.join("src")).unwrap();
        assert_eq!(
            panel.previous_location().map(str::to_string),
            Some(root.display().to_string())
        );

        panel.cd(root.join("Docs")).unwrap();
        assert_eq!(
            panel.previous_location().map(str::to_string),
            Some(root.join("src").display().to_string())
        );
        // never reports the place we are standing in
        assert_ne!(
            panel.previous_location().map(str::to_string),
            Some(panel.display_path())
        );
    }

    fn names(panel: &Panel) -> Vec<String> {
        panel
            .entries
            .iter()
            .map(|e| e.name.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn listing_sorts_dirs_first_then_name_case_insensitive() {
        let tree = make_tree();
        let panel = Panel::new(tree.path().to_path_buf()).unwrap();
        assert_eq!(
            names(&panel),
            ["..", "Docs", "src", ".hidden", "cargo.lock", "README.md"]
        );
    }

    #[test]
    fn unsorted_keeps_the_order_the_listing_arrived_in() {
        let tree = make_tree();
        let mut panel = Panel::new(tree.path().to_path_buf()).unwrap();
        // a panelized listing is where this matters: the order the
        // command printed is the answer
        panel.entries = vec![
            Entry::parent(),
            Entry {
                name: "third".into(),
                ..Entry::parent()
            },
            Entry {
                name: "first".into(),
                ..Entry::parent()
            },
        ];
        let before = names(&panel);
        sort_entries(&mut panel.entries, order(SortKey::Unsorted, false), None);
        assert_eq!(names(&panel), before, "nothing moved");
        // reversed, everything but the parent turns round
        sort_entries(&mut panel.entries, order(SortKey::Unsorted, true), None);
        assert_eq!(names(&panel), ["..", "first", "third"]);
    }

    #[test]
    fn sorting_by_time_and_owner_reads_the_stat_the_listing_carries() {
        use std::time::{Duration, SystemTime};
        let mut entries = vec![
            Entry {
                name: "old".into(),
                extra: crate::entry::EntryStat {
                    atime: Some(SystemTime::UNIX_EPOCH),
                    ctime: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(100)),
                    uid: Some(0),
                    ..Default::default()
                },
                ..Entry::parent()
            },
            Entry {
                name: "new".into(),
                extra: crate::entry::EntryStat {
                    atime: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(100)),
                    ctime: Some(SystemTime::UNIX_EPOCH),
                    uid: Some(u32::MAX), // no such user: sorts as its number
                    ..Default::default()
                },
                ..Entry::parent()
            },
        ];
        // these are files, not the parent directory
        for entry in &mut entries {
            entry.kind = crate::entry::EntryKind::File;
        }
        let order = |key: SortKey, entries: &[Entry]| {
            let mut copy = entries.to_vec();
            sort_entries(&mut copy, order(key, false), None);
            copy.iter()
                .map(|e| e.name.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(order(SortKey::Atime, &entries), ["old", "new"]);
        assert_eq!(order(SortKey::Ctime, &entries), ["new", "old"]);
        // "root" against "4294967295": the name, not the number
        assert_eq!(order(SortKey::Owner, &entries), ["new", "old"]);
    }

    #[test]
    fn hidden_toggle_filters_dotfiles() {
        let tree = make_tree();
        let mut panel = Panel::new(tree.path().to_path_buf()).unwrap();
        panel.toggle_hidden().unwrap();
        assert!(!names(&panel).contains(&".hidden".to_string()));
        panel.toggle_hidden().unwrap();
        assert!(names(&panel).contains(&".hidden".to_string()));
    }

    #[test]
    fn sort_by_size_and_reverse_toggle() {
        let tree = make_tree();
        let mut panel = Panel::new(tree.path().to_path_buf()).unwrap();
        panel.set_sort(SortKey::Size);
        let sizes: Vec<u64> = panel
            .entries
            .iter()
            .filter(|e| !e.is_dir())
            .map(|e| e.size)
            .collect();
        assert!(sizes.windows(2).all(|w| w[0] <= w[1]));
        panel.set_sort(SortKey::Size); // same key again → reverse
        assert!(panel.sort_reverse);
        let sizes: Vec<u64> = panel
            .entries
            .iter()
            .filter(|e| !e.is_dir())
            .map(|e| e.size)
            .collect();
        assert!(sizes.windows(2).all(|w| w[0] >= w[1]));
        // dirs still group first even when reversed
        assert!(panel.entries[1].is_dir());
    }

    #[test]
    fn resort_keeps_cursor_on_same_entry() {
        let tree = make_tree();
        let mut panel = Panel::new(tree.path().to_path_buf()).unwrap();
        let pos = panel
            .entries
            .iter()
            .position(|e| e.name == "README.md")
            .unwrap();
        panel.cursor = pos;
        panel.set_sort(SortKey::Ext);
        assert_eq!(panel.selected().unwrap().name, "README.md");
    }

    #[test]
    fn marks_toggle_glob_invert_and_targets() {
        let tree = make_tree();
        let mut panel = Panel::new(tree.path().to_path_buf()).unwrap();
        panel.move_top();
        panel.toggle_mark(); // on "..": no mark, but cursor advances
        assert!(panel.marked.is_empty());
        assert_eq!(panel.cursor, 1);
        panel.toggle_mark(); // marks "Docs"
        assert_eq!(panel.marked_stats().0, 1);

        let glob = |text: &str| crate::pattern::Pattern {
            text: text.into(),
            ..crate::pattern::Pattern::default()
        };
        assert_eq!(panel.mark_pattern(&glob("*.md"), true).unwrap(), 1);
        assert!(
            panel.is_marked(
                panel
                    .entries
                    .iter()
                    .find(|e| e.name == "README.md")
                    .unwrap()
            )
        );

        panel.invert_marks();
        let (count, _) = panel.marked_stats();
        assert_eq!(count, panel.entries.len() - 1 - 2); // all except "..", Docs, README.md

        panel.marked.clear();
        // "*" with "files only" on leaves the directories alone, so
        // the marks are the files and targets falls back to nothing
        // else - the switch is the difference between "everything" and
        // "every file"
        let all_files = panel.mark_pattern(&glob("*"), true).unwrap();
        let dirs = panel.entries.iter().filter(|e| e.is_dir()).count();
        assert_eq!(all_files, panel.entries.len() - dirs);
        panel.marked.clear();
        panel
            .mark_pattern(
                &crate::pattern::Pattern {
                    text: "*".into(),
                    files_only: false,
                    ..crate::pattern::Pattern::default()
                },
                true,
            )
            .unwrap();
        let targets = panel.targets();
        assert_eq!(targets.len(), panel.entries.len() - 1);
        assert!(targets.iter().all(|p| p.parent() == Some(tree.path())));

        // without marks, targets falls back to the cursor entry
        panel.marked.clear();
        panel.move_top();
        assert!(panel.targets().is_empty()); // ".." is never a target
        panel.move_down();
        assert_eq!(panel.targets().len(), 1);
    }

    #[test]
    fn filter_hides_files_but_not_dirs() {
        let tree = make_tree();
        let mut panel = Panel::new(tree.path().to_path_buf()).unwrap();
        panel.filter = Some(crate::pattern::Pattern {
            text: "*.md".into(),
            ..crate::pattern::Pattern::default()
        });
        panel.reload().unwrap();
        let listed = names(&panel);
        assert!(listed.contains(&"README.md".to_string()));
        assert!(!listed.contains(&"cargo.lock".to_string()));
        assert!(listed.contains(&"src".to_string())); // dirs always show
        panel.filter = None;
        panel.reload().unwrap();
        assert!(names(&panel).contains(&"cargo.lock".to_string()));
    }

    #[test]
    fn find_prefix_is_case_insensitive_and_wraps() {
        let tree = make_tree();
        let panel = Panel::new(tree.path().to_path_buf()).unwrap();
        // entries: .., Docs, src, .hidden, cargo.lock, README.md
        let readme = panel.find_prefix("read", 0).unwrap();
        assert_eq!(panel.entries[readme].name, "README.md");
        // wraps: searching for "docs" starting past its position
        let docs = panel.find_prefix("docs", readme).unwrap();
        assert_eq!(panel.entries[docs].name, "Docs");
        assert_eq!(panel.find_prefix("nope", 0), None);
        // "." matches ".hidden" but never the ".." pseudo-entry
        let hidden = panel.find_prefix(".", 0).unwrap();
        assert_eq!(panel.entries[hidden].name, ".hidden");
    }

    /// mc matches from the start of the name; anywhere in it was rcmd's
    /// own, and is now asked for (PLAN11 D7.7).
    #[test]
    fn quick_search_matches_the_start_unless_asked_for_anywhere() {
        let tree = make_tree();
        let panel = Panel::new(tree.path().to_path_buf()).unwrap();
        let at = |text: &str, anywhere: bool| {
            panel
                .find_match(text, 0, true, anywhere)
                .map(|i| panel.entries[i].name.to_string_lossy().into_owned())
        };
        assert_eq!(at("lock", false), None);
        assert_eq!(at("car", false).as_deref(), Some("cargo.lock"));
        assert_eq!(at("lock", true).as_deref(), Some("cargo.lock"));
        // a glob is anchored at the start either way, as mc's is
        assert_eq!(at("*.lock", false).as_deref(), Some("cargo.lock"));
    }

    #[test]
    fn quick_search_matches_anywhere_in_the_name() {
        let tree = make_tree();
        let panel = Panel::new(tree.path().to_path_buf()).unwrap();
        // entries: .., Docs, src, .hidden, cargo.lock, README.md
        let at = |text: &str, from: usize| {
            panel
                .find_match(text, from, true, true)
                .map(|i| panel.entries[i].name.to_string_lossy().into_owned())
        };
        // a substring, not just a prefix, with quick_search_anywhere
        assert_eq!(at("lock", 0).as_deref(), Some("cargo.lock"));
        assert_eq!(at("read", 0).as_deref(), Some("README.md"));
        // case folded, unless the text carries a capital of its own
        assert_eq!(at("docs", 0).as_deref(), Some("Docs"));
        assert_eq!(at("DOCS", 0), None);
        // a wildcard switches to glob matching, with mc's trailing *
        assert_eq!(at("*.lock", 0).as_deref(), Some("cargo.lock"));
        assert_eq!(at("s?c", 0).as_deref(), Some("src"));
        assert_eq!(at("nope", 0), None);
        // ".." is never a match, however well it fits
        assert_eq!(at("..", 0), None);
    }

    #[test]
    fn quick_search_wraps_both_ways() {
        let tree = make_tree();
        let panel = Panel::new(tree.path().to_path_buf()).unwrap();
        let dot = panel.find_match("hidden", 0, true, true).unwrap();
        // forwards from just past it wraps around to it again
        assert_eq!(panel.find_match("hidden", dot + 1, true, true), Some(dot));
        // and backwards finds it from the other side
        assert_eq!(
            panel.find_match("hidden", dot.saturating_sub(1), false, true),
            Some(dot)
        );
    }

    #[test]
    fn enter_and_go_up_restores_cursor_on_origin_dir() {
        let tree = make_tree();
        let mut panel = Panel::new(tree.path().to_path_buf()).unwrap();
        let src_pos = panel.entries.iter().position(|e| e.name == "src").unwrap();
        panel.cursor = src_pos;
        assert!(panel.enter().unwrap());
        assert_eq!(panel.cwd, tree.path().join("src"));
        assert!(panel.go_up().unwrap());
        assert_eq!(panel.cwd, tree.path());
        assert_eq!(panel.selected().unwrap().name, "src");
    }

    #[test]
    fn changing_directory_clears_marks() {
        let tree = make_tree();
        let mut panel = Panel::new(tree.path().to_path_buf()).unwrap();
        panel
            .mark_pattern(
                &crate::pattern::Pattern {
                    text: "*".into(),
                    files_only: false,
                    ..crate::pattern::Pattern::default()
                },
                true,
            )
            .unwrap();
        assert!(!panel.marked.is_empty());
        let src_pos = panel.entries.iter().position(|e| e.name == "src").unwrap();
        panel.cursor = src_pos;
        panel.enter().unwrap();
        assert!(panel.marked.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn local_entries_carry_extended_stat() {
        use std::os::unix::fs::MetadataExt;
        let tree = make_tree();
        let panel = Panel::new(tree.path().to_path_buf()).unwrap();
        let file = panel
            .entries
            .iter()
            .find(|e| !e.is_dir() && !e.is_parent())
            .unwrap();
        let meta = std::fs::metadata(tree.path().join(&file.name)).unwrap();
        assert_eq!(file.extra.uid, Some(meta.uid()));
        assert_eq!(file.extra.gid, Some(meta.gid()));
        assert_eq!(file.extra.nlink, Some(meta.nlink()));
        assert_eq!(file.extra.inode, Some(meta.ino()));
        assert!(file.extra.atime.is_some());
        assert!(file.extra.ctime.is_some());
    }

    #[test]
    fn history_walks_back_forward_and_truncates() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for name in ["a", "b", "c"] {
            fs::create_dir(root.join(name)).unwrap();
        }
        let mut panel = Panel::new(root.clone()).unwrap();
        panel.cd(root.join("a")).unwrap();
        panel.cd(root.join("b")).unwrap();
        // reloads do not grow the history
        panel.reload().unwrap();

        let back = panel.hist_back().unwrap();
        assert_eq!(back, root.join("a").display().to_string());
        panel.cd(PathBuf::from(&back)).unwrap();
        assert_eq!(panel.cwd, root.join("a"));

        let back = panel.hist_back().unwrap();
        assert_eq!(back, root.display().to_string());
        panel.cd(PathBuf::from(&back)).unwrap();
        assert!(panel.hist_back().is_none());

        let fwd = panel.hist_forward().unwrap();
        assert_eq!(fwd, root.join("a").display().to_string());
        panel.cd(PathBuf::from(&fwd)).unwrap();

        // a new stop from the middle drops the forward entries
        panel.cd(root.join("c")).unwrap();
        assert!(panel.hist_forward().is_none());
        assert_eq!(
            panel.hist_back().unwrap(),
            root.join("a").display().to_string()
        );
    }

    #[test]
    fn abandoned_history_navigation_self_corrects() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for name in ["a", "b"] {
            fs::create_dir(root.join(name)).unwrap();
        }
        let mut panel = Panel::new(root.clone()).unwrap();
        panel.cd(root.join("a")).unwrap();
        // start going back, but navigate somewhere else instead
        let _ = panel.hist_back().unwrap();
        panel.cd(root.join("b")).unwrap();
        assert!(panel.hist_forward().is_none());
        assert_eq!(
            panel.hist_back().unwrap(),
            root.join("a").display().to_string()
        );
    }

    #[test]
    fn enter_on_file_is_a_no_op() {
        let tree = make_tree();
        let mut panel = Panel::new(tree.path().to_path_buf()).unwrap();
        panel.move_bottom();
        assert!(!panel.enter().unwrap());
        assert_eq!(panel.cwd, tree.path());
    }

    #[test]
    fn enter_and_leave_archive() {
        use std::io::Write as _;
        let tree = make_tree();
        let zip_path = tree.path().join("bundle.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("inner/file.txt", options).unwrap();
        zip.write_all(b"zipped").unwrap();
        zip.finish().unwrap();

        let mut panel = Panel::new(tree.path().to_path_buf()).unwrap();
        let pos = panel
            .entries
            .iter()
            .position(|e| e.name == "bundle.zip")
            .unwrap();
        panel.cursor = pos;
        assert!(panel.enter().unwrap());
        assert!(!panel.is_local());
        assert_eq!(panel.cwd, PathBuf::new());
        assert!(panel.display_path().contains("bundle.zip://"));
        assert_eq!(panel.local_cwd(), tree.path());
        // root of the archive: "..", inner/
        assert!(panel.entries[0].is_parent());
        assert!(panel.entries.iter().any(|e| e.name == "inner"));

        // descend, then climb all the way back out
        let inner = panel
            .entries
            .iter()
            .position(|e| e.name == "inner")
            .unwrap();
        panel.cursor = inner;
        assert!(panel.enter().unwrap());
        assert!(panel.entries.iter().any(|e| e.name == "file.txt"));
        assert!(panel.go_up().unwrap()); // back to archive root
        assert!(panel.go_up().unwrap()); // out of the archive
        assert!(panel.is_local());
        assert_eq!(panel.cwd, tree.path());
        assert_eq!(panel.selected().unwrap().name, "bundle.zip");
    }

    #[test]
    fn cd_leaves_archive() {
        use std::io::Write as _;
        let tree = make_tree();
        let zip_path = tree.path().join("bundle.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
        zip.start_file("f", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"x").unwrap();
        zip.finish().unwrap();

        let mut panel = Panel::new(tree.path().to_path_buf()).unwrap();
        panel.cursor = panel
            .entries
            .iter()
            .position(|e| e.name == "bundle.zip")
            .unwrap();
        panel.enter().unwrap();
        assert!(!panel.is_local());
        panel.cd(tree.path().join("src")).unwrap();
        assert!(panel.is_local());
        assert_eq!(panel.cwd, tree.path().join("src"));
    }

    struct SlowFs {
        delay: Duration,
    }

    impl FsProvider for SlowFs {
        fn read_dir(&self, _dir: &Path) -> io::Result<Vec<Entry>> {
            std::thread::sleep(self.delay);
            Ok(vec![Entry {
                name: OsString::from("slow-file.txt"),
                kind: crate::entry::EntryKind::File,
                size: 1,
                mtime: None,
                mode: 0o644,
                link_target: None,
                extra: Default::default(),
            }])
        }
        fn stat(&self, _path: &Path) -> io::Result<Entry> {
            Err(io::Error::other("unused"))
        }
        fn open_read(&self, _path: &Path) -> io::Result<Box<dyn std::io::Read + Send>> {
            Err(io::Error::other("unused"))
        }
    }

    #[test]
    fn slow_listing_goes_pending_then_applies() {
        let tree = make_tree();
        let mut panel = Panel::new(tree.path().to_path_buf()).unwrap();
        panel.fs = Arc::new(SlowFs {
            delay: Duration::from_millis(300),
        });
        let target = tree.path().join("src");
        let done = panel.request_dir(target.clone(), LoadKind::Enter).unwrap();
        assert!(!done);
        assert!(panel.is_loading());
        assert_eq!(panel.cwd, tree.path()); // untouched while pending

        let mut applied = None;
        for _ in 0..100 {
            if let Some(result) = panel.poll_pending() {
                applied = Some(result);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        applied.expect("load finished").unwrap();
        assert!(!panel.is_loading());
        assert_eq!(panel.cwd, target);
        assert!(panel.entries.iter().any(|e| e.name == "slow-file.txt"));
    }

    #[test]
    fn cancelled_pending_load_never_applies() {
        let tree = make_tree();
        let mut panel = Panel::new(tree.path().to_path_buf()).unwrap();
        panel.fs = Arc::new(SlowFs {
            delay: Duration::from_millis(250),
        });
        let done = panel
            .request_dir(tree.path().join("src"), LoadKind::Enter)
            .unwrap();
        assert!(!done);
        panel.cancel_pending();
        assert!(!panel.is_loading());
        std::thread::sleep(Duration::from_millis(350));
        assert!(panel.poll_pending().is_none());
        assert_eq!(panel.cwd, tree.path());
        assert!(!panel.entries.iter().any(|e| e.name == "slow-file.txt"));
    }

    #[test]
    fn adopt_remote_and_return_to_local() {
        let tree = make_tree();
        let mut panel = Panel::new(tree.path().to_path_buf()).unwrap();
        panel
            .mark_pattern(
                &crate::pattern::Pattern {
                    text: "*".into(),
                    files_only: false,
                    ..crate::pattern::Pattern::default()
                },
                true,
            )
            .unwrap();

        let raw = vec![
            Entry {
                name: OsString::from("etc"),
                kind: crate::entry::EntryKind::Dir,
                size: 0,
                mtime: None,
                mode: 0o755,
                link_target: None,
                extra: Default::default(),
            },
            Entry {
                name: OsString::from("motd"),
                kind: crate::entry::EntryKind::File,
                size: 5,
                mtime: None,
                mode: 0o644,
                link_target: None,
                extra: Default::default(),
            },
        ];
        panel.adopt_remote(
            Arc::new(SlowFs {
                delay: Duration::from_millis(0),
            }),
            "sftp://bob@box".into(),
            PathBuf::from("/srv"),
            raw,
        );

        assert!(panel.is_remote());
        assert!(!panel.is_local());
        assert_eq!(panel.display_path(), "sftp://bob@box/srv");
        assert!(panel.marked.is_empty());
        // "..", then dirs first
        assert!(panel.entries[0].is_parent());
        assert_eq!(panel.entries[1].name, "etc");
        assert_eq!(panel.entries[2].name, "motd");
        // remote targets resolve against the remote cwd
        panel.cursor = 2;
        assert_eq!(panel.targets(), vec![PathBuf::from("/srv/motd")]);

        panel.to_local(tree.path().to_path_buf()).unwrap();
        assert!(panel.is_local());
        assert_eq!(panel.cwd, tree.path());
        assert!(panel.entries.iter().any(|e| e.name == "README.md"));
    }

    #[test]
    fn cursor_movement_clamps_at_both_ends() {
        let tree = make_tree();
        let mut panel = Panel::new(tree.path().to_path_buf()).unwrap();
        panel.page_up(100);
        assert_eq!(panel.cursor, 0);
        panel.page_down(100);
        assert_eq!(panel.cursor, panel.entries.len() - 1);
        panel.move_down();
        assert_eq!(panel.cursor, panel.entries.len() - 1);
    }
}
