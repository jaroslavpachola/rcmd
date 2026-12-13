//! Between filesystems: a remote panel or an archive to anywhere, by
//! the providers' reads and writes; sizes, sync plans and extraction.

use super::*;
use crate::vfs::FsWrite;

/// The two ends of a transfer: where from, where to, and the write half
/// of the far end - asked for once, where the job begins, and handed
/// down rather than asked for again and `expect`ed at every file. Then
/// whether both ends are one filesystem, and whether it is a move.
#[derive(Clone, Copy)]
struct Between<'a> {
    from: &'a dyn FsProvider,
    to: &'a dyn FsProvider,
    writer: &'a dyn FsWrite,
    same_fs: bool,
    moving: bool,
}

/// Copy out of a read-only [`FsProvider`] (an archive) onto the local
/// filesystem, with the same progress/overwrite/error protocol as copy.
pub fn spawn_extract(fs: Arc<dyn FsProvider>, sources: Vec<PathBuf>, dest: PathBuf) -> JobHandle {
    spawn(move |ctx| {
        let mut sources = sources;
        fs.read_order(&mut sources);
        let (files, bytes) = scan_provider(&*fs, &sources);
        let _ = ctx.tx.send(JobEvent::Total { files, bytes });
        let _unpacked = prefetch(ctx, &*fs, &sources, Some(&dest))?;
        let into_dir = dest.is_dir() || sources.len() > 1;
        for src in &sources {
            if ctx.cancelled() {
                return Err(Aborted);
            }
            extract_tree(ctx, &*fs, src, &target_for(src, &dest, into_dir))?;
        }
        Ok(())
    })
}

/// Recursive size of one tree (files, bytes) for Ctrl+Space; one message
/// on completion, receiver-drop cancels nothing but the result is cheap.
pub fn spawn_dir_size(path: PathBuf) -> Receiver<(u64, u64)> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let totals = scan(std::slice::from_ref(&path));
        let _ = tx.send(totals);
    });
    rx
}

/// Ctrl+Space on a non-local panel: the same totals via [`FsProvider`]
/// traversal (sftp round-trips, archive walks) on a worker thread.
pub fn spawn_dir_size_fs(fs: Arc<dyn FsProvider>, path: PathBuf) -> Receiver<(u64, u64)> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let totals = scan_provider(&*fs, std::slice::from_ref(&path));
        let _ = tx.send(totals);
    });
    rx
}

/// Copy or move across providers: upload (local→remote), download
/// (remote→local) and remote↔remote all stream through the same chunk
/// loop; the dialogs protocol is identical to the local jobs. A move on
/// one provider tries `rename` first and degrades to copy+delete.
/// Whether a transfer leaves its sources where they were.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carry {
    Copy,
    Move,
}

impl Carry {
    /// The word for it, lower case: "copy" or "move".
    pub fn verb(self) -> &'static str {
        match self {
            Carry::Copy => "copy",
            Carry::Move => "move",
        }
    }
}

pub fn spawn_transfer(
    src_fs: Arc<dyn FsProvider>,
    sources: Vec<PathBuf>,
    dst_fs: Arc<dyn FsProvider>,
    dest: PathBuf,
    carry: Carry,
    opts: TransferOpts,
    rename: Option<Rename>,
) -> JobHandle {
    spawn_with(opts, move |ctx| {
        let move_mode = carry == Carry::Move;
        let mut sources = filter_sources(sources, rename.as_ref());
        src_fs.read_order(&mut sources);
        let multiple = sources.len() > 1;
        // where each source lands, the masks and the dive switch asked
        // of the provider rather than of a local path
        let target = |src: &Path, into_dir: bool| -> PathBuf {
            if let Some(name) = rename.as_ref().and_then(|r| r.name_for(src)) {
                return dest.join(name);
            }
            let dir = src_fs.stat(src).map(|e| e.is_dir()).unwrap_or(false);
            if !multiple && !opts.dive && into_dir && dir {
                return dest.clone();
            }
            target_for(src, &dest, into_dir)
        };
        let Some(writer) = dst_fs.writer() else {
            return ctx.error(&dest, "destination is read-only");
        };
        if move_mode && src_fs.writer().is_none() {
            return ctx.error(&dest, "source is read-only - copy instead");
        }
        let same_fs = Arc::ptr_eq(&src_fs, &dst_fs);
        let into_dir = sources.len() > 1 || dst_fs.stat(&dest).map(|e| e.is_dir()).unwrap_or(false);
        if move_mode && same_fs {
            // rename-first, like the local move job: totals are items,
            // a copy fallback re-announces real numbers for its subtree
            let mut totals = (sources.len() as u64, 0u64);
            let _ = ctx.tx.send(JobEvent::Total {
                files: totals.0,
                bytes: totals.1,
            });
            for src in &sources {
                if ctx.cancelled() {
                    return Err(Aborted);
                }
                transfer_move_one(
                    ctx,
                    &*src_fs,
                    writer,
                    src,
                    &target(src, into_dir),
                    &mut totals,
                )?;
            }
        } else {
            let (files, bytes) = scan_provider(&*src_fs, &sources);
            let _ = ctx.tx.send(JobEvent::Total { files, bytes });
            let near = dst_fs.is_local().then_some(dest.as_path());
            let _unpacked = prefetch(ctx, &*src_fs, &sources, near)?;
            for src in &sources {
                if ctx.cancelled() {
                    return Err(Aborted);
                }
                let way = Between {
                    from: &*src_fs,
                    to: &*dst_fs,
                    writer,
                    same_fs,
                    moving: move_mode,
                };
                transfer_tree(ctx, way, src, &target(src, into_dir))?;
            }
        }
        Ok(())
    })
}

/// One step of a synchronize plan, for the path both roots have under
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncStep {
    ToRight,
    ToLeft,
    DeleteLeft,
    DeleteRight,
}

/// Run a synchronize plan between two roots, each on its own provider.
/// A copy replaces what it lands on - opening the plan and leaving the
/// row on was the answer to that question. A delete on a local side
/// goes to the trash, where C-x u can fetch it; a server has no trash,
/// and deletes for good.
pub fn spawn_sync(
    left: (Arc<dyn FsProvider>, PathBuf),
    right: (Arc<dyn FsProvider>, PathBuf),
    steps: Vec<(PathBuf, SyncStep)>,
) -> JobHandle {
    let opts = TransferOpts {
        overwrite: true,
        ..TransferOpts::default()
    };
    spawn_with(opts, move |ctx| {
        let side = |to_right: bool| match to_right {
            true => (&left, &right),
            false => (&right, &left),
        };
        let (mut files, mut bytes) = (0u64, 0u64);
        for (rel, step) in &steps {
            match step {
                SyncStep::ToRight | SyncStep::ToLeft => {
                    let ((fs, root), _) = side(*step == SyncStep::ToRight);
                    let (f, b) = scan_provider(&**fs, &[root.join(rel)]);
                    files += f;
                    bytes += b;
                }
                _ => files += 1,
            }
        }
        let _ = ctx.tx.send(JobEvent::Total { files, bytes });
        for (rel, step) in &steps {
            if ctx.cancelled() {
                return Err(Aborted);
            }
            match step {
                SyncStep::ToRight | SyncStep::ToLeft => {
                    let ((src_fs, src_root), (dst_fs, dst_root)) = side(*step == SyncStep::ToRight);
                    let (src, dst) = (src_root.join(rel), dst_root.join(rel));
                    let Some(writer) = dst_fs.writer() else {
                        ctx.error(&dst, "that side is read-only")?;
                        continue;
                    };
                    if src_fs.is_local() && dst_fs.is_local() {
                        ctx.copy_root = Some(src.clone());
                        copy_tree(ctx, &src, &dst)?;
                    } else {
                        let way = Between {
                            from: &**src_fs,
                            to: &**dst_fs,
                            writer,
                            same_fs: false,
                            moving: false,
                        };
                        transfer_tree(ctx, way, &src, &dst)?;
                    }
                }
                SyncStep::DeleteLeft | SyncStep::DeleteRight => {
                    let (fs, root) = match step {
                        SyncStep::DeleteLeft => &left,
                        _ => &right,
                    };
                    let path = root.join(rel);
                    ctx.progress(&path);
                    if fs.is_local() {
                        if ctx.with_retry(&path, || trash::delete(&path))?.is_some() {
                            ctx.files_done += 1;
                            let _ = ctx.tx.send(JobEvent::Trashed { path: path.clone() });
                        }
                    } else if let Some(writer) = fs.writer() {
                        delete_tree_fs(ctx, &**fs, writer, &path)?;
                    } else {
                        ctx.error(&path, "that side is read-only")?;
                    }
                    ctx.progress(&path);
                }
            }
        }
        Ok(())
    })
}

fn transfer_move_one(
    ctx: &mut Ctx,
    fs: &dyn FsProvider,
    writer: &dyn FsWrite,
    src: &Path,
    dst: &Path,
    totals: &mut (u64, u64),
) -> Result<(), Aborted> {
    ctx.progress(src);
    if src == dst {
        return ctx.error(src, "source and destination are the same file");
    }
    if dst.starts_with(src) {
        return ctx.error(src, "cannot move a directory into itself");
    }
    if ctx.may_overwrite_fs(fs, FileFacts::of_path(src), dst)? == Overwrite::Skip {
        return Ok(());
    }
    match writer.rename(src, dst) {
        Ok(()) => {
            ctx.files_done += 1;
            ctx.progress(src);
            Ok(())
        }
        Err(_) => {
            // fall back to copy + delete, with honest totals for it
            let (files, bytes) = scan_provider(fs, std::slice::from_ref(&src.to_path_buf()));
            totals.0 = totals.0.saturating_sub(1) + files;
            totals.1 += bytes;
            let _ = ctx.tx.send(JobEvent::Total {
                files: totals.0,
                bytes: totals.1,
            });
            let way = Between {
                from: fs,
                to: fs,
                writer,
                same_fs: true,
                moving: true,
            };
            transfer_tree(ctx, way, src, dst)
        }
    }
}

fn transfer_tree(ctx: &mut Ctx, way: Between<'_>, src: &Path, dst: &Path) -> Result<(), Aborted> {
    if ctx.cancelled() {
        return Err(Aborted);
    }
    let Some(entry) = ctx.with_retry(src, || way.from.stat(src))? else {
        return Ok(());
    };
    let writer = way.writer;
    // "follow links" copies what a link points at: reading the link's
    // path through the provider reaches its target
    let kind = match (entry.kind, ctx.opts.follow_links) {
        (EntryKind::SymlinkFile, true) => EntryKind::File,
        (EntryKind::SymlinkDir, true) => EntryKind::Dir,
        (kind, _) => kind,
    };
    match kind {
        EntryKind::Dir => {
            if way.same_fs && dst.starts_with(src) {
                return ctx.error(src, "cannot copy a directory into itself");
            }
            let created = ctx.with_retry(dst, || match writer.mkdir(dst) {
                Err(_) if way.to.stat(dst).map(|e| e.is_dir()).unwrap_or(false) => Ok(()),
                other => other,
            })?;
            if created.is_none() {
                return Ok(());
            }
            let Some(children) = ctx.with_retry(src, || way.from.read_dir(src))? else {
                return Ok(());
            };
            for child in children {
                transfer_tree(ctx, way, &src.join(&child.name), &dst.join(&child.name))?;
            }
            if ctx.opts.preserve
                && let Some(modified) = entry.mtime
            {
                let _ = writer.set_mtime(dst, modified);
            }
            if way.moving
                && let Some(sw) = way.from.writer()
            {
                let _ = ctx.with_retry(src, || sw.remove_dir(src))?;
            }
            Ok(())
        }
        EntryKind::SymlinkDir | EntryKind::SymlinkFile | EntryKind::SymlinkBroken => {
            ctx.progress(src);
            if ctx.may_overwrite_fs(way.to, FileFacts::of_entry(&entry), dst)? == Overwrite::Skip {
                return Ok(());
            }
            let target = entry.link_target.clone().unwrap_or_default();
            let done = ctx.with_retry(src, || {
                let _ = writer.remove_file(dst); // overwrite was approved above
                writer.symlink(&target, dst)
            })?;
            if done.is_some() {
                ctx.files_done += 1;
                ctx.progress(src);
                if way.moving
                    && let Some(sw) = way.from.writer()
                {
                    let _ = ctx.with_retry(src, || sw.remove_file(src))?;
                }
            }
            Ok(())
        }
        EntryKind::File => {
            ctx.progress(src);
            if way.same_fs && src == dst {
                return ctx.error(src, "source and destination are the same file");
            }
            let mode = ctx.may_overwrite_fs(way.to, FileFacts::of_entry(&entry), dst)?;
            if mode == Overwrite::Skip {
                return Ok(());
            }
            transfer_file(ctx, way, src, dst, &entry, mode)?;
            Ok(())
        }
    }
}

fn transfer_file(
    ctx: &mut Ctx,
    way: Between<'_>,
    src: &Path,
    dst: &Path,
    entry: &crate::entry::Entry,
    mode: Overwrite,
) -> Result<(), Aborted> {
    loop {
        if ctx.cancelled() {
            return Err(Aborted);
        }
        let start = ctx.bytes_done;
        match try_transfer_file(ctx, way, src, dst, entry, mode) {
            Ok(()) => {
                ctx.files_done += 1;
                ctx.bytes_done = start + entry.size;
                ctx.progress(src);
                if way.moving
                    && let Some(sw) = way.from.writer()
                {
                    let _ = ctx.with_retry(src, || sw.remove_file(src))?;
                }
                return Ok(());
            }
            Err(CopyErr::Cancelled) => return Err(Aborted),
            Err(CopyErr::Io(err)) => {
                ctx.bytes_done = start;
                match ctx.ask_error(src, err.to_string())? {
                    Decision::Retry => continue,
                    Decision::Skip => return Ok(()),
                }
            }
        }
    }
}

fn try_transfer_file(
    ctx: &mut Ctx,
    way: Between<'_>,
    src: &Path,
    dst: &Path,
    entry: &crate::entry::Entry,
    mode: Overwrite,
) -> Result<(), CopyErr> {
    let writer = way.writer;
    ctx.begin_file(entry.size);
    // Reget: what is there is taken to be the head of the source
    let have = match mode {
        Overwrite::Reget => way.to.stat(dst).map(|e| e.size).unwrap_or(0),
        _ => 0,
    };
    if mode == Overwrite::Reget && have >= entry.size {
        return Ok(());
    }
    let fresh = mode == Overwrite::Replace;
    // a fresh copy over a file already there is written beside it and
    // put in its place once complete: a copy that fails leaves the old
    // file as it was, where writing in place had already truncated it
    let staged = fresh && way.to.stat(dst).is_ok();
    let written = match staged {
        true => staging_name(dst),
        false => dst.to_path_buf(),
    };
    let mut input = match mode {
        Overwrite::Reget => way.from.open_read_at(src, have),
        _ => way.from.open_read(src),
    }
    .map_err(CopyErr::Io)?;
    let mut output = match fresh {
        true => writer.open_write(&written),
        false => writer.open_append(&written),
    }
    .map_err(CopyErr::Io)?;
    ctx.bytes_done += have;
    ctx.file_done += have;
    let mut buf = vec![0u8; CHUNK];
    let copied = (|| {
        loop {
            if ctx.cancelled() {
                return Err(CopyErr::Cancelled);
            }
            let n = input.read(&mut buf).map_err(CopyErr::Io)?;
            if n == 0 {
                break;
            }
            output.write_all(&buf[..n]).map_err(CopyErr::Io)?;
            ctx.bytes_done += n as u64;
            ctx.file_done += n as u64;
            ctx.progress(src);
        }
        output.flush().map_err(CopyErr::Io)
    })();
    drop(output); // remote handles must close before setstat
    if copied.is_err() {
        // cancelled or failed: don't leave a torso behind - but an
        // append keeps what it was adding to
        if fresh {
            let _ = writer.remove_file(&written);
        }
        return copied;
    }
    if staged {
        put_staged(writer, &written, dst).map_err(CopyErr::Io)?;
    }
    // an appended-to file is the target with more in it, not a copy
    if fresh {
        // across machines a uid means someone else: the special bits do
        // not travel, the way they do not out of an archive
        if ctx.opts.preserve && entry.mode != 0 {
            let _ = writer.set_mode(dst, entry.mode & 0o777);
        }
        if ctx.opts.preserve
            && let Some(modified) = entry.mtime
        {
            let _ = writer.set_mtime(dst, modified);
        }
    }
    if ctx.opts.verify {
        verify_fs(way.from, src, way.to, dst).map_err(CopyErr::Io)?;
    }
    Ok(())
}

/// Put a complete staged copy in the place of the file it replaces,
/// never leaving neither. Renamed straight over it where the far side
/// allows that; not every server renames onto a name that is taken, so
/// failing that the old file moves aside, the copy goes in, and only
/// then is the old one deleted. If the copy will not go in, the old
/// file comes back and the copy is removed: the overwrite failed and
/// nothing is lost. Only if the old file cannot come back either is
/// the copy left where it is, under its staging name, and the error
/// says where.
fn put_staged(writer: &dyn FsWrite, written: &Path, dst: &Path) -> io::Result<()> {
    let Err(over) = writer.rename(written, dst) else {
        return Ok(());
    };
    let aside = aside_name(dst);
    if writer.rename(dst, &aside).is_err() {
        // nothing has moved: the old file is in place, as it was
        let _ = writer.remove_file(written);
        return Err(over);
    }
    match writer.rename(written, dst) {
        Ok(()) => {
            let _ = writer.remove_file(&aside);
            Ok(())
        }
        Err(err) => match writer.rename(&aside, dst) {
            Ok(()) => {
                let _ = writer.remove_file(written);
                Err(err)
            }
            Err(_) => Err(io::Error::new(
                err.kind(),
                format!(
                    "{err}; the old file is at {} and the new one at {}",
                    aside.display(),
                    written.display()
                ),
            )),
        },
    }
}

/// A hidden name beside `dst` for the file a staged copy replaces, while
/// the copy goes in.
fn aside_name(dst: &Path) -> PathBuf {
    hidden_beside(dst, &format!("old-{}", std::process::id()))
}

/// A hidden name beside `dst` for a provider copy to be staged under.
fn staging_name(dst: &Path) -> PathBuf {
    hidden_beside(dst, &std::process::id().to_string())
}

/// Have the source unpack what the job is about to read, where it can
/// do that in one go, into a scratch directory beside `near` (the local
/// destination, which has the room the copies need anyway) or in the
/// temporary directory. How far it is shows on the file bar under the
/// first source's name, and a cancel stops it; a failure is only lost
/// time, as each file is then read the way it would have been.
fn prefetch(
    ctx: &mut Ctx,
    fs: &dyn FsProvider,
    sources: &[PathBuf],
    near: Option<&Path>,
) -> Result<crate::vfs::Prefetched, Aborted> {
    let scratch = match near {
        Some(dest) if dest.is_dir() => dest.to_path_buf(),
        Some(dest) => match dest.parent().filter(|p| p.is_dir()) {
            Some(parent) => parent.to_path_buf(),
            None => std::env::temp_dir(),
        },
        None => std::env::temp_dir(),
    };
    let label = sources.first().cloned().unwrap_or_default();
    ctx.begin_file(100);
    let unpacked = fs.prefetch(sources, &scratch, &mut |percent| {
        ctx.file_done = percent;
        ctx.progress(&label);
        !ctx.cancelled()
    });
    ctx.begin_file(0);
    match unpacked {
        Ok(unpacked) => Ok(unpacked),
        Err(_) if ctx.cancelled() => Err(Aborted),
        Err(_) => Ok(crate::vfs::Prefetched::none()),
    }
}

pub(super) fn scan_provider(fs: &dyn FsProvider, paths: &[PathBuf]) -> (u64, u64) {
    fn walk(fs: &dyn FsProvider, path: &Path, files: &mut u64, bytes: &mut u64) {
        let Ok(entry) = fs.stat(path) else { return };
        if entry.kind == EntryKind::Dir {
            if let Ok(children) = fs.read_dir(path) {
                for child in children {
                    walk(fs, &path.join(&child.name), files, bytes);
                }
            }
        } else {
            *files += 1;
            *bytes += entry.size;
        }
    }
    let (mut files, mut bytes) = (0, 0);
    for path in paths {
        walk(fs, path, &mut files, &mut bytes);
    }
    (files, bytes)
}

fn extract_tree(ctx: &mut Ctx, fs: &dyn FsProvider, src: &Path, dst: &Path) -> Result<(), Aborted> {
    if ctx.cancelled() {
        return Err(Aborted);
    }
    let Some(entry) = ctx.with_retry(src, || fs.stat(src))? else {
        return Ok(());
    };
    match entry.kind {
        EntryKind::Dir => {
            let created = ctx.with_retry(dst, || match std::fs::create_dir(dst) {
                Err(ref e) if e.kind() == io::ErrorKind::AlreadyExists && dst.is_dir() => Ok(()),
                other => other,
            })?;
            if created.is_none() {
                return Ok(());
            }
            let Some(children) = ctx.with_retry(src, || fs.read_dir(src))? else {
                return Ok(());
            };
            for child in children {
                extract_tree(ctx, fs, &src.join(&child.name), &dst.join(&child.name))?;
            }
            if let Some(modified) = entry.mtime
                && let Ok(dir) = fs::File::open(dst)
            {
                let _ = dir.set_times(fs::FileTimes::new().set_modified(modified));
            }
            Ok(())
        }
        EntryKind::SymlinkDir | EntryKind::SymlinkFile | EntryKind::SymlinkBroken => {
            ctx.progress(src);
            if ctx.may_overwrite(FileFacts::of_entry(&entry), dst, false)? == Overwrite::Skip {
                return Ok(());
            }
            let target = entry.link_target.clone().unwrap_or_default();
            let done = ctx.with_retry(src, || {
                let _ = fs::remove_file(dst); // overwrite was approved above
                make_symlink(&target, dst)
            })?;
            if done.is_some() {
                ctx.files_done += 1;
                ctx.progress(src);
            }
            Ok(())
        }
        EntryKind::File => {
            ctx.progress(src);
            if ctx.may_overwrite(FileFacts::of_entry(&entry), dst, false)? == Overwrite::Skip {
                return Ok(());
            }
            extract_file(ctx, fs, src, dst, &entry)
        }
    }
}

fn extract_file(
    ctx: &mut Ctx,
    fs: &dyn FsProvider,
    src: &Path,
    dst: &Path,
    entry: &crate::entry::Entry,
) -> Result<(), Aborted> {
    loop {
        if ctx.cancelled() {
            return Err(Aborted);
        }
        let start = ctx.bytes_done;
        match try_extract_file(ctx, fs, src, dst, entry.mode, entry.mtime) {
            Ok(()) => {
                ctx.files_done += 1;
                ctx.bytes_done = start + entry.size;
                ctx.progress(src);
                return Ok(());
            }
            Err(CopyErr::Cancelled) => return Err(Aborted),
            Err(CopyErr::Io(err)) => {
                ctx.bytes_done = start;
                match ctx.ask_error(src, err.to_string())? {
                    Decision::Retry => continue,
                    Decision::Skip => return Ok(()),
                }
            }
        }
    }
}

fn try_extract_file(
    ctx: &mut Ctx,
    fs: &dyn FsProvider,
    src: &Path,
    dst: &Path,
    mode: u32,
    mtime: Option<std::time::SystemTime>,
) -> Result<(), CopyErr> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    let mut input = fs.open_read(src).map_err(CopyErr::Io)?;
    // staged beside the target and renamed over it, as a copy is: a
    // symlink standing there is replaced rather than written through,
    // and a read that fails halfway leaves the target as it was. Only a
    // file with other names or another owner is written in place, which
    // a rename would split or give away
    let in_place = fs::symlink_metadata(dst).is_ok_and(|old| {
        // SAFETY: geteuid has no preconditions and cannot fail
        let euid = unsafe { libc::geteuid() };
        old.is_file() && (old.nlink() > 1 || old.uid() != euid)
    });
    // setuid, setgid and sticky stay in the archive: a program that
    // ran as whoever extracted it is not a permission an archive can
    // grant, and tar drops them for anyone but root too
    let file_mode = if mode != 0 { mode & 0o777 } else { 0o666 };
    let (mut output, written) = match in_place {
        true => (
            std::fs::File::create(dst).map_err(CopyErr::Io)?,
            dst.to_path_buf(),
        ),
        false => staging_file(dst, file_mode).map_err(CopyErr::Io)?,
    };
    let copied = (|| -> Result<(), CopyErr> {
        let mut buf = vec![0u8; CHUNK];
        loop {
            if ctx.cancelled() {
                return Err(CopyErr::Cancelled);
            }
            let n = input.read(&mut buf).map_err(CopyErr::Io)?;
            if n == 0 {
                break;
            }
            output.write_all(&buf[..n]).map_err(CopyErr::Io)?;
            ctx.bytes_done += n as u64;
            ctx.progress(src);
        }
        if mode != 0 {
            output
                .set_permissions(std::fs::Permissions::from_mode(mode & 0o777))
                .map_err(CopyErr::Io)?;
        }
        if let Some(modified) = mtime {
            let _ = output.set_times(fs::FileTimes::new().set_modified(modified));
        }
        if ctx.opts.fsync {
            output.sync_all().map_err(CopyErr::Io)?;
        }
        match in_place {
            true => Ok(()),
            false => fs::rename(&written, dst).map_err(CopyErr::Io),
        }
    })();
    if copied.is_err() {
        // what this extract made is not the member: no torso is left
        // looking like one (in place, the old file is already gone)
        drop(output);
        let _ = std::fs::remove_file(&written);
    }
    copied
}
