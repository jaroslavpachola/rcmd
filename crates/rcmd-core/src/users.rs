//! Who a uid or gid belongs to. The lookup goes through NSS, so
//! whatever the system knows about (LDAP, SSSD) answers too, and every
//! answer is cached: a listing asks for the same handful of ids once
//! per row.

pub fn user_name(uid: u32) -> String {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<u32, String>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().unwrap().get(&uid) {
        return hit.clone();
    }
    let name = lookup_name(uid, true).unwrap_or_else(|| uid.to_string());
    cache.lock().unwrap().insert(uid, name.clone());
    name
}

pub fn group_name(gid: u32) -> String {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<u32, String>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().unwrap().get(&gid) {
        return hit.clone();
    }
    let name = lookup_name(gid, false).unwrap_or_else(|| gid.to_string());
    cache.lock().unwrap().insert(gid, name.clone());
    name
}

fn lookup_name(id: u32, user: bool) -> Option<String> {
    with_buffer(|buf| {
        let name = if user {
            // SAFETY: `pwd` is plain data the call fills in, `buf` is ours
            // and its length is the one passed, and `out` is read only
            // after the call says it filled `pwd`.
            let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
            let mut out: *mut libc::passwd = std::ptr::null_mut();
            let rc = unsafe {
                libc::getpwuid_r(id, &mut pwd, buf.as_mut_ptr().cast(), buf.len(), &mut out)
            };
            if rc != 0 {
                return Err(rc);
            }
            (!out.is_null()).then_some(pwd.pw_name)
        } else {
            // SAFETY: as above, for the group.
            let mut grp: libc::group = unsafe { std::mem::zeroed() };
            let mut out: *mut libc::group = std::ptr::null_mut();
            let rc = unsafe {
                libc::getgrgid_r(id, &mut grp, buf.as_mut_ptr().cast(), buf.len(), &mut out)
            };
            if rc != 0 {
                return Err(rc);
            }
            (!out.is_null()).then_some(grp.gr_name)
        };
        // SAFETY: a found entry's name is a NUL-terminated string inside
        // `buf`, which is still alive here.
        Ok(name.map(|name| {
            unsafe { std::ffi::CStr::from_ptr(name) }
                .to_string_lossy()
                .into_owned()
        }))
    })
}

/// The uid a user name has, through NSS as [`user_name`] goes the other
/// way.
pub fn uid_of(name: &str) -> Option<u32> {
    let name = std::ffi::CString::new(name).ok()?;
    with_buffer(|buf| {
        // SAFETY: as in `lookup_name`; `name` is NUL-terminated and alive.
        let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
        let mut out: *mut libc::passwd = std::ptr::null_mut();
        let rc = unsafe {
            libc::getpwnam_r(
                name.as_ptr(),
                &mut pwd,
                buf.as_mut_ptr().cast(),
                buf.len(),
                &mut out,
            )
        };
        match rc {
            0 => Ok((!out.is_null()).then_some(pwd.pw_uid)),
            rc => Err(rc),
        }
    })
}

/// The gid a group name has.
pub fn gid_of(name: &str) -> Option<u32> {
    let name = std::ffi::CString::new(name).ok()?;
    with_buffer(|buf| {
        // SAFETY: as in `lookup_name`; `name` is NUL-terminated and alive.
        let mut grp: libc::group = unsafe { std::mem::zeroed() };
        let mut out: *mut libc::group = std::ptr::null_mut();
        let rc = unsafe {
            libc::getgrnam_r(
                name.as_ptr(),
                &mut grp,
                buf.as_mut_ptr().cast(),
                buf.len(),
                &mut out,
            )
        };
        match rc {
            0 => Ok((!out.is_null()).then_some(grp.gr_gid)),
            rc => Err(rc),
        }
    })
}

/// Run a `get*_r` lookup with a buffer that grows until the entry fits.
/// A group's member list goes into the buffer with its name, and a big
/// LDAP or SSSD group does not fit in a few kilobytes: the call says
/// ERANGE, and with a fixed buffer the group showed as its number and
/// chown by its name failed. `call` returns the error number it got.
fn with_buffer<T>(mut call: impl FnMut(&mut [u8]) -> Result<Option<T>, i32>) -> Option<T> {
    let mut len = 4096;
    loop {
        let mut buf = vec![0u8; len];
        match call(&mut buf) {
            Ok(found) => return found,
            // 16 MB is past any real entry: a lookup still short of room
            // there is not going to fit
            Err(libc::ERANGE) if len < 1 << 24 => len *= 4,
            Err(_) => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lookup_too_big_for_the_buffer_is_asked_again_in_a_bigger_one() {
        let mut sizes = Vec::new();
        let found = with_buffer(|buf| {
            sizes.push(buf.len());
            match buf.len() < 100_000 {
                true => Err(libc::ERANGE),
                false => Ok(Some("a big group")),
            }
        });
        assert_eq!(found, Some("a big group"));
        assert_eq!(sizes, [4096, 16384, 65536, 262_144]);
        // any other error is an answer, and never a loop
        assert_eq!(with_buffer::<()>(|_| Err(libc::EIO)), None);
        assert_eq!(with_buffer::<()>(|_| Err(libc::ERANGE)), None);
    }

    #[test]
    fn root_is_found_both_ways() {
        assert_eq!(user_name(0), "root");
        assert_eq!(uid_of("root"), Some(0));
        // group 0 is root on Linux and wheel on macOS and the BSDs
        let group = group_name(0);
        assert!(group == "root" || group == "wheel", "{group}");
        assert_eq!(gid_of(&group), Some(0));
        assert_eq!(uid_of("no-such-user-rcmd"), None);
    }
}
