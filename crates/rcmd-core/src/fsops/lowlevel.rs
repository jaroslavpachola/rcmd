//! The system calls a copy is made fast with: a reflink, copy_file_range,
//! a sparse file's holes kept, and the extended attributes.

use super::*;

/// Linux's FICLONE: share the source's blocks, copy-on-write. Typed as
/// ioctl's request, which glibc and musl disagree on.
#[cfg(target_os = "linux")]
const FICLONE: libc::Ioctl = 0x4004_9409_u32 as libc::Ioctl;

/// How much one copy_file_range call is asked for: the loop's own chunk,
/// so the bar moves and the cancel is looked at as often as before.
#[cfg(target_os = "linux")]
const RANGE_CHUNK: usize = CHUNK;

/// The copy done by the kernel, where it can be: a reflink (instant and
/// free on btrfs and xfs), the data ranges alone for a sparse file, or
/// copy_file_range, which saves the round trip through user space. The
/// first and the last are Linux's; macOS gets the sparse copy.
/// `Ok(false)` = none of them applies; the read/write loop does it.
pub(super) fn fast_copy(
    ctx: &mut Ctx,
    input: &fs::File,
    output: &fs::File,
    src: &Path,
    meta: &fs::Metadata,
) -> Result<bool, CopyErr> {
    use std::os::unix::fs::MetadataExt;
    let size = meta.len();
    #[cfg(target_os = "linux")]
    if size > 0 && reflink(input, output) {
        ctx.bytes_done += size;
        ctx.file_done += size;
        ctx.progress(src);
        return Ok(true);
    }
    // fewer blocks than bytes: holes, which a copy must not fill
    if size > 0 && meta.blocks() * 512 < size {
        return sparse_copy(ctx, input, output, src, size);
    }
    range_copy(ctx, input, output, src)
}

/// The target shares the source's blocks; false where the filesystem
/// cannot do that or the two are on different ones.
#[cfg(target_os = "linux")]
fn reflink(input: &fs::File, output: &fs::File) -> bool {
    use std::os::fd::AsRawFd;
    // SAFETY: two open descriptors; FICLONE reads nothing but them
    unsafe { libc::ioctl(output.as_raw_fd(), FICLONE, input.as_raw_fd()) == 0 }
}

/// copy_file_range from where both files stand, a chunk at a time.
#[cfg(target_os = "linux")]
fn range_copy(
    ctx: &mut Ctx,
    input: &fs::File,
    output: &fs::File,
    src: &Path,
) -> Result<bool, CopyErr> {
    use std::os::fd::AsRawFd;
    let (from, to) = (input.as_raw_fd(), output.as_raw_fd());
    let mut total = 0u64;
    loop {
        if ctx.cancelled() {
            return Err(CopyErr::Cancelled);
        }
        // SAFETY: two open descriptors; null offsets = each file's own
        let n = unsafe {
            libc::copy_file_range(
                from,
                std::ptr::null_mut(),
                to,
                std::ptr::null_mut(),
                RANGE_CHUNK,
                0,
            )
        };
        match n {
            // a /proc file says it is empty and says so here too, while
            // read() hands over its contents: the loop is the one to ask
            0 if total == 0 => return Ok(false),
            0 => return Ok(true),
            n if n > 0 => {
                total += n as u64;
                ctx.bytes_done += n as u64;
                ctx.file_done += n as u64;
                ctx.progress(src);
            }
            _ if total == 0 => return Ok(false), // not across these two
            _ => return Err(CopyErr::Io(io::Error::last_os_error())),
        }
    }
}

/// No copy_file_range here: the read/write loop does it.
#[cfg(not(target_os = "linux"))]
fn range_copy(
    _ctx: &mut Ctx,
    _input: &fs::File,
    _output: &fs::File,
    _src: &Path,
) -> Result<bool, CopyErr> {
    Ok(false)
}

/// A sparse file's data ranges, and a length set to cover the holes
/// between and after them.
fn sparse_copy(
    ctx: &mut Ctx,
    input: &fs::File,
    output: &fs::File,
    src: &Path,
    size: u64,
) -> Result<bool, CopyErr> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::FileExt;
    let fd = input.as_raw_fd();
    let mut buf = vec![0u8; CHUNK];
    let mut pos: i64 = 0;
    while (pos as u64) < size {
        // SAFETY: lseek on an fd `input` holds open; a bad one is an
        // error, not undefined behaviour
        let data = unsafe { libc::lseek(fd, pos, libc::SEEK_DATA) };
        if data < 0 {
            let err = io::Error::last_os_error();
            return match err.raw_os_error() {
                Some(libc::ENXIO) => break, // nothing but a hole from here
                // no SEEK_DATA here: the plain loop, before anything was
                // written
                _ if pos == 0 => Ok(false),
                _ => Err(CopyErr::Io(err)),
            };
        }
        // SAFETY: as for SEEK_DATA above
        let hole = unsafe { libc::lseek(fd, data, libc::SEEK_HOLE) };
        let hole = if hole < 0 { size as i64 } else { hole };
        let mut at = data as u64;
        while at < hole as u64 {
            if ctx.cancelled() {
                return Err(CopyErr::Cancelled);
            }
            let want = ((hole as u64 - at) as usize).min(buf.len());
            let n = input.read_at(&mut buf[..want], at).map_err(CopyErr::Io)?;
            if n == 0 {
                break;
            }
            output.write_all_at(&buf[..n], at).map_err(CopyErr::Io)?;
            at += n as u64;
            ctx.bytes_done += n as u64;
            ctx.file_done += n as u64;
            ctx.progress(src);
        }
        pos = hole;
    }
    output.set_len(size).map_err(CopyErr::Io)?;
    Ok(true)
}

/// Every extended attribute of `src` onto the open file `fd`, as far as
/// this user may set them (the `user.` ones always; `security.` and
/// `trusted.` ones only as root).
pub(super) fn copy_xattrs(src: &Path, fd: libc::c_int) {
    let Ok(path) = std::ffi::CString::new(src.as_os_str().as_encoded_bytes()) else {
        return;
    };
    for name in crate::attrs::names(&path)
        .split(|&b| b == 0)
        .filter(|n| !n.is_empty())
    {
        let Ok(name) = std::ffi::CString::new(name) else {
            continue;
        };
        if let Some(value) = crate::attrs::value(&path, &name) {
            crate::attrs::set_value(fd, &name, &value);
        }
    }
}
