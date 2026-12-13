//! Copying a local tree: the walk, a file at a time with its checks,
//! the staging file it is written to, and what Preserve carries over.

use super::*;

pub fn spawn_copy(
    sources: Vec<PathBuf>,
    dest: PathBuf,
    opts: TransferOpts,
    rename: Option<Rename>,
) -> JobHandle {
    spawn_with(opts, move |ctx| {
        let sources = filter_sources(sources, rename.as_ref());
        let (files, bytes) = scan(&sources);
        let _ = ctx.tx.send(JobEvent::Total { files, bytes });
        room_for(ctx, &dest, bytes)?;
        let multiple = sources.len() > 1;
        let into_dir = dest.is_dir() || multiple;
        for src in &sources {
            if ctx.cancelled() {
                return Err(Aborted);
            }
            let target = renamed_target(src, &dest, multiple, into_dir, ctx.opts, rename.as_ref());
            ctx.copy_root = Some(src.clone());
            copy_tree(ctx, src, &target)?;
        }
        Ok(())
    })
}

/// Before the first byte: whether `need` bytes fit where `dest` is. A
/// copy that cannot fit is better told now than when the disk fills on
/// whichever file it had reached. Retry looks again (after something
/// was freed), Skip copies anyway - an overwrite frees what it
/// replaces, which this does not count - and Abort stops.
fn room_for(ctx: &mut Ctx, dest: &Path, need: u64) -> Result<(), Aborted> {
    loop {
        let Some(have) = free_bytes(dest) else {
            return Ok(());
        };
        if have >= need {
            return Ok(());
        }
        let message = format!(
            "not enough space: the copy needs {}, {} is free - Skip copies anyway",
            human(need),
            human(have)
        );
        match ctx.ask_error(dest, message)? {
            Decision::Retry => continue,
            // asked and answered: not a skipped file
            Decision::Skip => {
                ctx.skipped = ctx.skipped.saturating_sub(1);
                return Ok(());
            }
        }
    }
}

/// Bytes an unprivileged user may still write on the filesystem holding
/// `path` (or its nearest existing ancestor, for a target not made yet).
fn free_bytes(path: &Path) -> Option<u64> {
    #[cfg(test)]
    if let Some(&fake) = FAKE_FREE.lock().unwrap().get(path) {
        return Some(fake);
    }
    let dir = path.ancestors().find(|p| p.exists())?;
    let st = crate::statvfs(dir).ok()?;
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}

/// The free space a test says a directory has, in place of a disk small
/// enough to fill.
#[cfg(test)]
pub(super) static FAKE_FREE: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<PathBuf, u64>>,
> = std::sync::LazyLock::new(Default::default);

/// "1.5G"-style, for a message.
fn human(bytes: u64) -> String {
    let mut value = bytes as f64;
    for unit in ["B", "K", "M", "G", "T"] {
        if value < 1024.0 || unit == "T" {
            return match unit {
                "B" => format!("{bytes}B"),
                _ => format!("{value:.1}{unit}"),
            };
        }
        value /= 1024.0;
    }
    unreachable!()
}

pub(super) fn read_names(
    ctx: &mut Ctx,
    dir: &Path,
) -> Result<Option<Vec<std::ffi::OsString>>, Aborted> {
    ctx.with_retry(dir, || -> io::Result<Vec<std::ffi::OsString>> {
        let mut names = Vec::new();
        for dent in fs::read_dir(dir)? {
            names.push(dent?.file_name());
        }
        Ok(names)
    })
}

pub(super) fn copy_tree(ctx: &mut Ctx, src: &Path, dst: &Path) -> Result<(), Aborted> {
    if ctx.cancelled() {
        return Err(Aborted);
    }
    // "Follow links" copies what a link points at, so the metadata that
    // decides the branch below is the followed one. A dangling link has
    // nothing to follow and is recreated as a link, which beats failing.
    let meta = if ctx.opts.follow_links {
        match fs::metadata(src) {
            Ok(meta) => Some(meta),
            Err(_) => ctx.with_retry(src, || src.symlink_metadata())?,
        }
    } else {
        ctx.with_retry(src, || src.symlink_metadata())?
    };
    let Some(meta) = meta else {
        return Ok(());
    };
    if meta.is_dir() {
        if inside(ctx, dst, src) {
            return ctx.error(src, "cannot copy a directory into itself");
        }
        let created = ctx.with_retry(dst, || match fs::create_dir(dst) {
            Err(ref e) if e.kind() == io::ErrorKind::AlreadyExists && dst.is_dir() => Ok(()),
            other => other,
        })?;
        if created.is_none() {
            return Ok(());
        }
        let Some(names) = read_names(ctx, src)? else {
            return Ok(());
        };
        for name in names {
            copy_tree(ctx, &src.join(&name), &dst.join(&name))?;
        }
        // after the children, so their creation doesn't bump it again
        if ctx.opts.preserve
            && let Ok(dir) = fs::File::open(dst)
        {
            preserve_attrs(&dir, src, &meta);
        }
        Ok(())
    } else if meta.is_symlink() {
        ctx.progress(src);
        if src == dst || same_file(&meta, dst, false) {
            return ctx.error(src, "source and destination are the same file");
        }
        if ctx.may_overwrite(FileFacts::of_path(src), dst, false)? == Overwrite::Skip {
            return Ok(());
        }
        let stable = ctx.opts.stable_symlinks;
        let root = ctx.copy_root.clone();
        let done = ctx.with_retry(src, || {
            let target = fs::read_link(src)?;
            let target = if stable {
                stable_link_target(&target, src, dst, root.as_deref())
            } else {
                target
            };
            let _ = fs::remove_file(dst); // overwrite was approved above
            make_symlink(&target, dst)
        })?;
        if done.is_some() {
            ctx.files_done += 1;
            ctx.progress(src);
        }
        Ok(())
    } else if is_special(&meta) {
        // mc's way: a FIFO, socket or device is made again at the
        // target, never opened and read - a FIFO would block the job
        // until a writer came, and a device is not its contents
        ctx.progress(src);
        if ctx.may_overwrite(FileFacts::of_path(src), dst, false)? == Overwrite::Skip {
            return Ok(());
        }
        let done = ctx.with_retry(src, || {
            let _ = fs::remove_file(dst); // overwrite was approved above
            make_node(dst, &meta)
        })?;
        if done.is_some() {
            ctx.files_done += 1;
            ctx.progress(src);
        }
        Ok(())
    } else {
        ctx.progress(src);
        // followed: the copy opens `dst` to write, and a symlink there
        // would take the truncation straight through to the source
        if src == dst || same_file(&meta, dst, true) {
            return ctx.error(src, "source and destination are the same file");
        }
        // the one place Append and Reget make sense: a local file
        // copied onto a local file
        let mode = ctx.may_overwrite(FileFacts::of_path(src), dst, true)?;
        if mode == Overwrite::Skip {
            return Ok(());
        }
        // a second name for a file already copied is a second name for
        // the copy, as it was for the source. Looked up whatever the
        // link count says now: a move to another filesystem unlinks each
        // name once it is copied, so the last name left reads as 1
        use std::os::unix::fs::MetadataExt;
        let key = (mode == Overwrite::Replace).then(|| (meta.dev(), meta.ino()));
        if let Some(first) = key.and_then(|key| ctx.links.get(&key).cloned()) {
            let linked = ctx.with_retry(dst, || {
                let _ = fs::remove_file(dst); // overwrite was approved above
                fs::hard_link(&first, dst)
            })?;
            // the last name: once it goes, the inode can be someone
            // else's, and a new file there must not be taken for this one
            if meta.nlink() <= 1
                && let Some(key) = key
            {
                ctx.links.remove(&key);
            }
            if linked.is_some() {
                ctx.files_done += 1;
                ctx.bytes_done += meta.len();
                ctx.progress(src);
            }
            return Ok(());
        }
        let before = ctx.skipped;
        copy_file(ctx, src, dst, meta.len(), mode)?;
        // only a file with more names has any to meet again
        if let Some(key) = key
            && meta.nlink() > 1
            && ctx.skipped == before
        {
            ctx.links.insert(key, dst.to_path_buf());
        }
        Ok(())
    }
}

fn copy_file(
    ctx: &mut Ctx,
    src: &Path,
    dst: &Path,
    size: u64,
    mode: Overwrite,
) -> Result<(), Aborted> {
    #[cfg(debug_assertions)]
    test_gate(ctx)?;
    loop {
        if ctx.cancelled() {
            return Err(Aborted);
        }
        let start = ctx.bytes_done;
        ctx.begin_file(size);
        match try_copy_file(ctx, src, dst, mode).and_then(|()| match ctx.opts.verify {
            true => verify_copy(src, dst).map_err(|err| {
                // a copy that does not read back is no copy either
                if mode == Overwrite::Replace {
                    let _ = fs::remove_file(dst);
                }
                CopyErr::Io(err)
            }),
            false => Ok(()),
        }) {
            Ok(()) => {
                ctx.files_done += 1;
                ctx.bytes_done = start + size; // keep totals consistent with the scan
                ctx.file_done = ctx.file_total;
                ctx.progress(src);
                return Ok(());
            }
            Err(CopyErr::Cancelled) => return Err(Aborted),
            Err(CopyErr::Io(err)) => {
                ctx.bytes_done = start; // roll back partial progress
                match ctx.ask_error(src, err.to_string())? {
                    Decision::Retry => continue,
                    Decision::Skip => return Ok(()),
                }
            }
        }
    }
}

/// The job tests need a copy that is running for exactly as long as
/// they say. A debug build holds each file until the path named in
/// `RCMD_TEST_COPY_GATE` exists - cancel still works while it waits.
/// (They used to copy from a FIFO, which blocked the same way; a FIFO
/// is recreated now, never read.)
#[cfg(debug_assertions)]
fn test_gate(ctx: &Ctx) -> Result<(), Aborted> {
    let Some(gate) = std::env::var_os("RCMD_TEST_COPY_GATE") else {
        return Ok(());
    };
    while !Path::new(&gate).exists() {
        if ctx.cancelled() {
            return Err(Aborted);
        }
        thread::sleep(std::time::Duration::from_millis(20));
    }
    Ok(())
}

/// Read both files back and compare them. An error here is reported
/// the way any other copy error is - Retry, Skip, Abort - because a
/// copy that did not arrive is a copy that failed, whatever the write
/// said at the time.
pub(super) fn verify_copy(src: &Path, dst: &Path) -> io::Result<()> {
    let (mut a, mut b) = (
        crate::vfs::open_regular(src)?,
        crate::vfs::open_regular(dst)?,
    );
    let (mut left, mut right) = (vec![0u8; CHUNK], vec![0u8; CHUNK]);
    loop {
        let n = read_full(&mut a, &mut left)?;
        let m = read_full(&mut b, &mut right)?;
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

/// Fill the buffer unless the file ends first: a short read is not the
/// end of a file, and comparing chunk for chunk needs it to be.
fn read_full(file: &mut fs::File, buf: &mut [u8]) -> io::Result<usize> {
    let mut have = 0;
    while have < buf.len() {
        match file.read(&mut buf[have..])? {
            0 => break,
            n => have += n,
        }
    }
    Ok(have)
}

/// Whether `dst` is the file `src_meta` describes. Comparing names
/// misses a hard link, and a name reached through a symlink; the
/// device and inode do not. `follow` says whether a symlink standing at
/// `dst` counts as what it points at - it does for anything that opens
/// `dst` to write into it.
pub(super) fn same_file(src_meta: &fs::Metadata, dst: &Path, follow: bool) -> bool {
    use std::os::unix::fs::MetadataExt;
    let dst_meta = if follow {
        fs::metadata(dst)
    } else {
        fs::symlink_metadata(dst)
    };
    dst_meta.is_ok_and(|d| d.dev() == src_meta.dev() && d.ino() == src_meta.ino())
}

/// Whether `dst` lies inside the directory `src`. `link/x`, where
/// `link` points at `src`, is inside it however the names read, and a
/// copy there finds its own output and recurses until the names grow
/// too long. Symlinks are resolved only for the job's top source:
/// below it the names are as they were read, and the lexical test is
/// the whole story.
pub(super) fn inside(ctx: &Ctx, dst: &Path, src: &Path) -> bool {
    if dst.starts_with(src) {
        return true;
    }
    if ctx.copy_root.as_deref() != Some(src) {
        return false;
    }
    fs::canonicalize(src).is_ok_and(|real| resolve(dst).starts_with(real))
}

/// `path` with its symlinks resolved, for a path whose tail need not
/// exist yet: the deepest ancestor that does is resolved and the rest
/// put back on.
fn resolve(path: &Path) -> PathBuf {
    let mut tail = Vec::new();
    let mut head = path;
    loop {
        if let Ok(real) = fs::canonicalize(head) {
            return tail.iter().rev().fold(real, |acc, part| acc.join(part));
        }
        match (head.parent(), head.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                head = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

fn is_special(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::FileTypeExt;
    let kind = meta.file_type();
    kind.is_fifo() || kind.is_socket() || kind.is_char_device() || kind.is_block_device()
}

/// Make a FIFO, socket or device node like the one `meta` describes.
/// A device needs privileges an ordinary user lacks; the error says so
/// and the usual Retry / Skip / Abort decides.
fn make_node(dst: &Path, meta: &fs::Metadata) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let path = std::ffi::CString::new(dst.as_os_str().as_encoded_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a NUL in the name"))?;
    // SAFETY: a NUL-terminated path; mknod reads nothing else of ours
    let rc = unsafe {
        libc::mknod(
            path.as_ptr(),
            meta.mode() as libc::mode_t,
            meta.rdev() as libc::dev_t,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        let err = io::Error::last_os_error();
        Err(io::Error::new(
            err.kind(),
            format!("cannot create the special file: {err}"),
        ))
    }
}

fn try_copy_file(ctx: &mut Ctx, src: &Path, dst: &Path, mode: Overwrite) -> Result<(), CopyErr> {
    let mut input = crate::vfs::open_regular(src).map_err(CopyErr::Io)?;
    let meta = input.metadata().map_err(CopyErr::Io)?;
    // Append and Reget add to a file that is already there; only a plain
    // copy creates one, and only a plain copy may delete it again.
    let fresh = mode == Overwrite::Replace;
    if fresh {
        return copy_fresh(ctx, &mut input, src, dst, &meta);
    }
    let mut output = {
        if mode == Overwrite::Reget {
            // resume: whatever is on disk is taken to be the head of the
            // source, so start reading where the target ends
            let have = fs::metadata(dst).map(|m| m.len()).unwrap_or(0);
            if have >= meta.len() {
                return Ok(()); // nothing left to fetch
            }
            input.seek(SeekFrom::Start(have)).map_err(CopyErr::Io)?;
        }
        fs::OpenOptions::new()
            .append(true)
            .open(dst)
            .map_err(CopyErr::Io)?
    };
    pump(ctx, &mut input, &mut output, src, false, &meta)?;
    if ctx.opts.fsync {
        output.sync_all().map_err(CopyErr::Io)?;
    }
    Ok(())
}

/// A plain copy: into a new file beside the target, renamed over it
/// once every byte is there. An overwrite that fails part way leaves
/// the file it was to replace as it was - written in place, the target
/// was truncated at the first byte - and nothing half-written ever sits
/// under the target's name. Where a rename would change more than the
/// contents - the target is a symlink, has other hard links, or belongs
/// to someone else - the copy writes into it in place, as before.
fn copy_fresh(
    ctx: &mut Ctx,
    input: &mut fs::File,
    src: &Path,
    dst: &Path,
    meta: &fs::Metadata,
) -> Result<(), CopyErr> {
    let old = fs::symlink_metadata(dst).ok();
    let staged = match &old {
        None => true,
        Some(old) => {
            use std::os::unix::fs::MetadataExt;
            // SAFETY: geteuid has no preconditions and cannot fail
            let euid = unsafe { libc::geteuid() };
            old.is_file() && old.nlink() == 1 && old.uid() == euid
        }
    };
    // a new file has the source's mode less the umask, which the kernel
    // takes off at create, as cp gives it: a script stays runnable and a
    // private file private, where 0666 made the one plain and the other
    // anyone's. setuid, setgid and sticky wait for Preserve, which knows
    // whose the file is
    use std::os::unix::fs::MetadataExt;
    let (mut output, written) = match staged {
        true => staging_file(dst, meta.mode() & 0o777).map_err(CopyErr::Io)?,
        false => (
            fs::File::create(dst).map_err(CopyErr::Io)?,
            dst.to_path_buf(),
        ),
    };
    let mut copied = pump(ctx, input, &mut output, src, true, meta);
    if copied.is_ok() && ctx.opts.fsync {
        copied = output.sync_all().map_err(CopyErr::Io);
    }
    if copied.is_ok() && staged {
        // the target's own group and mode stay unless the copy brings
        // the source's; the group first, as a chown may clear mode bits
        if !ctx.opts.preserve
            && let Some(old) = &old
        {
            let _ = std::os::unix::fs::fchown(&output, None, Some(old.gid()));
            let _ = output.set_permissions(old.permissions());
        }
        drop(output);
        copied = fs::rename(&written, dst).map_err(CopyErr::Io);
        if copied.is_err() {
            let _ = fs::remove_file(&written);
        } else if ctx.opts.fsync
            && let Some(dir) = dst.parent()
            && let Ok(dir) = fs::File::open(dir)
        {
            // the rename lives in the directory: that goes to disk too
            let _ = dir.sync_all();
        }
        return copied;
    }
    if copied.is_err() {
        // cancelled or failed, a file this copy made is not a copy:
        // don't leave a torso behind looking like one
        drop(output);
        let _ = fs::remove_file(&written);
    }
    copied
}

/// A new, empty file beside `dst` to stage a copy in: hidden, named for
/// the target and this process, never an existing file, created with
/// `mode` less the umask.
pub(super) fn staging_file(dst: &Path, mode: u32) -> io::Result<(fs::File, PathBuf)> {
    use std::os::unix::fs::OpenOptionsExt;
    for n in 0..1000 {
        let path = hidden_beside(dst, &format!("{}-{n}", std::process::id()));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&path)
        {
            Ok(file) => return Ok((file, path)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free staging name",
    ))
}

fn pump(
    ctx: &mut Ctx,
    input: &mut fs::File,
    output: &mut fs::File,
    src: &Path,
    fresh: bool,
    meta: &fs::Metadata,
) -> Result<(), CopyErr> {
    // a fresh copy is the kernel's to do where it can; an append or a
    // resume writes after what is there, which only the loop does
    if !(fresh && fast_copy(ctx, input, output, src, meta)?) {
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
            ctx.file_done += n as u64;
            ctx.progress(src);
        }
    }
    // an appended-to file keeps its own mode and its new mtime: it is
    // not a copy of the source, it is the target with more in it
    if fresh && ctx.opts.preserve {
        // setuid and setgid wait for preserve_attrs to see whose the
        // copy is: until then it is root's, if root is copying
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        output
            .set_permissions(fs::Permissions::from_mode(meta.mode() & !0o6000))
            .map_err(CopyErr::Io)?;
        preserve_attrs(output, src, meta);
    }
    Ok(())
}

/// What Preserve carries over besides the mode bits, onto an open file
/// or directory: the owner (only root may give a file away; anyone may
/// hand it to a group they are in), the extended attributes - where
/// ACLs and SELinux labels live - the mode again after them, and both
/// times. Each is done as far as the target's filesystem allows; a copy
/// is not failed for an xattr.
///
/// The setuid bit comes along only if the owner did, and setgid only
/// if the group did, as cp -p has it: the bit was the owner's to grant.
/// A copy that stays its copier's, or a root copy whose chown failed (an
/// NFS root squash), was setuid to someone it was never meant to be.
pub(super) fn preserve_attrs(target: &fs::File, src: &Path, meta: &fs::Metadata) {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let fd = target.as_raw_fd();
    // SAFETY: geteuid has no preconditions and cannot fail
    let uid = match unsafe { libc::geteuid() } {
        0 => meta.uid(),
        _ => libc::uid_t::MAX, // -1: the owner stays as it is
    };
    // SAFETY: fchown on an fd `target` holds open; a bad one, or an
    // owner this user may not give, is an error, not undefined behaviour.
    // Its answer is the metadata read after it.
    unsafe { libc::fchown(fd, uid, meta.gid()) };
    let mut mode = meta.mode() & 0o7777;
    match target.metadata() {
        Ok(now) => {
            if now.uid() != meta.uid() {
                mode &= !0o4000;
            }
            if now.gid() != meta.gid() {
                mode &= !0o2000;
            }
        }
        Err(_) => mode &= !0o6000,
    }
    copy_xattrs(src, fd);
    // a chown takes setuid off; the mode goes back on after it
    let _ = target.set_permissions(fs::Permissions::from_mode(mode));
    let mut times = fs::FileTimes::new();
    if let Ok(modified) = meta.modified() {
        times = times.set_modified(modified);
    }
    if let Ok(accessed) = meta.accessed() {
        times = times.set_accessed(accessed);
    }
    let _ = target.set_times(times);
}

#[cfg(unix)]
pub(super) fn make_symlink(target: &Path, dst: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, dst)
}

#[cfg(not(unix))]
pub(super) fn make_symlink(_target: &Path, _dst: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "symlinks are not supported on this platform",
    ))
}
