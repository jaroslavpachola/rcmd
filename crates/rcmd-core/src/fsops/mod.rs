//! Long-running file operations, executed on a worker thread.
//!
//! The worker streams [`JobEvent`]s to the UI over a channel. When it hits
//! a decision point (existing target, I/O error) it sends an `Ask*` event
//! and blocks until the UI answers with a [`Reply`]. Cancellation is a
//! shared flag checked between chunks and files; dropping the [`JobHandle`]
//! also unblocks a waiting worker because the reply channel closes.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::SystemTime;

use crate::entry::EntryKind;
use crate::mask::{self, Mask};
use crate::vfs::FsProvider;

mod checksum;
mod copy;
mod delete;
mod lowlevel;
mod modes;
mod moves;
mod pack;
mod transfer;

pub use checksum::*;
pub use copy::*;
pub use delete::*;
use lowlevel::*;
pub use modes::*;
pub use moves::*;
pub use pack::*;
pub use transfer::*;

const CHUNK: usize = 256 * 1024;

#[derive(Debug)]
pub enum JobEvent {
    /// Totals from the pre-scan (bytes is 0 for move/delete jobs).
    Total { files: u64, bytes: u64 },
    Progress {
        files_done: u64,
        bytes_done: u64,
        current: PathBuf,
        /// Bytes of `current` written so far, and how many it has in
        /// total - both 0 where the operation moves whole items rather
        /// than bytes (move, delete), which is what makes a per-file
        /// bar something the UI can simply leave out.
        file_done: u64,
        file_total: u64,
    },
    /// Target exists. `src` and `dst` are what the prompt puts on
    /// screen and what the sticky Update / Size-differs answers compare;
    /// `can_append` is false where the target is not a local file, so
    /// Append and Reget have nothing to open.
    AskOverwrite {
        path: PathBuf,
        src: FileFacts,
        dst: FileFacts,
        can_append: bool,
    },
    /// Operation failed; answer with Retry/Skip/SkipAll/Abort.
    AskError { path: PathBuf, message: String },
    /// One item moved, and where from - the record an undo is built
    /// from. Only sent where the move was a clean one: a move onto a
    /// name that was already taken is not reported, since putting the
    /// source back would not bring back what it landed on.
    Moved { from: PathBuf, to: PathBuf },
    /// One item sent to the trash, by where it was: what an undo of
    /// the F8 takes back out.
    Trashed { path: PathBuf },
    /// One item taken out of the trash, by where it went back to: what
    /// an undo of that puts in again.
    Restored { path: PathBuf },
    /// Something the job left alone, and why: the lines of the report a
    /// finished job can show, where a bare count said only how many.
    Skipped { path: PathBuf, reason: String },
    Done {
        files_done: u64,
        skipped: u64,
        aborted: bool,
    },
}

/// The answer to "the target exists" (`JobEvent::AskOverwrite`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExistsReply {
    Overwrite,
    OverwriteAll,
    /// mc's Update: from here on, overwrite only where the source is
    /// newer than the target.
    UpdateAll,
    /// mc's "If size differs": from here on, overwrite only where the
    /// two sizes disagree.
    SizeDiffersAll,
    /// mc's Append: put the source on the end of the target.
    Append,
    /// mc's Reget: resume - keep what is already there and copy only
    /// the rest of the source.
    Reget,
    Skip,
    SkipAll,
    Abort,
}

/// The answer to "this failed" (`JobEvent::AskError`). Its own type, on
/// its own channel: the two questions shared one `Reply`, and an answer
/// that made sense only to the other was an abort.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorReply {
    Retry,
    Skip,
    SkipAll,
    Abort,
}

/// Either answer, for a front end that holds whichever question the job
/// asked; [`JobHandle::answer`] sends it where it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Exists(ExistsReply),
    Error(ErrorReply),
}

/// The size and modification time of one side of an overwrite question.
/// Missing metadata reads as a zero-length file of unknown age, which is
/// the safe way round: it never makes "newer" or "same size" true.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileFacts {
    pub size: u64,
    pub mtime: Option<SystemTime>,
}

impl FileFacts {
    pub fn of_path(path: &Path) -> FileFacts {
        match path.symlink_metadata() {
            Ok(meta) => FileFacts {
                size: meta.len(),
                mtime: meta.modified().ok(),
            },
            Err(_) => FileFacts::default(),
        }
    }

    fn of_entry(entry: &crate::entry::Entry) -> FileFacts {
        FileFacts {
            size: entry.size,
            mtime: entry.mtime,
        }
    }

    /// Strictly newer than `other`. An unknown time is never newer, so
    /// mc's Update leaves such a target alone rather than clobbering it.
    fn newer_than(self, other: FileFacts) -> bool {
        match (self.mtime, other.mtime) {
            (Some(mine), Some(theirs)) => mine > theirs,
            _ => false,
        }
    }
}

/// What a copy or move does beyond moving the bytes - MC's copy dialog
/// checkboxes. The defaults are the careful ones and deliberately not
/// mc's: attributes are kept, links are recreated rather than followed,
/// relative symlinks keep pointing where they pointed, and a directory
/// copied onto an existing directory of its own name goes *inside* it
/// instead of merging into it. mc's default there is the merge, which is
/// the one that can silently mix two trees together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferOpts {
    /// Copy permissions and modification times onto the target.
    pub preserve: bool,
    /// Copy what a symlink points at, instead of the link itself.
    pub follow_links: bool,
    /// A directory copied onto an existing directory goes inside it;
    /// off merges the source's contents into the target, as mc does.
    pub dive: bool,
    /// Recompute relative symlinks so they resolve to the same file
    /// from wherever they land.
    pub stable_symlinks: bool,
    /// Replace an existing target without asking. Off everywhere the
    /// user has not already answered that question - which is what a
    /// synchronize is, and nothing else is.
    pub overwrite: bool,
    /// Read each copy back and compare it with the source. Doubles the
    /// reading, and is the only thing that turns "the write returned
    /// no error" into "the bytes are there" - which is what a failing
    /// stick or a long haul over sftp makes worth having.
    pub verify: bool,
    /// Push every copy to the disk before calling it done, and the
    /// directory entry after it: slower, and what a copy to a stick
    /// about to be pulled out needs.
    pub fsync: bool,
}

impl Default for TransferOpts {
    fn default() -> TransferOpts {
        TransferOpts {
            preserve: true,
            follow_links: false,
            dive: true,
            stable_symlinks: true,
            overwrite: false,
            verify: false,
            fsync: false,
        }
    }
}

/// MC's mask copy/rename: which of the sources take part, and what
/// they are called when they land.
#[derive(Debug, Clone)]
pub struct Rename {
    /// Only sources whose name matches are copied at all.
    pub source: Mask,
    /// The destination's last component when it carries wildcards;
    /// `None` leaves every name as it is.
    pub target: Option<String>,
}

impl Rename {
    /// A mask that neither filters nor renames is not worth carrying.
    pub fn new(source: Mask, target: Option<String>) -> Option<Rename> {
        (!source.is_catch_all() || target.is_some()).then_some(Rename { source, target })
    }

    fn accepts(&self, path: &Path) -> bool {
        self.source.matches(&file_name_of(path))
    }

    /// The name this source lands under, or `None` when the mask only
    /// filters and the name is kept.
    fn name_for(&self, path: &Path) -> Option<String> {
        let target = self.target.as_ref()?;
        let name = file_name_of(path);
        let caps = self.source.captures(&name)?;
        Some(mask::expand(target, &caps, &name))
    }
}

/// The longest name a directory takes, in bytes: NAME_MAX on Linux and
/// macOS alike.
const NAME_MAX: usize = 255;

/// A hidden name beside `target` for something on its way to becoming
/// it, or out of its way: `.{name}.rcmd-{tag}`, so it is plain whose it
/// is - or `.rcmd-{tag}` alone when that would pass [`NAME_MAX`], since
/// a name that fits a directory must still be one a copy can be staged
/// for. The name is used as bytes: one that is not UTF-8 stays as long.
fn hidden_beside(target: &Path, tag: &str) -> PathBuf {
    use std::os::unix::ffi::OsStrExt as _;
    let name = target.file_name().unwrap_or_default().as_bytes();
    let suffix = format!(".rcmd-{tag}");
    let mut long = Vec::with_capacity(1 + name.len() + suffix.len());
    long.push(b'.');
    long.extend_from_slice(name);
    long.extend_from_slice(suffix.as_bytes());
    let hidden = match long.len() <= NAME_MAX {
        true => std::ffi::OsStr::from_bytes(&long).to_os_string(),
        false => suffix.into(),
    };
    target.with_file_name(hidden)
}

fn file_name_of(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// What to do with a target that already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Overwrite {
    Replace,
    Append,
    Reget,
    Skip,
}

/// A sticky answer to "the target exists": mc's All, Update, "If size
/// differs" and None answer every remaining file without asking again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Policy {
    Ask,
    All,
    Newer,
    SizeDiffers,
    None,
}

pub struct JobHandle {
    pub events: Receiver<JobEvent>,
    exists: Sender<ExistsReply>,
    errors: Sender<ErrorReply>,
    flags: Arc<JobFlags>,
    pub thread: Option<JoinHandle<()>>,
}

/// What the UI tells a running job, and the bell that wakes a job
/// waiting on it. The flags are atomics, read between one piece of work
/// and the next without a lock; every change rings the bell, so a
/// paused or held job sleeps until there is something to wake for -
/// where it looked again every 50 ms.
#[derive(Default)]
struct JobFlags {
    cancel: AtomicBool,
    /// Paused: the job stops at its next look at `cancel`, which every
    /// loop in here makes between one piece of work and the next.
    pause: AtomicBool,
    /// Held: queued behind another job, and not begun.
    held: AtomicBool,
    bell: std::sync::Mutex<()>,
    rung: std::sync::Condvar,
}

impl JobFlags {
    /// Set `flag` and wake whoever waits. The store comes before the
    /// lock, and a waiter checks under it, so no change slips between
    /// a waiter's look and its sleep.
    fn set(&self, flag: &AtomicBool, on: bool) {
        flag.store(on, Ordering::Relaxed);
        let _bell = self
            .bell
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.rung.notify_all();
    }

    /// Sleep while `stay` holds, waking at each change.
    fn wait_while(&self, stay: impl Fn(&JobFlags) -> bool) {
        let mut bell = self
            .bell
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while stay(self) {
            bell = self
                .rung
                .wait(bell)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn is(flag: &AtomicBool) -> bool {
        flag.load(Ordering::Relaxed)
    }
}

impl JobHandle {
    /// Answer the question the job is waiting on.
    pub fn answer(&self, answer: Answer) {
        let _ = match answer {
            Answer::Exists(reply) => self.exists.send(reply).is_ok(),
            Answer::Error(reply) => self.errors.send(reply).is_ok(),
        };
    }

    pub fn cancel(&self) {
        self.flags.set(&self.flags.cancel, true);
    }

    pub fn set_paused(&self, paused: bool) {
        self.flags.set(&self.flags.pause, paused);
    }

    pub fn is_paused(&self) -> bool {
        JobFlags::is(&self.flags.pause)
    }

    /// Let a held job begin.
    pub fn release(&self) {
        self.flags.set(&self.flags.held, false);
    }

    pub fn is_held(&self) -> bool {
        JobFlags::is(&self.flags.held)
    }
}

/// A job nobody holds a handle to is a job nobody can answer or stop.
impl Drop for JobHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

thread_local! {
    static HOLD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Every job started on this thread while `on` is held until
/// [`JobHandle::release`]: how a queued job is started without a
/// moment in which it has already begun. The flag is the caller's
/// thread's, so the job cannot race it.
pub fn hold_new_jobs(on: bool) {
    HOLD.with(|hold| hold.set(on));
}

struct Aborted;

enum Decision {
    Retry,
    Skip,
}

enum CopyErr {
    Io(io::Error),
    Cancelled,
}

struct Ctx {
    tx: Sender<JobEvent>,
    exists: Receiver<ExistsReply>,
    errors: Receiver<ErrorReply>,
    flags: Arc<JobFlags>,
    files_done: u64,
    bytes_done: u64,
    skipped: u64,
    /// The sticky answer to existing targets, once one has been given.
    policy: Policy,
    skip_all_errors: bool,
    opts: TransferOpts,
    /// The source currently being copied, so a symlink can tell whether
    /// it points inside the copy or out of it.
    copy_root: Option<PathBuf>,
    /// Files with more than one name, by device and inode, and where the
    /// first of those names was copied to: the second becomes a link to
    /// the copy, as the source's was, instead of a second file.
    links: std::collections::HashMap<(u64, u64), PathBuf>,
    /// Bytes written of the file in hand, and its size.
    file_done: u64,
    file_total: u64,
}

impl Ctx {
    /// Whether to stop - and the place a paused job waits, since every
    /// loop asks this between one piece of work and the next.
    fn cancelled(&self) -> bool {
        let flags = &*self.flags;
        // the lock only for a job that is paused: every other look is
        // the atomic's alone
        if JobFlags::is(&flags.pause) {
            flags.wait_while(|f| JobFlags::is(&f.pause) && !JobFlags::is(&f.cancel));
        }
        JobFlags::is(&flags.cancel)
    }

    /// Report a move that can be undone. `clean` is false where the
    /// destination was already taken, which is the one case putting the
    /// source back would not restore.
    fn moved(&self, clean: bool, from: &Path, to: &Path) {
        if clean {
            let _ = self.tx.send(JobEvent::Moved {
                from: from.to_path_buf(),
                to: to.to_path_buf(),
            });
        }
    }

    /// Report how far along the job is. Nobody left to report to means
    /// the handle was dropped, and the job stops at its next look at
    /// `cancel` rather than going on unwatched.
    fn progress(&self, current: &Path) {
        let sent = self.tx.send(JobEvent::Progress {
            files_done: self.files_done,
            bytes_done: self.bytes_done,
            current: current.to_path_buf(),
            file_done: self.file_done,
            file_total: self.file_total,
        });
        if sent.is_err() {
            self.flags.set(&self.flags.cancel, true);
        }
    }

    /// Start counting a file's own bytes; `progress` reports them until
    /// the next file replaces them.
    fn begin_file(&mut self, size: u64) {
        self.file_done = 0;
        self.file_total = size;
    }

    fn ask_error(&mut self, path: &Path, message: String) -> Result<Decision, Aborted> {
        if self.skip_all_errors {
            self.skipped += 1;
            self.report(path, &message);
            return Ok(Decision::Skip);
        }
        if self
            .tx
            .send(JobEvent::AskError {
                path: path.to_path_buf(),
                message: message.clone(),
            })
            .is_err()
        {
            return Err(Aborted);
        }
        match self.errors.recv() {
            Ok(ErrorReply::Retry) => Ok(Decision::Retry),
            Ok(ErrorReply::Skip) => {
                self.skipped += 1;
                self.report(path, &message);
                Ok(Decision::Skip)
            }
            Ok(ErrorReply::SkipAll) => {
                self.skip_all_errors = true;
                self.skipped += 1;
                self.report(path, &message);
                Ok(Decision::Skip)
            }
            // Abort, or nobody left to answer
            Ok(ErrorReply::Abort) | Err(_) => Err(Aborted),
        }
    }

    /// Run `op`, letting the user retry/skip/abort on failure.
    /// Ok(Some(v)) on success, Ok(None) if the item was skipped.
    fn with_retry<T, E: std::fmt::Display>(
        &mut self,
        path: &Path,
        mut op: impl FnMut() -> Result<T, E>,
    ) -> Result<Option<T>, Aborted> {
        loop {
            if self.cancelled() {
                return Err(Aborted);
            }
            match op() {
                Ok(v) => return Ok(Some(v)),
                Err(err) => match self.ask_error(path, err.to_string())? {
                    Decision::Retry => continue,
                    Decision::Skip => return Ok(None),
                },
            }
        }
    }

    /// Present a permanent error; only Skip/SkipAll/Abort make progress.
    fn error(&mut self, path: &Path, message: &str) -> Result<(), Aborted> {
        loop {
            match self.ask_error(path, message.to_string())? {
                Decision::Retry => continue,
                Decision::Skip => return Ok(()),
            }
        }
    }

    /// What to do about `dst` already existing. `can_append` says
    /// whether Append and Reget are on the table - they need a local
    /// file to open, so only the plain file copy offers them.
    fn may_overwrite(
        &mut self,
        src: FileFacts,
        dst: &Path,
        can_append: bool,
    ) -> Result<Overwrite, Aborted> {
        loop {
            let err = match dst.symlink_metadata() {
                Ok(meta) => {
                    let facts = FileFacts {
                        size: meta.len(),
                        mtime: meta.modified().ok(),
                    };
                    return self.decide_overwrite(src, facts, dst, can_append);
                }
                Err(err) => err,
            };
            if let Some(decided) = self.unknown_target(dst, &err)? {
                return Ok(decided);
            }
        }
    }

    /// A look at a target that failed. NotFound is a free name; anything
    /// else - a refusal, a link that went quiet - says nothing about
    /// whether a file is there, and taking it for free overwrote one
    /// unasked. That is asked about as an error: `None` is Retry, to
    /// look again; Skip leaves the target be.
    fn unknown_target(
        &mut self,
        dst: &Path,
        err: &io::Error,
    ) -> Result<Option<Overwrite>, Aborted> {
        if err.kind() == io::ErrorKind::NotFound {
            return Ok(Some(Overwrite::Replace));
        }
        let message = format!("cannot tell whether it is there: {err}");
        match self.ask_error(dst, message)? {
            Decision::Retry => Ok(None),
            Decision::Skip => Ok(Some(Overwrite::Skip)),
        }
    }

    /// Provider-aware variant: existence and facts come through `fs`,
    /// and appending is never offered - a provider hands out a writer,
    /// not a file to seek in.
    fn may_overwrite_fs(
        &mut self,
        fs: &dyn FsProvider,
        src: FileFacts,
        dst: &Path,
    ) -> Result<Overwrite, Aborted> {
        // Append and Reget where this provider can add to a file
        let can_append = fs.writer().is_some_and(super::vfs::FsWrite::can_append);
        loop {
            let err = match fs.stat(dst) {
                Ok(entry) => {
                    let facts = FileFacts::of_entry(&entry);
                    return self.decide_overwrite(src, facts, dst, can_append);
                }
                Err(err) => err,
            };
            if let Some(decided) = self.unknown_target(dst, &err)? {
                return Ok(decided);
            }
        }
    }

    fn decide_overwrite(
        &mut self,
        src: FileFacts,
        dst_facts: FileFacts,
        dst: &Path,
        can_append: bool,
    ) -> Result<Overwrite, Aborted> {
        if self.opts.overwrite {
            return Ok(Overwrite::Replace);
        }
        match self.policy {
            Policy::All => return Ok(Overwrite::Replace),
            Policy::None => return Ok(self.skip(dst)),
            Policy::Newer => return Ok(self.sticky(src.newer_than(dst_facts), dst)),
            Policy::SizeDiffers => return Ok(self.sticky(src.size != dst_facts.size, dst)),
            Policy::Ask => {}
        }
        if self
            .tx
            .send(JobEvent::AskOverwrite {
                path: dst.to_path_buf(),
                src,
                dst: dst_facts,
                can_append,
            })
            .is_err()
        {
            return Err(Aborted);
        }
        match self.exists.recv() {
            Ok(ExistsReply::Overwrite) => Ok(Overwrite::Replace),
            Ok(ExistsReply::Append) => Ok(Overwrite::Append),
            Ok(ExistsReply::Reget) => Ok(Overwrite::Reget),
            Ok(ExistsReply::OverwriteAll) => {
                self.policy = Policy::All;
                Ok(Overwrite::Replace)
            }
            // the sticky answers decide this file too, not just the rest
            Ok(ExistsReply::UpdateAll) => {
                self.policy = Policy::Newer;
                Ok(self.sticky(src.newer_than(dst_facts), dst))
            }
            Ok(ExistsReply::SizeDiffersAll) => {
                self.policy = Policy::SizeDiffers;
                Ok(self.sticky(src.size != dst_facts.size, dst))
            }
            Ok(ExistsReply::Skip) => Ok(self.skip(dst)),
            Ok(ExistsReply::SkipAll) => {
                self.policy = Policy::None;
                Ok(self.skip(dst))
            }
            Ok(ExistsReply::Abort) | Err(_) => Err(Aborted),
        }
    }

    fn sticky(&mut self, replace: bool, dst: &Path) -> Overwrite {
        if replace {
            Overwrite::Replace
        } else {
            self.skip(dst)
        }
    }

    fn skip(&mut self, dst: &Path) -> Overwrite {
        self.skipped += 1;
        self.report(dst, "already there, not overwritten");
        Overwrite::Skip
    }

    /// A line of the skip report.
    fn report(&self, path: &Path, reason: &str) {
        let _ = self.tx.send(JobEvent::Skipped {
            path: path.to_path_buf(),
            reason: reason.to_string(),
        });
    }
}

fn spawn(work: impl FnOnce(&mut Ctx) -> Result<(), Aborted> + Send + 'static) -> JobHandle {
    spawn_with(TransferOpts::default(), work)
}

fn spawn_with(
    opts: TransferOpts,
    work: impl FnOnce(&mut Ctx) -> Result<(), Aborted> + Send + 'static,
) -> JobHandle {
    let (event_tx, event_rx) = mpsc::channel();
    let (exists_tx, exists_rx) = mpsc::channel();
    let (errors_tx, errors_rx) = mpsc::channel();
    let flags = Arc::new(JobFlags {
        held: AtomicBool::new(HOLD.with(std::cell::Cell::get)),
        ..JobFlags::default()
    });
    let worker_flags = flags.clone();
    let thread = thread::spawn(move || {
        worker_flags.wait_while(|f| JobFlags::is(&f.held) && !JobFlags::is(&f.cancel));
        let mut ctx = Ctx {
            tx: event_tx,
            exists: exists_rx,
            errors: errors_rx,
            flags: worker_flags,
            files_done: 0,
            bytes_done: 0,
            skipped: 0,
            policy: Policy::Ask,
            skip_all_errors: false,
            opts,
            copy_root: None,
            links: std::collections::HashMap::new(),
            file_done: 0,
            file_total: 0,
        };
        let aborted = work(&mut ctx).is_err();
        let _ = ctx.tx.send(JobEvent::Done {
            files_done: ctx.files_done,
            skipped: ctx.skipped,
            aborted,
        });
    });
    JobHandle {
        events: event_rx,
        exists: exists_tx,
        errors: errors_tx,
        flags,
        thread: Some(thread),
    }
}

/// Count files and bytes ahead of a copy/delete; errors here are ignored,
/// they will surface as dialogs during the real operation.
fn scan(paths: &[PathBuf]) -> (u64, u64) {
    fn walk(path: &Path, files: &mut u64, bytes: &mut u64) {
        let Ok(meta) = path.symlink_metadata() else {
            return;
        };
        if meta.is_dir() {
            if let Ok(rd) = fs::read_dir(path) {
                for dent in rd.flatten() {
                    walk(&dent.path(), files, bytes);
                }
            }
        } else {
            *files += 1;
            if meta.is_file() {
                *bytes += meta.len();
            }
        }
    }
    let (mut files, mut bytes) = (0, 0);
    for path in paths {
        walk(path, &mut files, &mut bytes);
    }
    (files, bytes)
}

/// MC's stable symlinks: a *relative* link copied somewhere else would
/// point at a different file, so its value is recomputed from the new
/// location back to the same target.
///
/// With one refinement mc does not make, and which is very likely why mc
/// ships this switched off: a link pointing *inside* the tree being
/// copied is left exactly as it is. Rewriting those would aim the copy
/// back at the original tree, leaving it depending on a directory the
/// user may be about to delete; leaving them keeps the copy
/// self-contained. Only links reaching outside the copy - the ones that
/// would otherwise break - are rewritten.
fn stable_link_target(target: &Path, src: &Path, dst: &Path, root: Option<&Path>) -> PathBuf {
    if target.is_absolute() {
        return target.to_path_buf();
    }
    let (Some(src_dir), Some(dst_dir)) = (src.parent(), dst.parent()) else {
        return target.to_path_buf();
    };
    let pointed_at = lexical_join(src_dir, target);
    if let Some(root) = root
        && pointed_at.starts_with(root)
    {
        return target.to_path_buf();
    }
    relative_to(&pointed_at, &lexical_join(dst_dir, Path::new(""))).unwrap_or(pointed_at)
}

/// `base` + `rest`, with `.` dropped and `..` cancelled against the
/// component before it. Purely textual: the file it names need not
/// exist, which matters for a link that is copied before its target is.
pub fn lexical_join(base: &Path, rest: &Path) -> PathBuf {
    let mut out: Vec<std::ffi::OsString> = Vec::new();
    let mut absolute = false;
    for component in base.components().chain(rest.components()) {
        match component {
            Component::RootDir => {
                absolute = true;
                out.clear();
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if out.last().is_some_and(|last| last != "..") {
                    out.pop();
                } else if !absolute {
                    out.push("..".into());
                }
            }
            other => out.push(other.as_os_str().to_os_string()),
        }
    }
    let mut path = if absolute {
        PathBuf::from("/")
    } else {
        PathBuf::new()
    };
    path.extend(out);
    path
}

/// `path` written relative to `base`, with `..` for each level that has
/// to be climbed. Both are taken as literal component lists.
pub fn relative_to(path: &Path, base: &Path) -> Option<PathBuf> {
    let mut theirs = path.components().peekable();
    let mut ours = base.components().peekable();
    while theirs.peek().is_some() && theirs.peek() == ours.peek() {
        theirs.next();
        ours.next();
    }
    let mut out = PathBuf::new();
    for _ in ours {
        out.push("..");
    }
    out.extend(theirs);
    (!out.as_os_str().is_empty()).then_some(out)
}

fn target_for(src: &Path, dest: &Path, into_dir: bool) -> PathBuf {
    if into_dir {
        dest.join(src.file_name().unwrap_or_default())
    } else {
        dest.to_path_buf()
    }
}

/// Sources the mask leaves out never take part - mc copies "all the
/// files matching the source mask" and quietly passes over the rest.
fn filter_sources(sources: Vec<PathBuf>, rename: Option<&Rename>) -> Vec<PathBuf> {
    match rename {
        Some(rename) => sources
            .into_iter()
            .filter(|src| rename.accepts(src))
            .collect(),
        None => sources,
    }
}

/// Where one source lands once a target mask has had its say.
fn renamed_target(
    src: &Path,
    dest: &Path,
    multiple: bool,
    into_dir: bool,
    opts: TransferOpts,
    rename: Option<&Rename>,
) -> PathBuf {
    match rename.and_then(|rename| rename.name_for(src)) {
        Some(name) => dest.join(name),
        None => transfer_target(src, dest, multiple, into_dir, opts),
    }
}

/// Where one source lands, with mc's "dive into subdirs" taken into
/// account: turned off, a lone directory copied onto an existing
/// directory merges its *contents* into it instead of landing inside
/// it. Only meaningful for a single source - several sources have to
/// keep their names apart.
fn transfer_target(
    src: &Path,
    dest: &Path,
    multiple: bool,
    into_dir: bool,
    opts: TransferOpts,
) -> PathBuf {
    if !multiple && !opts.dive && into_dir && src.is_dir() {
        return dest.to_path_buf();
    }
    target_for(src, dest, into_dir)
}

/// The verify pass through providers: both files read back, compared
/// chunk for chunk, as the local one does.
fn verify_fs(
    src_fs: &dyn FsProvider,
    src: &Path,
    dst_fs: &dyn FsProvider,
    dst: &Path,
) -> io::Result<()> {
    let (mut a, mut b) = (src_fs.open_read(src)?, dst_fs.open_read(dst)?);
    let (mut left, mut right) = (vec![0u8; CHUNK], vec![0u8; CHUNK]);
    let fill = |r: &mut dyn Read, buf: &mut [u8]| -> io::Result<usize> {
        let mut have = 0;
        while have < buf.len() {
            match r.read(&mut buf[have..])? {
                0 => break,
                n => have += n,
            }
        }
        Ok(have)
    };
    loop {
        let n = fill(&mut *a, &mut left)?;
        let m = fill(&mut *b, &mut right)?;
        if n != m || left[..n] != right[..m] {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the copy does not read back the same as the source",
            ));
        }
        if n == 0 {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A test's answers, in the order the questions come: one list for
    /// both, each answer routed by [`answer`] to the question asked.
    #[derive(Debug, Clone, Copy)]
    enum Reply {
        Overwrite,
        UpdateAll,
        SizeDiffersAll,
        Append,
        Reget,
        Skip,
        Abort,
    }

    /// `reply` as the answer to "the target exists".
    fn exists(reply: Reply) -> ExistsReply {
        match reply {
            Reply::Overwrite => ExistsReply::Overwrite,
            Reply::UpdateAll => ExistsReply::UpdateAll,
            Reply::SizeDiffersAll => ExistsReply::SizeDiffersAll,
            Reply::Append => ExistsReply::Append,
            Reply::Reget => ExistsReply::Reget,
            Reply::Skip => ExistsReply::Skip,
            Reply::Abort => ExistsReply::Abort,
        }
    }

    /// `reply` as the answer to "this failed".
    fn error(reply: Reply) -> ErrorReply {
        match reply {
            Reply::Skip => ErrorReply::Skip,
            Reply::Abort => ErrorReply::Abort,
            other => panic!("{other:?} does not answer an error"),
        }
    }

    /// `reply` to the question `event` asked.
    fn answer(handle: &JobHandle, event: &JobEvent, reply: Reply) {
        handle.answer(match event {
            JobEvent::AskError { .. } => Answer::Error(error(reply)),
            _ => Answer::Exists(exists(reply)),
        });
    }
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    struct Outcome {
        files_done: u64,
        skipped: u64,
        aborted: bool,
        asks: Vec<String>,
    }

    /// Drive a job to completion, answering Ask* events from `replies`.
    fn run(handle: JobHandle, mut replies: Vec<Reply>) -> Outcome {
        let mut asks = Vec::new();
        loop {
            match handle.events.recv().expect("job died without Done") {
                JobEvent::AskOverwrite { path, .. } => {
                    asks.push(format!("overwrite:{}", path.display()));
                    handle.answer(Answer::Exists(exists(replies.remove(0))));
                }
                JobEvent::AskError { path, message } => {
                    asks.push(format!("error:{}:{message}", path.display()));
                    handle.answer(Answer::Error(error(replies.remove(0))));
                }
                JobEvent::Done {
                    files_done,
                    skipped,
                    aborted,
                } => {
                    return Outcome {
                        files_done,
                        skipped,
                        aborted,
                        asks,
                    };
                }
                _ => {}
            }
        }
    }

    /// Collect what a job moved, which is what the undo log is made of.
    fn run_moves(handle: JobHandle, mut replies: Vec<Reply>) -> (Outcome, Vec<(PathBuf, PathBuf)>) {
        let mut moved = Vec::new();
        loop {
            match handle.events.recv().expect("job died without Done") {
                JobEvent::Moved { from, to } => moved.push((from, to)),
                event @ (JobEvent::AskOverwrite { .. } | JobEvent::AskError { .. }) => {
                    answer(&handle, &event, replies.remove(0));
                }
                JobEvent::Done {
                    files_done,
                    skipped,
                    aborted,
                } => {
                    return (
                        Outcome {
                            files_done,
                            skipped,
                            aborted,
                            asks: Vec::new(),
                        },
                        moved,
                    );
                }
                _ => {}
            }
        }
    }

    /// A FIFO is recreated, not read: opening one for its "contents"
    /// blocks until a writer turns up, and nothing ever did, with the
    /// cancel flag unchecked all the while.
    /// A rewrite that did not finish - a zip whose central directory
    /// would not go on, a full disk - leaves the archive as it was and
    /// takes its temp away; one that did replaces it (PLAN11 D1.2).
    #[test]
    fn an_unfinished_archive_rewrite_keeps_the_original() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("box.zip");
        let temp = tmp.path().join(".box.zip.rcmd-1");
        fs::write(&archive, b"the original").unwrap();
        fs::write(&temp, b"no central directory").unwrap();
        let (a, t) = (archive.clone(), temp.clone());
        let out = run(
            spawn(move |ctx| {
                let failed = Err(io::Error::new(io::ErrorKind::StorageFull, "no room"));
                pack::put_in_place(ctx, Ok(failed), &t, &a).map(drop)
            }),
            vec![Reply::Skip],
        );
        assert_eq!(out.asks.len(), 1, "{:?}", out.asks);
        assert_eq!(fs::read(&archive).unwrap(), b"the original");
        assert!(!temp.exists());

        fs::write(&temp, b"finished").unwrap();
        let (a, t) = (archive.clone(), temp.clone());
        let out = run(
            spawn(move |ctx| pack::put_in_place(ctx, Ok(Ok(())), &t, &a).map(drop)),
            vec![],
        );
        assert!(out.asks.is_empty() && !out.aborted);
        assert_eq!(fs::read(&archive).unwrap(), b"finished");
        assert!(!temp.exists());
    }

    #[test]
    fn dropping_the_handle_stops_the_job() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir(&src).unwrap();
        for i in 0..2000 {
            fs::write(src.join(format!("f{i:04}")), b"x").unwrap();
        }
        let dst = tmp.path().join("dst");

        let mut handle = spawn_copy(vec![src], dst.clone(), TransferOpts::default(), None);
        let thread = handle.thread.take().unwrap();
        drop(handle); // the dialog went away with the copy still going
        thread.join().unwrap();
        let copied = fs::read_dir(&dst).map_or(0, std::iter::Iterator::count);
        assert!(copied < 2000, "the copy ran to the end unwatched");
    }

    #[test]
    fn a_fifo_in_a_copied_tree_is_recreated_not_read() {
        use std::os::unix::fs::FileTypeExt;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("a.txt"), b"a").unwrap();
        let fifo = src.join("pipe");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a NUL-terminated path
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o644) }, 0);
        let dst = tmp.path().join("dst");

        let handle = spawn_copy(vec![src], dst.clone(), TransferOpts::default(), None);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match handle.events.recv_timeout(left) {
                Ok(JobEvent::Done {
                    aborted, skipped, ..
                }) => {
                    assert!(!aborted);
                    assert_eq!(skipped, 0);
                    break;
                }
                Ok(JobEvent::AskError { message, .. }) => panic!("asked: {message}"),
                Ok(_) => {}
                Err(_) => {
                    handle.cancel();
                    panic!("the copy hung on the FIFO");
                }
            }
        }
        assert_eq!(fs::read(dst.join("a.txt")).unwrap(), b"a");
        let made = fs::symlink_metadata(dst.join("pipe")).unwrap();
        assert!(made.file_type().is_fifo(), "{:?}", made.file_type());
    }

    #[test]
    fn open_read_refuses_what_is_not_a_regular_file() {
        use crate::vfs::LocalFs;
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("pipe");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a NUL-terminated path
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o644) }, 0);
        let (tx, rx) = mpsc::channel();
        let path = fifo.clone();
        thread::spawn(move || {
            let _ = tx.send(LocalFs.open_read(&path).is_err());
        });
        let refused = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("open_read blocked on a FIFO");
        assert!(refused);
    }

    /// Overwrite a file with a hard link of itself and the truncating
    /// create empties both names at once: the source is gone before a
    /// byte of it is read. Names differ, so only the inode tells.
    #[test]
    fn copying_a_file_onto_its_own_hard_link_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.txt");
        fs::write(&a, b"precious").unwrap();
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();
        fs::hard_link(&a, out.join("a.txt")).unwrap();

        let res = run(
            spawn_copy(vec![a.clone()], out.clone(), TransferOpts::default(), None),
            vec![Reply::Skip],
        );
        assert_eq!(fs::read(&a).unwrap(), b"precious");
        assert!(
            res.asks.iter().any(|ask| ask.contains("same file")),
            "{:?}",
            res.asks
        );
    }

    /// ...and the same through a symlink standing where the copy lands.
    #[test]
    fn copying_a_file_onto_a_symlink_to_itself_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.txt");
        fs::write(&a, b"precious").unwrap();
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();
        std::os::unix::fs::symlink(&a, out.join("a.txt")).unwrap();

        let res = run(
            spawn_copy(vec![a.clone()], out.clone(), TransferOpts::default(), None),
            vec![Reply::Skip],
        );
        assert_eq!(fs::read(&a).unwrap(), b"precious");
        assert!(
            res.asks.iter().any(|ask| ask.contains("same file")),
            "{:?}",
            res.asks
        );
    }

    /// `link/inner` where `link` points at the source is inside the
    /// source: the copy would find its own output and recurse.
    #[test]
    fn copying_a_directory_into_itself_through_a_symlink_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path().join("d");
        fs::create_dir(&d).unwrap();
        fs::write(d.join("f.txt"), b"f").unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&d, &link).unwrap();

        let res = run(
            spawn_copy(
                vec![d.clone()],
                link.join("inner"),
                TransferOpts::default(),
                None,
            ),
            vec![Reply::Skip],
        );
        assert!(
            res.asks.iter().any(|ask| ask.contains("into itself")),
            "{:?}",
            res.asks
        );
        assert!(!d.join("inner").exists());

        let res = run(
            spawn_move(
                vec![d.clone()],
                link.join("inner"),
                TransferOpts::default(),
                None,
            ),
            vec![Reply::Skip],
        );
        assert!(
            res.asks.iter().any(|ask| ask.contains("into itself")),
            "{:?}",
            res.asks
        );
        assert!(d.join("f.txt").exists());
    }

    /// A move onto a hard link of itself: rename() of one inode onto
    /// itself succeeds and does nothing, which reported a move that
    /// never happened.
    #[test]
    fn moving_a_file_onto_its_own_hard_link_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.txt");
        fs::write(&a, b"precious").unwrap();
        let b = tmp.path().join("b.txt");
        fs::hard_link(&a, &b).unwrap();

        let res = run(
            spawn_move(vec![a.clone()], b.clone(), TransferOpts::default(), None),
            vec![Reply::Skip],
        );
        assert!(
            res.asks.iter().any(|ask| ask.contains("same file")),
            "{:?}",
            res.asks
        );
        assert_eq!(fs::read(&a).unwrap(), b"precious");
    }

    /// A copy that fails part way, answered Skip, used to leave its
    /// torso at the target - a file that looks copied and is not.
    /// `/proc/self/mem` opens as a regular file and fails on the first
    /// read, which is a mid-copy error without a broken disk.
    #[test]
    fn a_failed_copy_leaves_no_partial_file() {
        let src = PathBuf::from("/proc/self/mem");
        if !src.exists() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let res = run(
            spawn_copy(
                vec![src],
                tmp.path().to_path_buf(),
                TransferOpts::default(),
                None,
            ),
            vec![Reply::Skip],
        );
        assert_eq!(res.skipped, 1, "{:?}", res.asks);
        assert!(
            !tmp.path().join("mem").exists(),
            "the partial copy was left behind"
        );
    }

    /// An overwrite that fails part way must leave the file it was to
    /// replace as it was. Written in place, the target was truncated at
    /// the first byte - and since a failed copy removes what it wrote,
    /// the user was left with neither file.
    #[test]
    fn a_failed_overwrite_keeps_the_old_file() {
        let src = PathBuf::from("/proc/self/mem");
        if !src.exists() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let dst = tmp.path().join("mem");
        fs::write(&dst, b"precious").unwrap();
        let res = run(
            spawn_copy(
                vec![src],
                tmp.path().to_path_buf(),
                TransferOpts::default(),
                None,
            ),
            vec![Reply::Overwrite, Reply::Skip],
        );
        assert_eq!(res.skipped, 1, "{:?}", res.asks);
        assert_eq!(fs::read(&dst).unwrap(), b"precious");
        // and nothing half-written is lying next to it
        let names: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [std::ffi::OsString::from("mem")]);
    }

    /// A sparse file stays sparse: its holes were written out as zeros.
    #[test]
    fn a_sparse_file_stays_sparse() {
        use std::os::unix::fs::MetadataExt;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("sparse.img");
        let file = fs::File::create(&src).unwrap();
        file.set_len(64 << 20).unwrap();
        std::os::unix::fs::FileExt::write_all_at(&file, b"head", 0).unwrap();
        std::os::unix::fs::FileExt::write_all_at(&file, b"tail", (64 << 20) - 4).unwrap();
        drop(file);
        if fs::metadata(&src).unwrap().blocks() * 512 >= 1 << 20 {
            return; // this filesystem does not do holes
        }
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();
        let res = run(
            spawn_copy(
                vec![src.clone()],
                out.clone(),
                TransferOpts::default(),
                None,
            ),
            vec![],
        );
        assert!(!res.aborted);
        let copy = out.join("sparse.img");
        let meta = fs::metadata(&copy).unwrap();
        assert_eq!(meta.len(), 64 << 20);
        assert!(
            meta.blocks() * 512 < 1 << 20,
            "the copy took {} blocks",
            meta.blocks()
        );
        let data = fs::read(&copy).unwrap();
        assert_eq!(&data[..4], b"head");
        assert_eq!(&data[data.len() - 4..], b"tail");
    }

    /// /proc files say they are empty and are not: whatever fast path
    /// the copy takes, their contents must arrive.
    #[test]
    fn a_proc_file_is_copied_with_its_contents() {
        let src = PathBuf::from("/proc/self/status");
        if !src.exists() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let res = run(
            spawn_copy(
                vec![src],
                tmp.path().to_path_buf(),
                TransferOpts::default(),
                None,
            ),
            vec![],
        );
        assert!(!res.aborted);
        let copied = fs::read_to_string(tmp.path().join("status")).unwrap();
        assert!(copied.contains("Name:"), "{copied:?}");
    }

    /// A copy is staged under a hidden name beside its target, which
    /// was the name and some 16 bytes more: a name of 252 bytes - 84
    /// CJK characters - fits a directory, but its staging name did not,
    /// and the copy failed with ENAMETOOLONG (PLAN11 D1.11).
    #[test]
    fn a_long_name_copies() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, out) = (tmp.path().join("src"), tmp.path().join("out"));
        fs::create_dir(&src).unwrap();
        fs::create_dir(&out).unwrap();
        let names = ["日".repeat(84), format!("{}.txt", "a".repeat(251))];
        for name in &names {
            fs::write(src.join(name), b"long").unwrap();
        }
        let res = run(
            spawn_copy(
                names.iter().map(|n| src.join(n)).collect(),
                out.clone(),
                TransferOpts::default(),
                None,
            ),
            vec![Reply::Skip, Reply::Skip],
        );
        assert!(res.asks.is_empty(), "{:?}", res.asks);
        assert!(!res.aborted);
        for name in &names {
            assert_eq!(fs::read(out.join(name)).unwrap(), b"long", "{}", name.len());
        }
        assert_eq!(
            fs::read_dir(&out).unwrap().count(),
            2,
            "nothing staged is left"
        );
    }

    #[test]
    fn hidden_names_fit_the_directory() {
        use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
        let short = hidden_beside(Path::new("/d/notes.txt"), "7-0");
        assert_eq!(short, Path::new("/d/.notes.txt.rcmd-7-0"));
        let at_most = "x".repeat(NAME_MAX - ".".len() - ".rcmd-7-0".len());
        let fits = hidden_beside(&Path::new("/d").join(&at_most), "7-0");
        assert_eq!(fits.file_name().unwrap().len(), NAME_MAX);
        let over = hidden_beside(&Path::new("/d").join(format!("{at_most}y")), "7-0");
        assert_eq!(over, Path::new("/d/.rcmd-7-0"));
        // a name that is not UTF-8 is kept byte for byte, not as U+FFFD
        let raw = std::ffi::OsString::from_vec(b"caf\xe9".to_vec());
        let hidden = hidden_beside(&Path::new("/d").join(&raw), "1");
        assert_eq!(hidden.file_name().unwrap().as_bytes(), b".caf\xe9.rcmd-1");
    }

    /// Without Preserve a new file has the source's mode less the
    /// umask, as cp gives it: a script stays runnable and a private
    /// file stays private. An overwrite keeps the old file's mode and
    /// its group (PLAN11 D1.14).
    #[test]
    fn a_plain_copy_keeps_the_mode_less_the_umask() {
        use std::os::unix::fs::MetadataExt;
        let umask = fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| {
                let line = s.lines().find(|l| l.starts_with("Umask:"))?.to_string();
                u32::from_str_radix(line.trim_start_matches("Umask:").trim(), 8).ok()
            })
            .unwrap_or(0o022);
        let tmp = tempfile::tempdir().unwrap();
        let (src, out) = (tmp.path().join("src"), tmp.path().join("out"));
        fs::create_dir(&src).unwrap();
        fs::create_dir(&out).unwrap();
        for (name, mode) in [("run.sh", 0o755), ("secret", 0o600)] {
            fs::write(src.join(name), b"x").unwrap();
            fs::set_permissions(src.join(name), fs::Permissions::from_mode(mode)).unwrap();
        }
        let plain = TransferOpts {
            preserve: false,
            ..TransferOpts::default()
        };
        let res = run(
            spawn_copy(
                vec![src.join("run.sh"), src.join("secret")],
                out.clone(),
                plain,
                None,
            ),
            vec![],
        );
        assert!(!res.aborted);
        let mode = |p: &Path| fs::metadata(p).unwrap().mode() & 0o777;
        assert_eq!(mode(&out.join("run.sh")), 0o755 & !umask, "the script runs");
        assert_eq!(mode(&out.join("secret")), 0o600, "the secret stays private");

        // over a file already there: its mode and its group stay
        let target = out.join("run.sh");
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
        let mine = fs::metadata(&target).unwrap().gid();
        let other = {
            let mut groups = vec![0 as libc::gid_t; 64];
            // SAFETY: the buffer holds the 64 entries getgroups is told of
            let n = unsafe { libc::getgroups(64, groups.as_mut_ptr()) };
            groups.truncate(n.max(0) as usize);
            groups.into_iter().find(|g| *g != mine)
        };
        if let Some(group) = other {
            std::os::unix::fs::chown(&target, None, Some(group)).unwrap();
        }
        let res = run(
            spawn_copy(vec![src.join("run.sh")], out.clone(), plain, None),
            vec![Reply::Overwrite],
        );
        assert!(!res.aborted);
        assert_eq!(mode(&target), 0o640, "the target's mode stays");
        if let Some(group) = other {
            assert_eq!(fs::metadata(&target).unwrap().gid(), group, "and its group");
        }
    }

    /// Preserve keeps what mc keeps: a directory's own mode, the access
    /// time beside the modification time, and two names for one file
    /// staying one file in the copy.
    #[test]
    fn preserve_keeps_directory_modes_access_times_and_hard_links() {
        use std::os::unix::fs::MetadataExt;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("tree");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("a.txt"), b"one file").unwrap();
        fs::hard_link(src.join("a.txt"), src.join("b.txt")).unwrap();
        let then = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        fs::File::open(src.join("a.txt"))
            .unwrap()
            .set_times(fs::FileTimes::new().set_accessed(then).set_modified(then))
            .unwrap();
        fs::set_permissions(&src, fs::Permissions::from_mode(0o700)).unwrap();
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();

        let res = run(
            spawn_copy(vec![src], out.clone(), TransferOpts::default(), None),
            vec![],
        );
        assert!(!res.aborted);
        let copy = out.join("tree");
        assert_eq!(
            fs::metadata(&copy).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let (a, b) = (
            fs::metadata(copy.join("a.txt")).unwrap(),
            fs::metadata(copy.join("b.txt")).unwrap(),
        );
        assert_eq!(a.ino(), b.ino(), "the two names are one file again");
        assert_eq!(a.accessed().unwrap(), then);
        assert_eq!(a.modified().unwrap(), then);
    }

    /// A setuid file copied with Preserve by someone who cannot give
    /// the copy away comes out theirs, and so not setuid: the bit was
    /// the owner's to grant, as cp -p has it. It was carried over, and
    /// a root copy whose chown failed (an NFS root squash) was a root
    /// setuid file. Any setuid program on the system will do as the
    /// source; there is none to make as an ordinary user.
    #[test]
    fn preserve_leaves_setuid_off_a_copy_it_could_not_give_away() {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions and cannot fail
        let euid = unsafe { libc::geteuid() };
        let Some(src) = ["/usr/bin/sudo", "/usr/bin/passwd", "/bin/su", "/usr/bin/su"]
            .into_iter()
            // the program, not a link to it: alternatives make sudo one
            .filter_map(|p| fs::canonicalize(p).ok())
            .find(|p| {
                fs::metadata(p).is_ok_and(|m| m.mode() & 0o4000 != 0 && m.uid() != euid)
                    && fs::File::open(p).is_ok()
            })
        else {
            eprintln!("skipping: no readable setuid program owned by another user");
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let opts = TransferOpts {
            preserve: true,
            ..TransferOpts::default()
        };
        let res = run(
            spawn_copy(vec![src.clone()], tmp.path().to_path_buf(), opts, None),
            vec![],
        );
        assert!(!res.aborted, "{:?}", res.asks);
        let copy = fs::metadata(tmp.path().join(src.file_name().unwrap())).unwrap();
        assert_eq!(copy.uid(), euid);
        assert_eq!(
            copy.mode() & 0o4000,
            0,
            "the copy is setuid: {:o}",
            copy.mode()
        );
        // the rest of the mode came along
        let want = fs::metadata(&src).unwrap().mode() & 0o777;
        assert_eq!(copy.mode() & 0o777, want);
    }

    /// ...and extended attributes, which is where ACLs live.
    #[test]
    fn preserve_keeps_extended_attributes() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("tagged.txt");
        fs::write(&src, b"x").unwrap();
        let name = c"user.rcmd-test";
        use std::os::fd::AsRawFd;
        let file = fs::File::open(&src).unwrap();
        if !crate::attrs::set_value(file.as_raw_fd(), name, b"kept") {
            return; // this filesystem takes no user attributes
        }
        drop(file);
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();
        let res = run(
            spawn_copy(vec![src], out.clone(), TransferOpts::default(), None),
            vec![],
        );
        assert!(!res.aborted);
        let copy =
            std::ffi::CString::new(out.join("tagged.txt").as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(
            crate::attrs::value(&copy, name).as_deref(),
            Some(&b"kept"[..]),
            "the attribute did not come along"
        );
    }

    /// A copy that cannot fit says so before it writes a byte, rather
    /// than filling the disk and failing on whichever file it reached.
    #[test]
    fn a_copy_that_will_not_fit_asks_first() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("big.bin");
        fs::write(&src, vec![0u8; 4096]).unwrap();
        let out = tmp.path().join("small-disk");
        fs::create_dir(&out).unwrap();
        FAKE_FREE.lock().unwrap().insert(out.clone(), 100);
        let res = run(
            spawn_copy(
                vec![src.clone()],
                out.clone(),
                TransferOpts::default(),
                None,
            ),
            vec![Reply::Abort],
        );
        assert!(res.aborted);
        assert!(
            res.asks.iter().any(|ask| ask.contains("not enough space")),
            "{:?}",
            res.asks
        );
        assert!(!out.join("big.bin").exists(), "nothing was written");
        // Skip is "copy anyway"
        let res = run(
            spawn_copy(vec![src], out.clone(), TransferOpts::default(), None),
            vec![Reply::Skip],
        );
        assert!(!res.aborted);
        assert!(out.join("big.bin").exists());
    }

    /// A copy through providers - to a server, from one - answers the
    /// form as a local copy does: Preserve off leaves the time alone, a
    /// target mask renames. It used to ignore every switch.
    #[test]
    fn a_provider_transfer_honours_the_form() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("notes.txt");
        fs::write(&src, b"x").unwrap();
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        fs::File::open(&src)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(old))
            .unwrap();
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();
        // two providers, so the copy is the one a remote transfer takes
        let (from, to): (Arc<dyn FsProvider>, Arc<dyn FsProvider>) =
            (Arc::new(crate::vfs::LocalFs), Arc::new(crate::vfs::LocalFs));
        let opts = TransferOpts {
            preserve: false,
            verify: true,
            ..TransferOpts::default()
        };
        let rename = Rename::new(Mask::new("*.txt"), Some("*.bak".into()));
        let res = run(
            spawn_transfer(from, vec![src], to, out.clone(), Carry::Copy, opts, rename),
            vec![],
        );
        assert!(!res.aborted, "{:?}", res.asks);
        let copy = out.join("notes.bak");
        assert!(copy.exists(), "the mask renamed it");
        assert_ne!(
            fs::metadata(&copy).unwrap().modified().unwrap(),
            old,
            "preserve was off"
        );
    }

    /// A skip says what and why, for the report a finished job keeps.
    #[test]
    fn a_sync_plan_copies_both_ways_and_deletes_into_the_trash() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        fs::create_dir_all(a.join("sub")).unwrap();
        fs::create_dir_all(b.join("sub")).unwrap();
        fs::write(a.join("sub/new.txt"), "from a").unwrap();
        fs::write(a.join("sub/both.txt"), "a wins").unwrap();
        fs::write(b.join("sub/both.txt"), "b loses").unwrap();
        fs::create_dir_all(b.join("only_b/x")).unwrap();
        fs::write(b.join("only_b/x/y"), "y").unwrap();
        let local: Arc<dyn FsProvider> = Arc::new(crate::vfs::LocalFs);
        let handle = spawn_sync(
            (local.clone(), a.clone()),
            (local, b.clone()),
            vec![
                (PathBuf::from("sub/new.txt"), SyncStep::ToRight),
                (PathBuf::from("sub/both.txt"), SyncStep::ToRight),
                (PathBuf::from("only_b"), SyncStep::ToLeft),
            ],
        );
        let outcome = run(handle, vec![]);
        assert!(!outcome.aborted, "{:?}", outcome.asks);
        assert_eq!(fs::read_to_string(b.join("sub/new.txt")).unwrap(), "from a");
        assert_eq!(
            fs::read_to_string(b.join("sub/both.txt")).unwrap(),
            "a wins"
        );
        assert_eq!(fs::read_to_string(a.join("only_b/x/y")).unwrap(), "y");
        assert!(
            outcome.asks.is_empty(),
            "a sync does not ask: {:?}",
            outcome.asks
        );
    }

    #[test]
    fn a_held_job_waits_and_a_paused_one_stops() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        fs::write(&src, "a").unwrap();
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();
        hold_new_jobs(true);
        let handle = spawn_copy(vec![src], out.clone(), TransferOpts::default(), None);
        hold_new_jobs(false);
        assert!(handle.is_held());
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!out.join("a.txt").exists(), "held: nothing begun");

        // released but paused: it stops at its first look
        handle.set_paused(true);
        handle.release();
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!out.join("a.txt").exists(), "paused: nothing written");

        handle.set_paused(false);
        let outcome = run(handle, vec![]);
        assert!(!outcome.aborted);
        assert!(out.join("a.txt").exists());

        // a job started afterwards is not held
        let later = spawn_delete(vec![out.join("a.txt")], true);
        assert!(!later.is_held());
        run(later, vec![]);
    }

    #[test]
    fn restore_puts_back_and_asks_before_overwriting() {
        use crate::trashcan::{TrashDir, TrashFs};
        let tmp = tempfile::tempdir().unwrap();
        let trash = tmp.path().join("Trash");
        fs::create_dir_all(trash.join("files")).unwrap();
        fs::create_dir_all(trash.join("info")).unwrap();
        let home = tmp.path().join("home");
        fs::create_dir(&home).unwrap();
        for name in ["a.txt", "b.txt"] {
            fs::write(trash.join("files").join(name), name).unwrap();
            fs::write(
                trash.join("info").join(format!("{name}.trashinfo")),
                format!(
                    "[Trash Info]\nPath={}\nDeletionDate=2026-09-18T12:00:00\n",
                    home.join(name).display()
                ),
            )
            .unwrap();
        }
        // b.txt has a new file where it used to be
        fs::write(home.join("b.txt"), "new").unwrap();
        let fs_ = Arc::new(TrashFs::with_dirs(vec![TrashDir {
            path: trash.clone(),
            top: None,
        }]));
        let handle = spawn_restore(fs_, vec![home.join("a.txt"), home.join("b.txt")], true);
        let mut restored = Vec::new();
        let mut asks = 0;
        loop {
            match handle.events.recv().unwrap() {
                JobEvent::Restored { path } => restored.push(path),
                JobEvent::AskError { .. } => {
                    asks += 1;
                    handle.answer(Answer::Error(ErrorReply::Skip));
                }
                JobEvent::Done { files_done, .. } => {
                    assert_eq!(files_done, 1);
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(restored, [home.join("a.txt")]);
        assert_eq!(fs::read_to_string(home.join("a.txt")).unwrap(), "a.txt");
        assert_eq!(asks, 1, "the occupied name was asked about");
        assert_eq!(fs::read_to_string(home.join("b.txt")).unwrap(), "new");
        assert!(
            trash.join("files/b.txt").exists(),
            "and b.txt is still in the trash"
        );
    }

    #[test]
    fn every_skip_is_reported_with_its_reason() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        fs::write(&src, b"new").unwrap();
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();
        fs::write(out.join("a.txt"), b"old").unwrap();
        let handle = spawn_copy(vec![src], out.clone(), TransferOpts::default(), None);
        let mut report = Vec::new();
        loop {
            match handle.events.recv().unwrap() {
                JobEvent::AskOverwrite { .. } => handle.answer(Answer::Exists(ExistsReply::Skip)),
                JobEvent::Skipped { path, reason } => report.push((path, reason)),
                JobEvent::Done { .. } => break,
                _ => {}
            }
        }
        assert_eq!(
            report,
            [(
                out.join("a.txt"),
                "already there, not overwritten".to_string()
            )]
        );
    }

    fn providers() -> (Arc<dyn FsProvider>, Arc<dyn FsProvider>) {
        (Arc::new(crate::vfs::LocalFs), Arc::new(crate::vfs::LocalFs))
    }

    /// Reget through a provider: the head already there stays, the rest
    /// is fetched from where it ends - an interrupted download finished
    /// rather than started over. It was a local copy's answer only.
    #[test]
    fn a_provider_copy_resumes() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("big.bin");
        let body: Vec<u8> = (0..300_000u32).map(|n| n as u8).collect();
        fs::write(&src, &body).unwrap();
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();
        fs::write(out.join("big.bin"), &body[..100_000]).unwrap();
        let (from, to) = providers();
        let handle = spawn_transfer(
            from,
            vec![src],
            to,
            out.clone(),
            Carry::Copy,
            TransferOpts::default(),
            None,
        );
        let mut offered = false;
        loop {
            match handle.events.recv().unwrap() {
                JobEvent::AskOverwrite { can_append, .. } => {
                    offered = can_append;
                    handle.answer(Answer::Exists(ExistsReply::Reget));
                }
                JobEvent::Done { aborted, .. } => {
                    assert!(!aborted);
                    break;
                }
                _ => {}
            }
        }
        assert!(offered, "Reget was not offered");
        assert_eq!(fs::read(out.join("big.bin")).unwrap(), body);
    }

    /// A destination whose rename is picky, as servers' are: some will
    /// not rename over a name that is taken, some will not rename at all.
    struct PickyRename {
        refuses: fn(&Path, &Path) -> bool,
    }

    impl FsProvider for PickyRename {
        fn read_dir(&self, dir: &Path) -> io::Result<Vec<crate::entry::Entry>> {
            crate::vfs::LocalFs.read_dir(dir)
        }
        fn stat(&self, path: &Path) -> io::Result<crate::entry::Entry> {
            crate::vfs::LocalFs.stat(path)
        }
        fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
            crate::vfs::LocalFs.open_read(path)
        }
        fn writer(&self) -> Option<&dyn crate::vfs::FsWrite> {
            Some(self)
        }
    }

    impl crate::vfs::FsWrite for PickyRename {
        fn mkdir(&self, dir: &Path) -> io::Result<()> {
            fs::create_dir(dir)
        }
        fn remove_file(&self, path: &Path) -> io::Result<()> {
            fs::remove_file(path)
        }
        fn remove_dir(&self, dir: &Path) -> io::Result<()> {
            fs::remove_dir(dir)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            match (self.refuses)(from, to) {
                true => Err(io::Error::new(io::ErrorKind::PermissionDenied, "550 no")),
                false => fs::rename(from, to),
            }
        }
        fn open_write(&self, path: &Path) -> io::Result<Box<dyn Write + Send>> {
            Ok(Box::new(fs::File::create(path)?))
        }
        fn set_mode(&self, _: &Path, _: u32) -> io::Result<()> {
            Ok(())
        }
        fn set_owner(&self, _: &Path, _: Option<u32>, _: Option<u32>) -> io::Result<()> {
            Ok(())
        }
        fn set_mtime(&self, _: &Path, _: SystemTime) -> io::Result<()> {
            Ok(())
        }
        fn symlink(&self, _: &Path, _: &Path) -> io::Result<()> {
            Ok(())
        }
    }

    /// Overwrite `target` with "new" through a destination with this
    /// rename, answering Overwrite and then Skip to any error.
    fn overwrite_through(refuses: fn(&Path, &Path) -> bool) -> (tempfile::TempDir, Outcome) {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let out = tmp.path().join("out");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&out).unwrap();
        fs::write(src.join("target"), b"new").unwrap();
        fs::write(out.join("target"), b"old").unwrap();
        let res = run(
            spawn_transfer(
                Arc::new(crate::vfs::LocalFs),
                vec![src.join("target")],
                Arc::new(PickyRename { refuses }),
                out,
                Carry::Copy,
                TransferOpts::default(),
                None,
            ),
            vec![Reply::Overwrite, Reply::Skip],
        );
        (tmp, res)
    }

    /// A destination whose stat fails for a reason other than "not
    /// there" - a dropped link, a refusal - is asked about as an error,
    /// not taken for a free name and overwritten unasked; one that says
    /// NotFound is free (PLAN11 D1.4).
    #[test]
    fn a_failed_stat_is_not_a_free_name() {
        struct StatFails(io::ErrorKind);
        impl FsProvider for StatFails {
            fn read_dir(&self, dir: &Path) -> io::Result<Vec<crate::entry::Entry>> {
                crate::vfs::LocalFs.read_dir(dir)
            }
            fn stat(&self, path: &Path) -> io::Result<crate::entry::Entry> {
                match path.file_name().is_some_and(|n| n == "target") {
                    true => Err(io::Error::new(self.0, "the link went quiet")),
                    false => crate::vfs::LocalFs.stat(path),
                }
            }
            fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
                crate::vfs::LocalFs.open_read(path)
            }
            fn writer(&self) -> Option<&dyn crate::vfs::FsWrite> {
                crate::vfs::LocalFs.writer()
            }
        }
        let copy = |kind: io::ErrorKind, replies: Vec<Reply>| {
            let tmp = tempfile::tempdir().unwrap();
            let (src, out) = (tmp.path().join("src"), tmp.path().join("out"));
            fs::create_dir_all(&src).unwrap();
            fs::create_dir_all(&out).unwrap();
            fs::write(src.join("target"), b"new").unwrap();
            fs::write(out.join("target"), b"old").unwrap();
            let res = run(
                spawn_transfer(
                    Arc::new(crate::vfs::LocalFs),
                    vec![src.join("target")],
                    Arc::new(StatFails(kind)),
                    out.clone(),
                    Carry::Copy,
                    TransferOpts::default(),
                    None,
                ),
                replies,
            );
            (fs::read(out.join("target")).unwrap(), res)
        };
        let (left, res) = copy(io::ErrorKind::ConnectionReset, vec![Reply::Skip]);
        assert_eq!(left, b"old", "overwritten unasked: {:?}", res.asks);
        assert!(
            res.asks
                .iter()
                .any(|a| a.starts_with("error:") && a.contains("quiet")),
            "{:?}",
            res.asks
        );
        assert_eq!(res.skipped, 1);
        // NotFound is the one answer that means the name is free
        let (left, res) = copy(io::ErrorKind::NotFound, vec![]);
        assert_eq!(left, b"new", "{:?}", res.asks);
    }

    /// A staged overwrite puts the new file in place without ever
    /// leaving neither: a server that will not rename over a taken
    /// name gets the old one moved aside first, and one that will not
    /// rename at all keeps the old file (PLAN11 D1.3).
    #[test]
    fn a_provider_overwrite_never_loses_both_files() {
        // renames onto a free name only
        let (tmp, res) = overwrite_through(|_, to| to.exists());
        let out = tmp.path().join("out");
        assert!(!res.aborted && res.skipped == 0, "{:?}", res.asks);
        assert_eq!(fs::read(out.join("target")).unwrap(), b"new");
        assert_eq!(
            fs::read_dir(&out).unwrap().count(),
            1,
            "something left beside it"
        );

        // no renames at all: the copy fails, the old file stays
        let (tmp, res) = overwrite_through(|_, _| true);
        let out = tmp.path().join("out");
        assert_eq!(res.skipped, 1, "{:?}", res.asks);
        assert_eq!(fs::read(out.join("target")).unwrap(), b"old");
        assert_eq!(
            fs::read_dir(&out).unwrap().count(),
            1,
            "something left beside it"
        );

        // the staged file will not go in even onto a free name, but the
        // old one moves aside: it comes back
        let (tmp, res) = overwrite_through(|from, _| {
            from.file_name().unwrap().to_string_lossy()
                == format!(".target.rcmd-{}", std::process::id())
        });
        let out = tmp.path().join("out");
        assert_eq!(res.skipped, 1, "{:?}", res.asks);
        assert_eq!(fs::read(out.join("target")).unwrap(), b"old");
        assert_eq!(
            fs::read_dir(&out).unwrap().count(),
            1,
            "something left beside it"
        );
    }

    /// ...and a provider overwrite that fails keeps the old file, as a
    /// local one does now.
    #[test]
    fn a_failed_provider_overwrite_keeps_the_old_file() {
        let src = PathBuf::from("/proc/self/mem");
        if !src.exists() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("mem"), b"precious").unwrap();
        let (from, to) = providers();
        let res = run(
            spawn_transfer(
                from,
                vec![src],
                to,
                tmp.path().to_path_buf(),
                Carry::Copy,
                TransferOpts::default(),
                None,
            ),
            vec![Reply::Overwrite, Reply::Skip],
        );
        assert_eq!(res.skipped, 1, "{:?}", res.asks);
        assert_eq!(fs::read(tmp.path().join("mem")).unwrap(), b"precious");
        assert_eq!(
            fs::read_dir(tmp.path()).unwrap().count(),
            1,
            "no staging file left"
        );
    }

    /// Two names for one file, moved to another filesystem: the first
    /// was copied and unlinked, which left the second with one link, so
    /// it was taken for a file of its own and copied again - two files
    /// where there had been one. The second name is a second name for
    /// the copy, as it was for the source (PLAN11 D1.16).
    #[test]
    fn a_move_across_devices_keeps_hard_links() {
        use std::os::unix::fs::MetadataExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("a"), b"one file").unwrap();
        fs::hard_link(src.join("a"), src.join("b")).unwrap();
        fs::write(src.join("c"), b"another").unwrap();
        let dst = tmp.path().join("dst");
        fs::create_dir(&dst).unwrap();
        let (from, to) = (src.clone(), dst.clone());
        // each name its own item, as when both are marked
        let out = run(
            spawn(move |ctx| {
                for name in ["a", "b", "c"] {
                    move_across(ctx, &from.join(name), &to.join(name))?;
                }
                Ok(())
            }),
            vec![],
        );
        assert!(!out.aborted);
        let ino = |name: &str| fs::metadata(dst.join(name)).unwrap().ino();
        assert_eq!(ino("a"), ino("b"), "the second name was copied again");
        assert_ne!(ino("a"), ino("c"));
        assert_eq!(fs::metadata(dst.join("a")).unwrap().nlink(), 2);
        assert_eq!(fs::read(dst.join("b")).unwrap(), b"one file");
        assert_eq!(fs::read_dir(&src).unwrap().count(), 0);
    }

    /// The cross-device fallback copies and then deletes. Whatever the
    /// copy skipped - an overwrite answered Skip, an error answered
    /// Skip - never arrived, so it must not be deleted from the source.
    #[test]
    fn a_move_across_devices_keeps_what_it_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("a.txt"), b"a").unwrap();
        fs::write(src.join("b.txt"), b"new-b").unwrap();
        fs::write(src.join("sub/c.txt"), b"c").unwrap();
        let dst = tmp.path().join("dst");
        fs::create_dir(&dst).unwrap();
        fs::write(dst.join("b.txt"), b"old-b").unwrap();

        let (from, to) = (src.clone(), dst.clone());
        let out = run(
            spawn(move |ctx| move_across(ctx, &from, &to)),
            vec![Reply::Skip],
        );
        assert!(!out.aborted);
        assert_eq!(out.skipped, 1);
        // what arrived left the source
        assert_eq!(fs::read(dst.join("a.txt")).unwrap(), b"a");
        assert_eq!(fs::read(dst.join("sub/c.txt")).unwrap(), b"c");
        assert!(!src.join("a.txt").exists());
        assert!(!src.join("sub").exists());
        // what was skipped is still where it was, and so is its directory
        assert_eq!(fs::read(src.join("b.txt")).unwrap(), b"new-b");
        assert_eq!(fs::read(dst.join("b.txt")).unwrap(), b"old-b");
    }

    /// Skip on a copy error is the same story: the file never arrived.
    #[test]
    fn a_move_across_devices_keeps_a_file_it_could_not_read() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("ok.txt"), b"ok").unwrap();
        let locked = src.join("locked.txt");
        fs::write(&locked, b"secret").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::File::open(&locked).is_ok() {
            return; // running as root: nothing is unreadable
        }
        let dst = tmp.path().join("dst");

        let (from, to) = (src.clone(), dst.clone());
        let out = run(
            spawn(move |ctx| move_across(ctx, &from, &to)),
            vec![Reply::Skip],
        );
        assert!(!out.aborted);
        assert!(!src.join("ok.txt").exists());
        assert_eq!(fs::read(dst.join("ok.txt")).unwrap(), b"ok");
        assert!(locked.exists(), "the unreadable file was deleted");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o644)).unwrap();
    }

    #[test]
    fn a_move_reports_what_it_moved_and_the_undo_puts_it_back() {
        let tmp = tempfile::tempdir().unwrap();
        let from = tmp.path().join("from");
        let to = tmp.path().join("to");
        fs::create_dir_all(from.join("tree/deep")).unwrap();
        fs::create_dir(&to).unwrap();
        fs::write(from.join("one.txt"), b"first").unwrap();
        fs::write(from.join("tree/deep/two.txt"), b"second").unwrap();

        let sources = vec![from.join("one.txt"), from.join("tree")];
        let (out, moved) = run_moves(
            spawn_move(sources, to.clone(), TransferOpts::default(), None),
            vec![],
        );
        assert!(!out.aborted && out.skipped == 0);
        assert_eq!(moved.len(), 2, "one pair per item moved: {moved:?}");
        assert!(to.join("one.txt").exists() && to.join("tree/deep/two.txt").exists());

        let (undone, _) = run_moves(spawn_undo_move(moved), vec![]);
        assert_eq!(undone.skipped, 0);
        assert!(from.join("one.txt").exists(), "the file came back");
        assert_eq!(
            fs::read_to_string(from.join("tree/deep/two.txt")).unwrap(),
            "second",
            "and so did the tree, with what was in it"
        );
        assert!(!to.join("one.txt").exists());
    }

    #[test]
    fn a_move_onto_a_taken_name_is_not_offered_as_undoable() {
        let tmp = tempfile::tempdir().unwrap();
        let to = tmp.path().join("to");
        fs::create_dir(&to).unwrap();
        fs::write(tmp.path().join("one.txt"), b"new").unwrap();
        fs::write(to.join("one.txt"), b"old").unwrap();

        // answer the overwrite prompt with yes: the move happens, but
        // putting the source back would not bring back what it landed on
        let (out, moved) = run_moves(
            spawn_move(
                vec![tmp.path().join("one.txt")],
                to.clone(),
                TransferOpts::default(),
                None,
            ),
            vec![Reply::Overwrite],
        );
        assert_eq!(out.files_done, 1);
        assert!(moved.is_empty(), "{moved:?}");
    }

    #[test]
    fn an_undo_leaves_a_name_that_was_taken_again_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let to = tmp.path().join("to");
        fs::create_dir(&to).unwrap();
        fs::write(tmp.path().join("one.txt"), b"moved").unwrap();
        let (_, moved) = run_moves(
            spawn_move(
                vec![tmp.path().join("one.txt")],
                to.clone(),
                TransferOpts::default(),
                None,
            ),
            vec![],
        );
        assert_eq!(moved.len(), 1);
        // something else is standing where it came from now
        fs::write(tmp.path().join("one.txt"), b"someone else").unwrap();

        let (undone, _) = run_moves(spawn_undo_move(moved), vec![]);
        assert_eq!(undone.skipped, 1);
        assert_eq!(
            fs::read_to_string(tmp.path().join("one.txt")).unwrap(),
            "someone else",
            "the undo did not overwrite it"
        );
        assert!(to.join("one.txt").exists(), "and left the moved copy alone");
    }

    #[test]
    fn copy_recursive_tree_with_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("tree");
        fs::create_dir_all(src.join("nested")).unwrap();
        fs::write(src.join("a.txt"), b"hello").unwrap();
        fs::write(src.join("nested/b.txt"), b"world").unwrap();
        std::os::unix::fs::symlink("a.txt", src.join("link")).unwrap();
        let dst = tmp.path().join("dst");
        fs::create_dir(&dst).unwrap();

        let out = run(
            spawn_copy(
                vec![src.clone()],
                dst.clone(),
                TransferOpts::default(),
                None,
            ),
            vec![],
        );

        assert!(!out.aborted);
        assert!(out.asks.is_empty());
        assert_eq!(out.files_done, 3);
        assert_eq!(fs::read(dst.join("tree/a.txt")).unwrap(), b"hello");
        assert_eq!(fs::read(dst.join("tree/nested/b.txt")).unwrap(), b"world");
        assert_eq!(
            fs::read_link(dst.join("tree/link")).unwrap(),
            PathBuf::from("a.txt")
        );
    }

    #[test]
    fn stable_symlinks_keep_pointing_at_the_same_file() {
        // /src/link -> ../target/file, copied to /out/deeper/link
        let target = stable_link_target(
            Path::new("../target/file"),
            Path::new("/src/link"),
            Path::new("/out/deeper/link"),
            None,
        );
        assert_eq!(target, Path::new("../../target/file"));

        // an absolute link already points where it points
        assert_eq!(
            stable_link_target(
                Path::new("/etc/hosts"),
                Path::new("/a/l"),
                Path::new("/b/l"),
                None
            ),
            Path::new("/etc/hosts")
        );

        // a link that does not move keeps its own value
        assert_eq!(
            stable_link_target(
                Path::new("sibling"),
                Path::new("/a/l"),
                Path::new("/a/l2"),
                None
            ),
            Path::new("sibling")
        );

        // ...and neither is a link that points inside the tree being
        // copied: rewriting it would tie the copy to the original
        assert_eq!(
            stable_link_target(
                Path::new("../a.txt"),
                Path::new("/tree/nested/link"),
                Path::new("/out/tree/nested/link"),
                Some(Path::new("/tree")),
            ),
            Path::new("../a.txt")
        );
    }

    #[test]
    fn a_copied_relative_link_still_resolves() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        let out_dir = tmp.path().join("out/deeper");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();
        fs::write(tmp.path().join("data.txt"), b"payload").unwrap();
        std::os::unix::fs::symlink("../data.txt", src_dir.join("link")).unwrap();

        let out = run(
            spawn_copy(
                vec![src_dir.join("link")],
                out_dir.clone(),
                TransferOpts::default(),
                None,
            ),
            vec![],
        );
        assert_eq!(out.files_done, 1);
        // it is still a link, and it still reads the same bytes
        let copied = out_dir.join("link");
        assert!(copied.symlink_metadata().unwrap().is_symlink());
        assert_eq!(fs::read(&copied).unwrap(), b"payload");

        // ...which it would not without the rewrite
        let plain = TransferOpts {
            stable_symlinks: false,
            ..TransferOpts::default()
        };
        let out_dir2 = tmp.path().join("out2");
        fs::create_dir_all(&out_dir2).unwrap();
        run(
            spawn_copy(vec![src_dir.join("link")], out_dir2.clone(), plain, None),
            vec![],
        );
        assert_eq!(
            fs::read_link(out_dir2.join("link")).unwrap(),
            Path::new("../data.txt")
        );
    }

    #[test]
    fn follow_links_copies_the_content_instead_of_the_link() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("data.txt"), b"payload").unwrap();
        std::os::unix::fs::symlink("data.txt", tmp.path().join("link")).unwrap();
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();

        let opts = TransferOpts {
            follow_links: true,
            ..TransferOpts::default()
        };
        run(
            spawn_copy(vec![tmp.path().join("link")], out.clone(), opts, None),
            vec![],
        );
        let copied = out.join("link");
        assert!(
            !copied.symlink_metadata().unwrap().is_symlink(),
            "a real file now"
        );
        assert_eq!(fs::read(&copied).unwrap(), b"payload");
    }

    #[test]
    fn preserve_off_leaves_the_targets_own_times() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("f.txt");
        fs::write(&src, b"x").unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        set_mtime(&src, old);
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();

        let opts = TransferOpts {
            preserve: false,
            ..TransferOpts::default()
        };
        run(
            spawn_copy(vec![src.clone()], out.clone(), opts, None),
            vec![],
        );
        let copied = fs::metadata(out.join("f.txt")).unwrap().modified().unwrap();
        assert!(copied > old, "the copy is new, not as old as the source");

        // ...and on, the source's time comes along
        let out2 = tmp.path().join("out2");
        fs::create_dir(&out2).unwrap();
        run(
            spawn_copy(vec![src], out2.clone(), TransferOpts::default(), None),
            vec![],
        );
        assert_eq!(
            fs::metadata(out2.join("f.txt"))
                .unwrap()
                .modified()
                .unwrap(),
            old
        );
    }

    /// MC's "dive into subdirs": off, a directory copied onto an
    /// existing one of its own name merges into it.
    #[test]
    fn dive_decides_whether_a_directory_lands_inside_or_merges() {
        let make = |root: &Path| {
            let foo = root.join("foo");
            fs::create_dir_all(&foo).unwrap();
            fs::write(foo.join("bar"), b"x").unwrap();
            let bla_foo = root.join("bla/foo");
            fs::create_dir_all(&bla_foo).unwrap();
            (foo, bla_foo)
        };

        let on = tempfile::tempdir().unwrap();
        let (foo, bla_foo) = make(on.path());
        run(
            spawn_copy(vec![foo], bla_foo.clone(), TransferOpts::default(), None),
            vec![],
        );
        assert!(bla_foo.join("foo/bar").is_file(), "dive on: inside it");

        let off = tempfile::tempdir().unwrap();
        let (foo, bla_foo) = make(off.path());
        let opts = TransferOpts {
            dive: false,
            ..TransferOpts::default()
        };
        run(spawn_copy(vec![foo], bla_foo.clone(), opts, None), vec![]);
        assert!(bla_foo.join("bar").is_file(), "dive off: merged in");
        assert!(!bla_foo.join("foo").exists());
    }

    /// The per-file bar needs the file's own numbers, not just the
    /// running total.
    #[test]
    fn progress_reports_the_file_in_hand() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("big.bin");
        fs::write(&src, vec![7u8; CHUNK * 3 + 11]).unwrap();
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();

        let handle = spawn_copy(vec![src], out, TransferOpts::default(), None);
        let (mut seen_total, mut seen_partial) = (0u64, false);
        loop {
            match handle.events.recv().unwrap() {
                JobEvent::Progress {
                    file_done,
                    file_total,
                    ..
                } => {
                    seen_total = seen_total.max(file_total);
                    if file_done > 0 && file_done < file_total {
                        seen_partial = true;
                    }
                }
                JobEvent::Done { .. } => break,
                _ => {}
            }
        }
        assert_eq!(seen_total, (CHUNK * 3 + 11) as u64);
        assert!(seen_partial, "the bar needs something between 0 and done");
    }

    #[test]
    fn a_recursive_chmod_reaches_the_whole_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("tree");
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("sub/file.txt"), b"x").unwrap();

        let out = run(
            spawn_attrs(
                vec![dir.clone()],
                Attrs {
                    mode: Some(0o755),
                    ..Attrs::default()
                },
                true,
            ),
            vec![],
        );
        assert_eq!(
            out.files_done, 3,
            "the directory, the subdirectory, the file"
        );
        for path in [dir.clone(), dir.join("sub"), dir.join("sub/file.txt")] {
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755, "{}", path.display());
        }
    }

    /// The order matters: a directory whose execute bit is going away
    /// has to be walked *before* it loses it, or everything under it is
    /// silently missed.
    #[test]
    fn a_directory_is_changed_after_what_is_inside_it() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("tree");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("file.txt"), b"x").unwrap();

        let out = run(
            spawn_attrs(
                vec![dir.clone()],
                Attrs {
                    mode: Some(0o600), // no execute: unreadable as a directory
                    ..Attrs::default()
                },
                true,
            ),
            vec![],
        );
        assert_eq!(
            out.files_done, 2,
            "the file was reached before the door shut"
        );
        // the directory has no execute bit now, so nothing inside it can
        // even be looked at until it is given one back - which is the
        // whole reason the walk has to happen before the change
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let file = fs::metadata(dir.join("file.txt")).unwrap();
        assert_eq!(file.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn without_recursion_only_the_named_paths_change() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("tree");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("file.txt"), b"x").unwrap();
        fs::set_permissions(dir.join("file.txt"), fs::Permissions::from_mode(0o644)).unwrap();

        run(
            spawn_attrs(
                vec![dir.clone()],
                Attrs {
                    mode: Some(0o700),
                    ..Attrs::default()
                },
                false,
            ),
            vec![],
        );
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(dir.join("file.txt"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o644,
            "the file inside was not named, so it was not touched"
        );
    }

    #[test]
    fn an_empty_change_does_nothing_at_all() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("f.txt");
        fs::write(&file, b"x").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        let out = run(
            spawn_attrs(vec![file.clone()], Attrs::default(), true),
            vec![],
        );
        assert_eq!(out.files_done, 0);
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    /// MC copies "all the files matching the source mask" - the rest
    /// are passed over, not skipped-with-a-question.
    #[test]
    fn a_source_mask_leaves_the_others_where_they_are() {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();
        for name in ["keep.txt", "ignore.log"] {
            fs::write(tmp.path().join(name), b"x").unwrap();
        }

        let rename = Rename::new(Mask::new("*.txt"), None);
        assert!(rename.is_some(), "a filtering mask is worth carrying");
        let result = run(
            spawn_copy(
                vec![tmp.path().join("keep.txt"), tmp.path().join("ignore.log")],
                out.clone(),
                TransferOpts::default(),
                rename,
            ),
            vec![],
        );
        assert_eq!(result.files_done, 1);
        assert!(out.join("keep.txt").is_file());
        assert!(!out.join("ignore.log").exists());
    }

    #[test]
    fn a_target_mask_renames_on_the_way() {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();
        fs::write(tmp.path().join("foo.tar.gz"), b"x").unwrap();

        run(
            spawn_copy(
                vec![tmp.path().join("foo.tar.gz")],
                out.clone(),
                TransferOpts::default(),
                Rename::new(Mask::new("*.tar.gz"), Some("*.tgz".into())),
            ),
            vec![],
        );
        assert!(out.join("foo.tgz").is_file(), "renamed as it landed");
        assert!(!out.join("foo.tar.gz").exists());
    }

    #[test]
    fn a_mask_that_neither_filters_nor_renames_is_dropped() {
        assert!(Rename::new(Mask::new("*"), None).is_none());
    }

    /// MC's Append: the source goes on the end of what is already there.
    #[test]
    fn append_adds_to_the_target_instead_of_replacing_it() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("log.txt");
        fs::write(&src, b"second\n").unwrap();
        let dst_dir = tmp.path().join("out");
        fs::create_dir(&dst_dir).unwrap();
        fs::write(dst_dir.join("log.txt"), b"first\n").unwrap();

        let out = run(
            spawn_copy(vec![src], dst_dir.clone(), TransferOpts::default(), None),
            vec![Reply::Append],
        );
        assert_eq!(out.files_done, 1);
        assert_eq!(out.skipped, 0);
        assert_eq!(
            fs::read(dst_dir.join("log.txt")).unwrap(),
            b"first\nsecond\n"
        );
    }

    /// MC's Reget: what is on disk is taken to be the head of the
    /// source, so only the rest is fetched.
    #[test]
    fn reget_resumes_a_half_copied_file() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("big.bin");
        fs::write(&src, b"0123456789").unwrap();
        let dst_dir = tmp.path().join("out");
        fs::create_dir(&dst_dir).unwrap();
        fs::write(dst_dir.join("big.bin"), b"0123").unwrap();

        let out = run(
            spawn_copy(
                vec![src.clone()],
                dst_dir.clone(),
                TransferOpts::default(),
                None,
            ),
            vec![Reply::Reget],
        );
        assert_eq!(out.files_done, 1);
        assert_eq!(fs::read(dst_dir.join("big.bin")).unwrap(), b"0123456789");

        // a target that is already as long as the source has nothing left
        let out = run(
            spawn_copy(vec![src], dst_dir.clone(), TransferOpts::default(), None),
            vec![Reply::Reget],
        );
        assert_eq!(out.files_done, 1);
        assert_eq!(fs::read(dst_dir.join("big.bin")).unwrap(), b"0123456789");
    }

    /// MC's Update: answered once, it decides every remaining file by
    /// comparing modification times - including the file it was
    /// answered on.
    #[test]
    fn update_overwrites_only_where_the_source_is_newer() {
        let tmp = tempfile::tempdir().unwrap();
        let dst_dir = tmp.path().join("out");
        fs::create_dir(&dst_dir).unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        let new = old + std::time::Duration::from_secs(3600);

        // a.txt: source newer than target; b.txt: the other way round
        let a = tmp.path().join("a.txt");
        fs::write(&a, b"new-a").unwrap();
        set_mtime(&a, new);
        fs::write(dst_dir.join("a.txt"), b"old-a").unwrap();
        set_mtime(&dst_dir.join("a.txt"), old);

        let b = tmp.path().join("b.txt");
        fs::write(&b, b"old-b").unwrap();
        set_mtime(&b, old);
        fs::write(dst_dir.join("b.txt"), b"new-b").unwrap();
        set_mtime(&dst_dir.join("b.txt"), new);

        let out = run(
            spawn_copy(vec![a, b], dst_dir.clone(), TransferOpts::default(), None),
            vec![Reply::UpdateAll],
        );
        // asked once, then the policy answered the rest
        assert_eq!(out.asks.len(), 1);
        assert_eq!(fs::read(dst_dir.join("a.txt")).unwrap(), b"new-a");
        assert_eq!(fs::read(dst_dir.join("b.txt")).unwrap(), b"new-b");
        assert_eq!(out.skipped, 1);
    }

    /// MC's "If size differs": same shape, comparing lengths.
    #[test]
    fn size_differs_overwrites_only_the_ones_that_differ() {
        let tmp = tempfile::tempdir().unwrap();
        let dst_dir = tmp.path().join("out");
        fs::create_dir(&dst_dir).unwrap();

        let same = tmp.path().join("same.txt");
        fs::write(&same, b"1234").unwrap();
        fs::write(dst_dir.join("same.txt"), b"abcd").unwrap();

        let grown = tmp.path().join("grown.txt");
        fs::write(&grown, b"123456").unwrap();
        fs::write(dst_dir.join("grown.txt"), b"abcd").unwrap();

        let out = run(
            spawn_copy(
                vec![grown, same],
                dst_dir.clone(),
                TransferOpts::default(),
                None,
            ),
            vec![Reply::SizeDiffersAll],
        );
        assert_eq!(out.asks.len(), 1);
        assert_eq!(fs::read(dst_dir.join("grown.txt")).unwrap(), b"123456");
        assert_eq!(fs::read(dst_dir.join("same.txt")).unwrap(), b"abcd");
        assert_eq!(out.skipped, 1);
    }

    /// The prompt has to say what it is asking about.
    #[test]
    fn the_overwrite_question_carries_both_files() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("f.txt");
        fs::write(&src, b"123456").unwrap();
        let dst_dir = tmp.path().join("out");
        fs::create_dir(&dst_dir).unwrap();
        fs::write(dst_dir.join("f.txt"), b"ab").unwrap();

        let handle = spawn_copy(vec![src], dst_dir.clone(), TransferOpts::default(), None);
        let (mut asked_src, mut asked_dst, mut appendable) = (0, 0, false);
        loop {
            match handle.events.recv().unwrap() {
                JobEvent::AskOverwrite {
                    src,
                    dst,
                    can_append,
                    ..
                } => {
                    asked_src = src.size;
                    asked_dst = dst.size;
                    appendable = can_append;
                    handle.answer(Answer::Exists(ExistsReply::Skip));
                }
                JobEvent::Done { .. } => break,
                _ => {}
            }
        }
        assert_eq!((asked_src, asked_dst), (6, 2));
        assert!(appendable, "a local file copy can append");
    }

    fn set_mtime(path: &Path, when: std::time::SystemTime) {
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_times(fs::FileTimes::new().set_modified(when))
            .unwrap();
    }

    #[test]
    fn overwrite_asks_and_honors_skip_then_overwrite() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("new.txt");
        fs::write(&src, b"new").unwrap();
        let dst_dir = tmp.path().join("out");
        fs::create_dir(&dst_dir).unwrap();
        fs::write(dst_dir.join("new.txt"), b"old").unwrap();

        let out = run(
            spawn_copy(
                vec![src.clone()],
                dst_dir.clone(),
                TransferOpts::default(),
                None,
            ),
            vec![Reply::Skip],
        );
        assert_eq!(out.asks.len(), 1);
        assert_eq!(out.skipped, 1);
        assert_eq!(fs::read(dst_dir.join("new.txt")).unwrap(), b"old");

        let out = run(
            spawn_copy(vec![src], dst_dir.clone(), TransferOpts::default(), None),
            vec![Reply::Overwrite],
        );
        assert_eq!(out.files_done, 1);
        assert_eq!(fs::read(dst_dir.join("new.txt")).unwrap(), b"new");
    }

    #[test]
    fn copy_dir_into_itself_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("d");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("f"), b"x").unwrap();

        let out = run(
            spawn_copy(
                vec![dir.clone()],
                dir.clone(),
                TransferOpts::default(),
                None,
            ),
            vec![Reply::Skip],
        );

        assert!(!out.aborted);
        assert_eq!(out.asks.len(), 1);
        assert!(out.asks[0].contains("into itself"));
        assert!(!dir.join("d").exists());
    }

    #[test]
    fn move_renames_within_filesystem() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        fs::write(&src, b"payload").unwrap();
        let dst_dir = tmp.path().join("out");
        fs::create_dir(&dst_dir).unwrap();

        let out = run(
            spawn_move(
                vec![src.clone()],
                dst_dir.clone(),
                TransferOpts::default(),
                None,
            ),
            vec![],
        );

        assert!(!out.aborted);
        assert!(!src.exists());
        assert_eq!(fs::read(dst_dir.join("a.txt")).unwrap(), b"payload");
    }

    #[test]
    fn permanent_delete_removes_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("gone");
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("sub/f"), b"x").unwrap();
        fs::write(dir.join("g"), b"y").unwrap();

        let out = run(spawn_delete(vec![dir.clone()], true), vec![]);

        assert!(!out.aborted);
        assert_eq!(out.files_done, 2);
        assert!(!dir.exists());
    }

    /// An archive is somebody else's files: a setuid or setgid bit in
    /// one would make the extracted program run as whoever extracted
    /// it, which is not a permission the archive can grant. tar drops
    /// them for anyone but root; so does this.
    #[test]
    fn extracting_drops_setuid_and_setgid() {
        use flate2::Compression;
        use flate2::write::GzEncoder;
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let archive_path = tmp.path().join("a.tar.gz");
        let gz = GzEncoder::new(
            fs::File::create(&archive_path).unwrap(),
            Compression::default(),
        );
        let mut tar = tar::Builder::new(gz);
        let mut header = tar::Header::new_gnu();
        header.set_size(2);
        header.set_mode(0o6755);
        header.set_cksum();
        tar.append_data(&mut header, "tool", &b"#!"[..]).unwrap();
        tar.into_inner().unwrap().finish().unwrap();

        let afs = Arc::new(crate::archive::ArchiveFs::open(&archive_path).unwrap());
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();
        let result = run(
            spawn_extract(afs, vec![PathBuf::from("tool")], out.clone()),
            vec![],
        );
        assert!(!result.aborted);
        let mode = fs::metadata(out.join("tool")).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o755, "{mode:o}");
    }

    /// Extracting wrote straight into the target: a symlink standing
    /// there - one an earlier member of the same archive may have made -
    /// took the bytes through to whatever it pointed at, and a read that
    /// failed halfway left the target cut short. The member is staged
    /// beside the target and renamed over it, as a copy is (PLAN11 D1.17).
    #[test]
    fn extracting_stages_the_file() {
        struct Breaks;
        impl FsProvider for Breaks {
            fn read_dir(&self, dir: &Path) -> io::Result<Vec<crate::entry::Entry>> {
                crate::vfs::LocalFs.read_dir(dir)
            }
            fn stat(&self, path: &Path) -> io::Result<crate::entry::Entry> {
                crate::vfs::LocalFs.stat(path)
            }
            fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
                let start = crate::vfs::LocalFs.open_read(path)?.take(3);
                let broken = io::Error::new(io::ErrorKind::ConnectionReset, "link dropped");
                struct Fails(Option<io::Error>);
                impl Read for Fails {
                    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                        Err(self.0.take().unwrap_or_else(|| io::Error::other("again")))
                    }
                }
                Ok(Box::new(start.chain(Fails(Some(broken)))))
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let (src, out) = (tmp.path().join("src"), tmp.path().join("out"));
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&out).unwrap();
        fs::write(src.join("member"), b"from the archive").unwrap();
        fs::write(src.join("broken"), b"the whole of it").unwrap();
        fs::write(tmp.path().join("victim"), b"untouched").unwrap();
        std::os::unix::fs::symlink(tmp.path().join("victim"), out.join("member")).unwrap();
        fs::write(out.join("broken"), b"the old file").unwrap();

        let res = run(
            spawn_extract(
                Arc::new(crate::vfs::LocalFs),
                vec![src.join("member")],
                out.clone(),
            ),
            vec![Reply::Overwrite],
        );
        assert!(!res.aborted);
        assert_eq!(fs::read(tmp.path().join("victim")).unwrap(), b"untouched");
        assert!(!out.join("member").symlink_metadata().unwrap().is_symlink());
        assert_eq!(fs::read(out.join("member")).unwrap(), b"from the archive");

        let res = run(
            spawn_extract(Arc::new(Breaks), vec![src.join("broken")], out.clone()),
            vec![Reply::Overwrite, Reply::Skip],
        );
        assert!(
            res.asks.iter().any(|a| a.contains("link dropped")),
            "{:?}",
            res.asks
        );
        assert_eq!(fs::read(out.join("broken")).unwrap(), b"the old file");
        assert_eq!(
            fs::read_dir(&out).unwrap().count(),
            2,
            "nothing staged is left"
        );
    }

    /// A 7z's members come out of one run of the tool, unpacked beside
    /// the destination and gone from there once the job is done.
    #[test]
    fn extracting_a_7z_unpacks_it_once_and_cleans_up() {
        let Some(packer) = ["7za", "7z", "7zz"].into_iter().find(|tool| {
            std::process::Command::new(tool)
                .arg("-h")
                .stdout(std::process::Stdio::null())
                .status()
                .is_ok()
        }) else {
            eprintln!("skipping: no 7z binary");
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("tree/sub")).unwrap();
        for n in 0..20 {
            fs::write(src.join(format!("tree/sub/{n}.txt")), format!("{n}\n")).unwrap();
        }
        fs::write(src.join("solo.txt"), b"solo\n").unwrap();
        let status = std::process::Command::new(packer)
            .args(["a", "-bd", "../box.7z", "."])
            .current_dir(&src)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let afs = Arc::new(crate::archive::ArchiveFs::open(&tmp.path().join("box.7z")).unwrap());
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();
        let result = run(
            spawn_extract(
                afs,
                vec![PathBuf::from("solo.txt"), PathBuf::from("tree")],
                out.clone(),
            ),
            vec![],
        );
        assert!(!result.aborted);
        assert_eq!(result.files_done, 21);
        for n in 0..20 {
            assert_eq!(
                fs::read_to_string(out.join(format!("tree/sub/{n}.txt"))).unwrap(),
                format!("{n}\n")
            );
        }
        assert_eq!(fs::read_to_string(out.join("solo.txt")).unwrap(), "solo\n");
        let mut left: Vec<_> = fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["solo.txt", "tree"]);
    }

    /// A level reaches the archive: stored is bigger than best, a
    /// .tar.zst reads back through the reader and the zstd tool, and
    /// the same goes for a zip at 0 and at 9.
    #[test]
    fn packing_takes_a_level_and_writes_tar_zst() {
        let tmp = tempfile::tempdir().unwrap();
        let payload = tmp.path().join("payload");
        fs::create_dir(&payload).unwrap();
        let text = "a line that repeats, and compresses well\n".repeat(4000);
        fs::write(payload.join("big.txt"), &text).unwrap();
        let size = |name: &str, level: Option<u32>| {
            let archive = tmp.path().join(name);
            let _ = fs::remove_file(&archive);
            type Pack = fn(Vec<PathBuf>, PathBuf, PathBuf, Option<u32>) -> JobHandle;
            let pack: Pack = match name.ends_with(".zip") {
                true => spawn_pack_zip,
                false => spawn_pack_tar,
            };
            let out = run(
                pack(
                    vec![payload.clone()],
                    archive.clone(),
                    PathBuf::new(),
                    level,
                ),
                vec![],
            );
            assert!(!out.aborted, "{name} at {level:?}");
            let afs = crate::archive::ArchiveFs::open(&archive).unwrap();
            let mut back = String::new();
            afs.open_read(Path::new("payload/big.txt"))
                .unwrap()
                .read_to_string(&mut back)
                .unwrap();
            assert!(back == text, "{name} at {level:?} did not read back");
            fs::metadata(&archive).unwrap().len()
        };
        // 0 stores, where the format has a way to: xz's 0 and bzip2's
        // lowest still compress, as `xz -0` and `bzip2 -1` do
        for name in ["x.tar.gz", "x.zip", "x.tar.zst"] {
            let (stored, best) = (size(name, Some(0)), size(name, Some(9)));
            assert!(stored > best * 4, "{name}: {stored} stored, {best} at 9");
            assert!(size(name, None) < stored, "{name}: the default compresses");
        }
        for name in ["x.tar.xz", "x.tar.bz2"] {
            for level in [Some(0), Some(9), None] {
                size(name, level);
            }
        }
        let zst = tmp.path().join("x.tar.zst");
        size("x.tar.zst", None);
        if let Ok(status) = std::process::Command::new("zstd")
            .args(["-q", "-t"])
            .arg(&zst)
            .status()
        {
            assert!(status.success(), "zstd -t refused what was written");
        }
    }

    #[test]
    fn a_tar_name_nobody_taught_it_is_refused_not_bzipped() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["x.tar", "x.tgz", "x.tar.xz", "x.tbz"] {
            assert!(
                TarSink::create(&tmp.path().join(name), name, None).is_ok(),
                "{name}"
            );
        }
        let err = TarSink::create(&tmp.path().join("x.tar.lz"), "x.tar.lz", None)
            .err()
            .expect("a .tar.lz was written");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(!tmp.path().join("x.tar.lz").exists());
        assert!(tar_source(&tmp.path().join("x.tar"), "x.tar.lz").is_err());
    }

    #[test]
    fn extract_from_targz_recreates_tree() {
        use flate2::Compression;
        use flate2::write::GzEncoder;

        let tmp = tempfile::tempdir().unwrap();
        let archive_path = tmp.path().join("a.tar.gz");
        let gz = GzEncoder::new(
            fs::File::create(&archive_path).unwrap(),
            Compression::default(),
        );
        let mut tar = tar::Builder::new(gz);
        let mut header = tar::Header::new_gnu();
        header.set_size(6);
        header.set_mode(0o640);
        header.set_cksum();
        tar.append_data(&mut header, "sub/data.txt", &b"inside"[..])
            .unwrap();
        tar.into_inner().unwrap().finish().unwrap();

        let afs = Arc::new(crate::archive::ArchiveFs::open(&archive_path).unwrap());
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();

        let result = run(
            spawn_extract(afs, vec![PathBuf::from("sub")], out.clone()),
            vec![],
        );

        assert!(!result.aborted);
        assert_eq!(result.files_done, 1);
        assert_eq!(fs::read(out.join("sub/data.txt")).unwrap(), b"inside");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(out.join("sub/data.txt"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o640);
        }
    }

    #[test]
    fn copy_preserves_mtime() {
        use std::time::{Duration, UNIX_EPOCH};
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("old.txt");
        fs::write(&src, b"x").unwrap();
        let stamp = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        fs::File::open(&src)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(stamp))
            .unwrap();
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();

        let result = run(
            spawn_copy(vec![src], out.clone(), TransferOpts::default(), None),
            vec![],
        );

        assert!(!result.aborted);
        let copied = fs::metadata(out.join("old.txt"))
            .unwrap()
            .modified()
            .unwrap();
        let diff = copied
            .duration_since(stamp)
            .unwrap_or_else(|e| e.duration());
        assert!(diff < Duration::from_secs(2), "mtime drifted by {diff:?}");
    }

    #[test]
    fn pack_appends_into_existing_zip() {
        use std::io::Write as _;
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("box.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
        zip.start_file("existing.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"was here").unwrap();
        zip.finish().unwrap();

        let payload = tmp.path().join("payload");
        fs::create_dir(&payload).unwrap();
        fs::write(payload.join("new.txt"), b"added").unwrap();

        let result = run(
            spawn_pack_zip(vec![payload.clone()], archive.clone(), PathBuf::new(), None),
            vec![],
        );
        assert!(!result.aborted);
        assert_eq!(result.files_done, 1);

        let afs = crate::archive::ArchiveFs::open(&archive).unwrap();
        let mut content = String::new();
        afs.open_read(Path::new("payload/new.txt"))
            .unwrap()
            .read_to_string(&mut content)
            .unwrap();
        assert_eq!(content, "added");
        // pre-existing member survived the append
        content.clear();
        afs.open_read(Path::new("existing.txt"))
            .unwrap()
            .read_to_string(&mut content)
            .unwrap();
        assert_eq!(content, "was here");
    }

    /// A name that is not there yet is packed into rather than
    /// appended to: this is what Alt+F5 does, and the only difference
    /// from appending is that there is nothing to carry across.
    #[test]
    fn checksums_are_written_and_checked() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("a.txt"), b"alpha").unwrap();
        fs::create_dir(dir.join("sub")).unwrap();
        fs::write(dir.join("sub/b.txt"), b"bravo").unwrap();
        let sums = dir.join("SHA256SUMS");

        let out = run(
            spawn_checksums(
                dir.to_path_buf(),
                vec![dir.join("a.txt"), dir.join("sub")],
                sums.clone(),
            ),
            vec![],
        );
        assert!(!out.aborted && out.asks.is_empty(), "{:?}", out.asks);
        assert_eq!(out.files_done, 2);

        let text = fs::read_to_string(&sums).unwrap();
        // what sha256sum writes, and what it reads: hash, two spaces,
        // the name relative to where the file sits
        assert!(text.contains("  a.txt\n"), "{text}");
        assert!(text.contains("  sub/b.txt\n"), "{text}");
        let hash = text
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap();
        assert!(
            hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()),
            "{hash}"
        );

        let out = run(
            spawn_verify_checksums(dir.to_path_buf(), sums.clone()),
            vec![],
        );
        assert_eq!((out.files_done, out.skipped), (2, 0), "both matched");

        // change one byte and it does not match any more
        fs::write(dir.join("a.txt"), b"alphb").unwrap();
        let out = run(
            spawn_verify_checksums(dir.to_path_buf(), sums.clone()),
            vec![],
        );
        assert_eq!((out.files_done, out.skipped), (1, 1));

        // ...and a file that is not there does not match either
        fs::remove_file(dir.join("sub/b.txt")).unwrap();
        let out = run(spawn_verify_checksums(dir.to_path_buf(), sums), vec![]);
        assert_eq!((out.files_done, out.skipped), (0, 2));
    }

    #[test]
    fn sha256_is_the_hash_everything_else_calls_sha256() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("f");
        fs::write(&path, b"abc").unwrap();
        // the canonical test vector
        assert_eq!(
            sha256_file(&path).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        fs::write(&path, b"").unwrap();
        assert_eq!(
            sha256_file(&path).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn verify_reads_the_copy_back() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src.bin");
        let dst = tmp.path().join("dst");
        fs::create_dir(&dst).unwrap();
        // bigger than one chunk, so the comparison has to walk it
        fs::write(&src, vec![7u8; CHUNK * 2 + 11]).unwrap();

        let opts = TransferOpts {
            verify: true,
            ..TransferOpts::default()
        };
        let out = run(
            spawn_copy(vec![src.clone()], dst.clone(), opts, None),
            vec![],
        );
        assert!(!out.aborted && out.asks.is_empty(), "{:?}", out.asks);
        assert_eq!(out.files_done, 1);

        // ...and it is the comparison that would have caught a bad one
        let other = tmp.path().join("other.bin");
        fs::write(&other, vec![7u8; CHUNK * 2 + 10]).unwrap();
        assert!(verify_copy(&src, &other).is_err(), "a shorter file passed");
        fs::write(&other, {
            let mut bytes = vec![7u8; CHUNK * 2 + 11];
            bytes[CHUNK + 5] = 9;
            bytes
        })
        .unwrap();
        assert!(verify_copy(&src, &other).is_err(), "a changed byte passed");
        assert!(verify_copy(&src, &dst.join("src.bin")).is_ok());
    }

    #[test]
    fn wipe_overwrites_before_it_unlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = tmp.path().join("tree");
        fs::create_dir_all(tree.join("deep")).unwrap();
        fs::write(tree.join("secret.txt"), b"the password is hunter2").unwrap();
        fs::write(tree.join("deep/also.txt"), b"and here too").unwrap();
        std::os::unix::fs::symlink("secret.txt", tree.join("link")).unwrap();

        let out = run(spawn_wipe(vec![tree.clone()]), vec![]);
        assert!(!out.aborted && out.asks.is_empty(), "{:?}", out.asks);
        assert!(!tree.exists(), "the tree went");

        // the bytes are gone from the filesystem as far as reading it
        // can tell - which is all this promises
        let mut found = false;
        for entry in walkdir(tmp.path()) {
            if let Ok(text) = fs::read(&entry) {
                found |= String::from_utf8_lossy(&text).contains("hunter2");
            }
        }
        assert!(!found, "the words are still somewhere in the tempdir");
    }

    /// Every file under a directory, for the test above.
    fn walkdir(root: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir(root) else {
            return out;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                out.extend(walkdir(&path));
            } else {
                out.push(path);
            }
        }
        out
    }

    #[test]
    fn packing_into_a_name_that_is_not_there_yet_creates_it() {
        for name in ["new.zip", "new.tar", "new.tar.gz", "new.tar.bz2"] {
            let tmp = tempfile::tempdir().unwrap();
            let archive = tmp.path().join(name);
            let payload = tmp.path().join("payload");
            fs::create_dir(&payload).unwrap();
            fs::write(payload.join("one.txt"), b"first").unwrap();
            fs::create_dir(payload.join("deep")).unwrap();
            fs::write(payload.join("deep/two.txt"), b"second").unwrap();

            let handle = match name.ends_with(".zip") {
                true => {
                    spawn_pack_zip(vec![payload.clone()], archive.clone(), PathBuf::new(), None)
                }
                false => {
                    spawn_pack_tar(vec![payload.clone()], archive.clone(), PathBuf::new(), None)
                }
            };
            let result = run(handle, vec![]);
            assert!(!result.aborted, "{name}");
            assert_eq!(result.files_done, 2, "{name}");

            let afs = crate::archive::ArchiveFs::open(&archive).unwrap();
            for (member, want) in [
                ("payload/one.txt", "first"),
                ("payload/deep/two.txt", "second"),
            ] {
                let mut content = String::new();
                afs.open_read(Path::new(member))
                    .unwrap()
                    .read_to_string(&mut content)
                    .unwrap();
                assert_eq!(content, want, "{name}: {member}");
            }
        }
    }

    /// An archive with a small tree in it, in whichever container.
    fn seed_archive(dir: &Path, name: &str) -> PathBuf {
        let archive = dir.join(name);
        if name.ends_with(".zip") {
            let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
            let options = zip::write::SimpleFileOptions::default();
            for (member, body) in [
                ("keep.txt", &b"kept"[..]),
                ("drop.txt", &b"dropped"[..]),
                ("dir/inner.txt", &b"inside"[..]),
                ("dir/second.txt", &b"also inside"[..]),
            ] {
                zip.start_file(member, options).unwrap();
                zip.write_all(body).unwrap();
            }
            zip.finish().unwrap();
        } else {
            let sink = TarSink::create(&archive, name, None).unwrap();
            let mut tar = tar::Builder::new(sink);
            for (member, body) in [
                ("keep.txt", &b"kept"[..]),
                ("drop.txt", &b"dropped"[..]),
                ("dir/inner.txt", &b"inside"[..]),
                ("dir/second.txt", &b"also inside"[..]),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_size(body.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                tar.append_data(&mut header, member, body).unwrap();
            }
            tar.into_inner().unwrap().finish().unwrap();
        }
        archive
    }

    fn member(archive: &Path, path: &str) -> Option<String> {
        let afs = crate::archive::ArchiveFs::open(archive).ok()?;
        let mut text = String::new();
        afs.open_read(Path::new(path))
            .ok()?
            .read_to_string(&mut text)
            .ok()?;
        Some(text)
    }

    #[test]
    fn archive_edit_removes_renames_and_makes_directories() {
        for name in ["box.zip", "box.tar", "box.tar.gz"] {
            let tmp = tempfile::tempdir().unwrap();
            let archive = seed_archive(tmp.path(), name);
            let result = run(
                spawn_archive_edit(
                    archive.clone(),
                    vec![
                        ArchiveOp::Remove(PathBuf::from("drop.txt")),
                        ArchiveOp::Rename {
                            from: PathBuf::from("dir"),
                            to: PathBuf::from("moved"),
                        },
                        ArchiveOp::Mkdir(PathBuf::from("fresh")),
                    ],
                ),
                vec![],
            );
            assert!(!result.aborted, "{name}");

            assert_eq!(
                member(&archive, "keep.txt").as_deref(),
                Some("kept"),
                "{name}"
            );
            assert!(member(&archive, "drop.txt").is_none(), "{name}");
            // a rename takes the whole subtree with it
            assert_eq!(
                member(&archive, "moved/inner.txt").as_deref(),
                Some("inside"),
                "{name}"
            );
            assert_eq!(
                member(&archive, "moved/second.txt").as_deref(),
                Some("also inside"),
                "{name}"
            );
            assert!(member(&archive, "dir/inner.txt").is_none(), "{name}");

            let afs = crate::archive::ArchiveFs::open(&archive).unwrap();
            assert!(afs.stat(Path::new("fresh")).unwrap().is_dir(), "{name}");
            assert!(afs.stat(Path::new("moved")).unwrap().is_dir(), "{name}");
        }
    }

    #[test]
    fn renaming_one_file_does_not_turn_it_into_a_directory() {
        // joining an empty remainder onto the new name appends a
        // separator, and a trailing slash is how an archive spells
        // "directory" - the file would arrive as an empty folder
        let ops = [ArchiveOp::Rename {
            from: PathBuf::from("keep.txt"),
            to: PathBuf::from("renamed.txt"),
        }];
        assert_eq!(
            ArchiveOp::apply(&ops, Path::new("keep.txt")),
            Some(PathBuf::from("renamed.txt"))
        );
        assert_eq!(
            ArchiveOp::apply(&ops, Path::new("keep.txt.bak")),
            Some(PathBuf::from("keep.txt.bak"))
        );
    }

    #[test]
    fn removing_a_directory_takes_what_is_inside_it() {
        for name in ["box.zip", "box.tar"] {
            let tmp = tempfile::tempdir().unwrap();
            let archive = seed_archive(tmp.path(), name);
            let result = run(
                spawn_archive_edit(
                    archive.clone(),
                    vec![ArchiveOp::Remove(PathBuf::from("dir"))],
                ),
                vec![],
            );
            assert!(!result.aborted, "{name}");
            assert!(member(&archive, "dir/inner.txt").is_none(), "{name}");
            assert!(member(&archive, "dir/second.txt").is_none(), "{name}");
            assert_eq!(
                member(&archive, "keep.txt").as_deref(),
                Some("kept"),
                "{name}"
            );
        }
    }

    #[test]
    fn an_archive_no_one_can_change_says_so_and_is_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("box.cpio");
        fs::write(&archive, b"whatever").unwrap();
        let result = run(
            spawn_archive_edit(archive.clone(), vec![ArchiveOp::Remove(PathBuf::from("x"))]),
            vec![Reply::Skip],
        );
        assert!(!result.aborted);
        assert!(
            result.asks.iter().any(|a| a.contains("can be changed")),
            "{:?}",
            result.asks
        );
        // the archive it could not change is exactly as it was
        assert_eq!(fs::read(&archive).unwrap(), b"whatever");
    }

    /// An archive changed in place was rewritten into a temp file made
    /// with the default mode, so a 0600 zip was 0644 once a file went in,
    /// and a member whose name is not a safe path (`../odd.txt`) was
    /// left out of a zip's rewrite without a word and made a tar's fail.
    /// The rewrite keeps the archive's mode and carries such members
    /// across as they are (PLAN11 D1.15).
    #[test]
    fn an_archive_rewrite_keeps_its_mode_and_its_odd_members() {
        use std::os::unix::fs::MetadataExt as _;
        let names_in = |archive: &Path| -> Vec<String> {
            if archive.extension().is_some_and(|e| e == "zip") {
                let zip = zip::ZipArchive::new(fs::File::open(archive).unwrap()).unwrap();
                zip.file_names()
                    .filter_map(|n| n.ok().map(std::borrow::Cow::into_owned))
                    .collect()
            } else {
                let name = archive.file_name().unwrap().to_string_lossy();
                let mut tar = tar::Archive::new(tar_source(archive, &name).unwrap());
                tar.entries()
                    .unwrap()
                    .map(|e| String::from_utf8_lossy(&e.unwrap().path_bytes()).into_owned())
                    .collect()
            }
        };
        for name in ["box.zip", "box.tar.gz"] {
            let tmp = tempfile::tempdir().unwrap();
            let archive = tmp.path().join(name);
            if name.ends_with(".zip") {
                let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
                let options = zip::write::SimpleFileOptions::default();
                for member in ["keep.txt", "../odd.txt"] {
                    zip.start_file(member, options).unwrap();
                    zip.write_all(b"x").unwrap();
                }
                zip.finish().unwrap();
            } else {
                let mut tar = tar::Builder::new(TarSink::create(&archive, name, None).unwrap());
                for member in ["keep.txt", "../odd.txt"] {
                    // the builder refuses `..`: the name goes in raw, as
                    // someone else's tool wrote it
                    let mut header = tar::Header::new_ustar();
                    header.as_old_mut().name[..member.len()].copy_from_slice(member.as_bytes());
                    header.set_size(1);
                    header.set_mode(0o644);
                    header.set_cksum();
                    tar.append(&header, &b"x"[..]).unwrap();
                }
                tar.into_inner().unwrap().finish().unwrap();
            }
            fs::set_permissions(&archive, fs::Permissions::from_mode(0o600)).unwrap();
            let payload = tmp.path().join("new.txt");
            fs::write(&payload, b"new").unwrap();
            let pack = match name.ends_with(".zip") {
                true => spawn_pack_zip(vec![payload], archive.clone(), PathBuf::new(), None),
                false => spawn_pack_tar(vec![payload], archive.clone(), PathBuf::new(), None),
            };
            let res = run(pack, vec![Reply::Skip; 2]);
            assert!(res.asks.is_empty(), "{name}: {:?}", res.asks);
            let mode = |a: &Path| fs::metadata(a).unwrap().mode() & 0o777;
            assert_eq!(mode(&archive), 0o600, "{name}: packing widened it");
            let names = names_in(&archive);
            assert!(names.iter().any(|n| n == "../odd.txt"), "{name}: {names:?}");
            assert!(names.iter().any(|n| n == "new.txt"), "{name}: {names:?}");

            let edit =
                spawn_archive_edit(archive.clone(), vec![ArchiveOp::Remove("keep.txt".into())]);
            let res = run(edit, vec![Reply::Skip; 2]);
            assert!(res.asks.is_empty(), "{name}: {:?}", res.asks);
            assert_eq!(mode(&archive), 0o600, "{name}: an edit widened it");
            let names = names_in(&archive);
            assert!(names.iter().any(|n| n == "../odd.txt"), "{name}: {names:?}");
            assert!(!names.iter().any(|n| n == "keep.txt"), "{name}: {names:?}");
        }
    }

    #[test]
    fn packing_into_a_zip_replaces_rather_than_shadows() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = seed_archive(tmp.path(), "box.zip");
        let payload = tmp.path().join("keep.txt");
        fs::write(&payload, b"the new bytes").unwrap();

        let result = run(
            spawn_pack_zip(vec![payload], archive.clone(), PathBuf::new(), None),
            vec![],
        );
        assert!(!result.aborted);
        assert_eq!(
            member(&archive, "keep.txt").as_deref(),
            Some("the new bytes")
        );
        // one member with that name, not two with the old one hidden
        let zip = zip::ZipArchive::new(fs::File::open(&archive).unwrap()).unwrap();
        let count = zip
            .file_names()
            .filter(|n| n.as_deref().is_ok_and(|n| n == "keep.txt"))
            .count();
        assert_eq!(count, 1);
        // and everything else survived the rewrite
        assert_eq!(member(&archive, "dir/inner.txt").as_deref(), Some("inside"));
    }

    #[test]
    fn pack_rewrites_tar_archives() {
        for name in ["box.tar", "box.tar.gz"] {
            let tmp = tempfile::tempdir().unwrap();
            let archive = tmp.path().join(name);
            // existing archive with one member
            {
                let sink = TarSink::create(&archive, name, None).unwrap();
                let mut tar = tar::Builder::new(sink);
                let mut header = tar::Header::new_gnu();
                header.set_size(8);
                header.set_mode(0o644);
                header.set_cksum();
                tar.append_data(&mut header, "existing.txt", &b"was here"[..])
                    .unwrap();
                tar.into_inner().unwrap().finish().unwrap();
            }
            let payload = tmp.path().join("payload");
            fs::create_dir(&payload).unwrap();
            fs::write(payload.join("new.txt"), b"added").unwrap();
            std::os::unix::fs::symlink("new.txt", payload.join("link")).unwrap();

            let result = run(
                spawn_pack_tar(vec![payload.clone()], archive.clone(), PathBuf::new(), None),
                vec![],
            );
            assert!(!result.aborted, "{name}");
            assert_eq!(result.files_done, 2, "{name}"); // file + symlink

            let afs = crate::archive::ArchiveFs::open(&archive).unwrap();
            let mut content = String::new();
            afs.open_read(Path::new("payload/new.txt"))
                .unwrap()
                .read_to_string(&mut content)
                .unwrap();
            assert_eq!(content, "added", "{name}");
            content.clear();
            afs.open_read(Path::new("existing.txt"))
                .unwrap()
                .read_to_string(&mut content)
                .unwrap();
            assert_eq!(content, "was here", "{name}");
            let link = afs.stat(Path::new("payload/link")).unwrap();
            assert_eq!(
                link.link_target.as_deref(),
                Some(Path::new("new.txt")),
                "{name}"
            );
        }
    }

    #[test]
    fn transfer_across_providers_copies_tree_with_metadata() {
        use crate::vfs::LocalFs;
        use std::time::{Duration, UNIX_EPOCH};
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("tree");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("sub/f.txt"), b"payload").unwrap();
        std::os::unix::fs::symlink("f.txt", src.join("sub/link")).unwrap();
        let stamp = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        fs::File::open(src.join("sub/f.txt"))
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(stamp))
            .unwrap();
        let dst = tmp.path().join("dst");
        fs::create_dir(&dst).unwrap();

        // two distinct Arcs → the cross-provider streaming path
        let out = run(
            spawn_transfer(
                Arc::new(LocalFs),
                vec![src.clone()],
                Arc::new(LocalFs),
                dst.clone(),
                Carry::Copy,
                TransferOpts::default(),
                None,
            ),
            vec![],
        );

        assert!(!out.aborted, "asks: {:?}", out.asks);
        assert_eq!(out.files_done, 2);
        assert_eq!(fs::read(dst.join("tree/sub/f.txt")).unwrap(), b"payload");
        assert_eq!(
            fs::read_link(dst.join("tree/sub/link")).unwrap(),
            PathBuf::from("f.txt")
        );
        let copied = fs::metadata(dst.join("tree/sub/f.txt"))
            .unwrap()
            .modified()
            .unwrap();
        let diff = copied
            .duration_since(stamp)
            .unwrap_or_else(|e| e.duration());
        assert!(diff < Duration::from_secs(2), "mtime drifted by {diff:?}");
        assert!(src.exists(), "copy must not remove the source");
    }

    #[test]
    fn transfer_move_same_provider_renames_and_removes_source() {
        use crate::vfs::LocalFs;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        fs::write(&src, b"gone").unwrap();
        let dst = tmp.path().join("out");
        fs::create_dir(&dst).unwrap();
        let fs_arc: Arc<dyn FsProvider> = Arc::new(LocalFs);

        let out = run(
            spawn_transfer(
                fs_arc.clone(),
                vec![src.clone()],
                fs_arc,
                dst.clone(),
                Carry::Move,
                TransferOpts::default(),
                None,
            ),
            vec![],
        );

        assert!(!out.aborted);
        assert!(!src.exists());
        assert_eq!(fs::read(dst.join("a.txt")).unwrap(), b"gone");
    }

    #[test]
    fn transfer_move_across_providers_copies_then_deletes() {
        use crate::vfs::LocalFs;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("tree");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("f"), b"x").unwrap();
        let dst = tmp.path().join("dst");
        fs::create_dir(&dst).unwrap();

        let out = run(
            spawn_transfer(
                Arc::new(LocalFs),
                vec![src.clone()],
                Arc::new(LocalFs),
                dst.clone(),
                Carry::Move,
                TransferOpts::default(),
                None,
            ),
            vec![],
        );

        assert!(!out.aborted, "asks: {:?}", out.asks);
        assert_eq!(fs::read(dst.join("tree/f")).unwrap(), b"x");
        assert!(!src.exists(), "move must remove the source tree");
    }

    #[test]
    fn transfer_overwrite_asks_through_provider() {
        use crate::vfs::LocalFs;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("f.txt");
        fs::write(&src, b"new").unwrap();
        let dst = tmp.path().join("out");
        fs::create_dir(&dst).unwrap();
        fs::write(dst.join("f.txt"), b"old").unwrap();

        let out = run(
            spawn_transfer(
                Arc::new(LocalFs),
                vec![src],
                Arc::new(LocalFs),
                dst.clone(),
                Carry::Copy,
                TransferOpts::default(),
                None,
            ),
            vec![Reply::Skip],
        );

        assert_eq!(out.skipped, 1);
        assert_eq!(fs::read(dst.join("f.txt")).unwrap(), b"old");
    }

    #[test]
    fn delete_fs_removes_tree_through_provider() {
        use crate::vfs::LocalFs;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("gone");
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("sub/f"), b"x").unwrap();

        let out = run(
            spawn_delete_fs(Arc::new(LocalFs), vec![dir.clone()]),
            vec![],
        );

        assert!(!out.aborted);
        assert_eq!(out.files_done, 1);
        assert!(!dir.exists());
    }

    #[test]
    fn transfer_into_readonly_provider_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let archive_path = tmp.path().join("a.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&archive_path).unwrap());
        zip.start_file("x", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.finish().unwrap();
        let afs: Arc<dyn FsProvider> =
            Arc::new(crate::archive::ArchiveFs::open(&archive_path).unwrap());
        let src = tmp.path().join("f");
        fs::write(&src, b"x").unwrap();

        let out = run(
            spawn_transfer(
                Arc::new(crate::vfs::LocalFs),
                vec![src],
                afs,
                PathBuf::from("/"),
                Carry::Copy,
                TransferOpts::default(),
                None,
            ),
            vec![Reply::Skip],
        );

        assert_eq!(out.asks.len(), 1);
        assert!(out.asks[0].contains("read-only"));
    }

    #[test]
    fn abort_reply_stops_the_job() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a");
        fs::write(&src, b"1").unwrap();
        let dst_dir = tmp.path().join("out");
        fs::create_dir(&dst_dir).unwrap();
        fs::write(dst_dir.join("a"), b"old").unwrap();

        let out = run(
            spawn_copy(vec![src], dst_dir.clone(), TransferOpts::default(), None),
            vec![Reply::Abort],
        );

        assert!(out.aborted);
        assert_eq!(fs::read(dst_dir.join("a")).unwrap(), b"old");
    }
}
