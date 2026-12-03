//! The file flags `lsattr` shows and `chattr` sets - append-only,
//! immutable, no-dump, no copy-on-write and the rest - read and written
//! through the ext2 ioctls that ext4, btrfs, xfs and f2fs all answer.
//! mc has had a dialog for them since 4.8.25. They are Linux's; on
//! macOS (whose chflags flags are another set) reading them says so as
//! an error, and only the extended attributes are there.

use std::ffi::CStr;
use std::io;
use std::path::Path;

/// `_IOR('f', 1, long)` and `_IOW('f', 2, long)`; the kernel reads and
/// writes an int through them whatever the macro says. ioctl's request
/// is a c_ulong in glibc and a c_int in musl - libc::Ioctl is whichever
/// - and the cast keeps the bits, which is all the kernel reads.
#[cfg(target_os = "linux")]
const FS_IOC_GETFLAGS: libc::Ioctl = 0x8008_6601_u32 as libc::Ioctl;
#[cfg(target_os = "linux")]
const FS_IOC_SETFLAGS: libc::Ioctl = 0x4008_6602_u32 as libc::Ioctl;

/// The flags worth a checkbox, in `lsattr`'s letters: the letter, the
/// bit, and what it does.
pub const FLAGS: &[(char, u32, &str)] = &[
    ('a', 0x0000_0020, "append only"),
    ('i', 0x0000_0010, "immutable"),
    ('d', 0x0000_0040, "no dump"),
    ('A', 0x0000_0080, "no atime updates"),
    ('S', 0x0000_0008, "synchronous updates"),
    ('D', 0x0001_0000, "synchronous directory updates"),
    ('c', 0x0000_0004, "compressed"),
    ('C', 0x0080_0000, "no copy on write"),
    ('s', 0x0000_0001, "secure deletion"),
    ('u', 0x0000_0002, "undeletable"),
    ('j', 0x0000_4000, "data journalling"),
    ('t', 0x0000_8000, "no tail merging"),
    ('T', 0x0002_0000, "top of directory hierarchy"),
];

/// The file's flags. A FIFO or a device is opened without blocking; a
/// filesystem that has no such flags says so as an error.
#[cfg(target_os = "linux")]
pub fn get(path: &Path) -> io::Result<u32> {
    use std::os::fd::AsRawFd;
    let file = open(path)?;
    let mut flags: libc::c_int = 0;
    // SAFETY: the fd is open for the call's length, and GETFLAGS writes
    // one int into `flags`, which is one
    if unsafe { libc::ioctl(file.as_raw_fd(), FS_IOC_GETFLAGS, &mut flags) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(flags as u32)
}

/// Set the file's flags. Some need root (`i`, `a`); the error says so.
#[cfg(target_os = "linux")]
pub fn set(path: &Path, flags: u32) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let file = open(path)?;
    let flags = flags as libc::c_int;
    // SAFETY: the fd is open for the call's length, and SETFLAGS reads
    // one int from `flags`, which is one
    if unsafe { libc::ioctl(file.as_raw_fd(), FS_IOC_SETFLAGS, &flags) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// No such flags off Linux.
#[cfg(not(target_os = "linux"))]
pub fn get(_path: &Path) -> io::Result<u32> {
    Err(no_flags())
}

/// No such flags off Linux.
#[cfg(not(target_os = "linux"))]
pub fn set(_path: &Path, _flags: u32) -> io::Result<()> {
    Err(no_flags())
}

#[cfg(not(target_os = "linux"))]
fn no_flags() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "no ext2 file flags on this system",
    )
}

#[cfg(target_os = "linux")]
fn open(path: &Path) -> io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
}

/// The extended attributes a file carries, by name - `user.*`,
/// `security.selinux`, and the POSIX ACLs, which live here as
/// `system.posix_acl_access` and `system.posix_acl_default`.
pub fn xattr_names(path: &Path) -> Vec<String> {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return Vec::new();
    };
    names(&c)
        .split(|b| *b == 0)
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect()
}

/// The names of `path`'s extended attributes, each ended by a NUL, the
/// way the kernel hands them over; a symlink's own, not its target's.
/// Empty where there are none or they cannot be read.
pub(crate) fn names(path: &CStr) -> Vec<u8> {
    let size = sys::list(path, &mut []);
    if size <= 0 {
        return Vec::new();
    }
    let mut buf = vec![0u8; size as usize];
    let got = sys::list(path, &mut buf);
    buf.truncate(got.max(0) as usize);
    buf
}

/// The value of one extended attribute of `path`, not following a
/// symlink.
pub(crate) fn value(path: &CStr, name: &CStr) -> Option<Vec<u8>> {
    let size = sys::get(path, name, &mut []);
    if size < 0 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let got = sys::get(path, name, &mut buf);
    if got < 0 {
        return None;
    }
    buf.truncate(got as usize);
    Some(buf)
}

/// Set an extended attribute on an open file; false where this user may
/// not or the filesystem takes none.
pub(crate) fn set_value(fd: libc::c_int, name: &CStr, value: &[u8]) -> bool {
    sys::fset(fd, name, value) == 0
}

/// The xattr calls under one spelling. Linux has an `l` variant of each
/// that leaves a symlink's target alone; macOS has a flag for that, and
/// a position, which only a resource fork uses. An empty buffer asks
/// for the size.
mod sys {
    use std::ffi::CStr;

    fn out(buf: &mut [u8]) -> *mut libc::c_void {
        if buf.is_empty() {
            std::ptr::null_mut()
        } else {
            buf.as_mut_ptr().cast()
        }
    }

    pub fn list(path: &CStr, buf: &mut [u8]) -> isize {
        let (ptr, len) = (out(buf).cast(), buf.len());
        // SAFETY: the path is NUL-terminated, and the kernel writes at
        // most `len` bytes into `ptr`, which is null when `len` is 0
        #[cfg(not(target_os = "macos"))]
        let got = unsafe { libc::llistxattr(path.as_ptr(), ptr, len) };
        // SAFETY: as above
        #[cfg(target_os = "macos")]
        let got = unsafe { libc::listxattr(path.as_ptr(), ptr, len, libc::XATTR_NOFOLLOW) };
        got
    }

    pub fn get(path: &CStr, name: &CStr, buf: &mut [u8]) -> isize {
        let (ptr, len) = (out(buf), buf.len());
        // SAFETY: as in `list`; the name is NUL-terminated too
        #[cfg(not(target_os = "macos"))]
        let got = unsafe { libc::lgetxattr(path.as_ptr(), name.as_ptr(), ptr, len) };
        // SAFETY: as above; position 0, which only a resource fork uses
        #[cfg(target_os = "macos")]
        let got = unsafe {
            libc::getxattr(
                path.as_ptr(),
                name.as_ptr(),
                ptr,
                len,
                0,
                libc::XATTR_NOFOLLOW,
            )
        };
        got
    }

    pub fn fset(fd: libc::c_int, name: &CStr, value: &[u8]) -> libc::c_int {
        let (ptr, len) = (value.as_ptr().cast(), value.len());
        // SAFETY: the kernel reads `len` bytes from `ptr`; the name is
        // NUL-terminated; a bad fd is an error, not undefined behaviour
        #[cfg(not(target_os = "macos"))]
        let rc = unsafe { libc::fsetxattr(fd, name.as_ptr(), ptr, len, 0) };
        // SAFETY: as above
        #[cfg(target_os = "macos")]
        let rc = unsafe { libc::fsetxattr(fd, name.as_ptr(), ptr, len, 0, 0) };
        rc
    }
}

/// The flags as `lsattr` writes them: a letter where one is set, a dash
/// where it is not, in [`FLAGS`]' order.
pub fn letters(flags: u32) -> String {
    FLAGS
        .iter()
        .map(|&(letter, bit, _)| if flags & bit != 0 { letter } else { '-' })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_attributes_are_listed_by_name() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("f");
        std::fs::write(&path, b"x").unwrap();
        let file = std::fs::File::open(&path).unwrap();
        use std::os::fd::AsRawFd;
        if !set_value(file.as_raw_fd(), c"user.rcmd", b"1") {
            return; // this filesystem takes no user xattrs
        }
        assert!(xattr_names(&path).contains(&"user.rcmd".to_string()));
        let c = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        assert_eq!(value(&c, c"user.rcmd").as_deref(), Some(&b"1"[..]));
        assert_eq!(value(&c, c"user.none"), None);
    }

    #[test]
    fn a_flag_set_is_a_flag_read_back() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("f");
        std::fs::write(&path, b"x").unwrap();
        let Ok(before) = get(&path) else {
            return; // this filesystem has no such flags
        };
        let nodump = 0x40;
        set(&path, before | nodump).unwrap();
        assert_ne!(get(&path).unwrap() & nodump, 0);
        assert!(letters(get(&path).unwrap()).contains('d'));
        set(&path, before).unwrap();
        assert_eq!(get(&path).unwrap() & nodump, 0);
    }
}
