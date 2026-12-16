//! Who a uid or gid belongs to. The lookup goes through NSS, so
//! whatever the system knows about (LDAP, SSSD) answers too, and every
//! answer is cached: a listing asks for the same handful of ids once
//! per row.

pub fn user_name(uid: u32) -> String {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<u32, String>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&uid)
    {
        return hit.clone();
    }
    let name = lookup_name(uid, true).unwrap_or_else(|| uid.to_string());
    cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(uid, name.clone());
    name
}

pub fn group_name(gid: u32) -> String {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<u32, String>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&gid)
    {
        return hit.clone();
    }
    let name = lookup_name(gid, false).unwrap_or_else(|| gid.to_string());
    cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(gid, name.clone());
    name
}

fn lookup_name(id: u32, user: bool) -> Option<String> {
    with_buffer(|buf| {
        let name = if user {
            // SAFETY: a plain C struct the call fills in; all zeroes is a value
            let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
            let mut out: *mut libc::passwd = std::ptr::null_mut();
            // SAFETY: `buf` is ours and its length is the one passed, and
            // `out` is read only after the call says it filled `pwd`
            let rc = unsafe {
                libc::getpwuid_r(id, &mut pwd, buf.as_mut_ptr().cast(), buf.len(), &mut out)
            };
            if rc != 0 {
                return Err(rc);
            }
            (!out.is_null()).then_some(pwd.pw_name)
        } else {
            // SAFETY: a plain C struct the call fills in; all zeroes is a value
            let mut grp: libc::group = unsafe { std::mem::zeroed() };
            let mut out: *mut libc::group = std::ptr::null_mut();
            // SAFETY: as for getpwuid_r above
            let rc = unsafe {
                libc::getgrgid_r(id, &mut grp, buf.as_mut_ptr().cast(), buf.len(), &mut out)
            };
            if rc != 0 {
                return Err(rc);
            }
            (!out.is_null()).then_some(grp.gr_name)
        };
        Ok(name.map(|name| {
            // SAFETY: a found entry's name is a NUL-terminated string
            // inside `buf`, which is still alive here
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
        // SAFETY: a plain C struct the call fills in; all zeroes is a value
        let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
        let mut out: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: as in `lookup_name`; `name` is NUL-terminated and alive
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
        // SAFETY: a plain C struct the call fills in; all zeroes is a value
        let mut grp: libc::group = unsafe { std::mem::zeroed() };
        let mut out: *mut libc::group = std::ptr::null_mut();
        // SAFETY: as in `lookup_name`; `name` is NUL-terminated and alive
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

/// `user[:group]` → numeric ids for chown; either side may be empty
/// ("leave unchanged") or numeric. On remote panels (`numeric_only`)
/// names cannot be resolved - the server's passwd is not ours.
pub fn parse_owner_spec(
    spec: &str,
    numeric_only: bool,
) -> Result<(Option<u32>, Option<u32>), String> {
    let (user, group) = match spec.split_once(':') {
        Some((u, g)) => (u.trim(), g.trim()),
        None => (spec.trim(), ""),
    };
    let resolve = |name: &str, is_user: bool| -> Result<Option<u32>, String> {
        if name.is_empty() {
            return Ok(None);
        }
        if let Ok(id) = name.parse::<u32>() {
            return Ok(Some(id));
        }
        if numeric_only {
            return Err(format!("'{name}': numeric ids only on a remote panel"));
        }
        match is_user {
            true => uid_of(name),
            false => gid_of(name),
        }
        .ok_or_else(|| {
            format!(
                "unknown {} '{name}'",
                if is_user { "user" } else { "group" }
            )
        })
        .map(Some)
    };
    Ok((resolve(user, true)?, resolve(group, false)?))
}

/// Every user the system will name, id and name, sorted by name.
/// `getpwent` rather than reading /etc/passwd, so whatever NSS knows
/// about (LDAP, SSSD) is in the list too. Capped: a directory service
/// can hand back a great many, and a pick list is not the place to meet
/// them all.
///
/// `getpwent`'s place in the list is the process's, not the caller's:
/// two threads walking it at once would each see part of it. rcmd asks
/// from the UI thread only, for the chown dialog.
pub fn all_users() -> Vec<(u32, String)> {
    let mut out = Vec::new();
    // SAFETY: setpwent, getpwent and endpwent take nothing of ours
    unsafe { libc::setpwent() };
    while out.len() < LIST_CAP {
        // SAFETY: as above; the entry it returns lives in libc's static
        // storage until the next call, and is read before then
        let entry = unsafe { libc::getpwent() };
        // SAFETY: a non-null entry is a whole passwd, its name a
        // NUL-terminated string
        let Some((id, name)) = (unsafe { entry.as_ref() })
            .map(|e| (e.pw_uid, unsafe { std::ffi::CStr::from_ptr(e.pw_name) }))
        else {
            break;
        };
        out.push((id, name.to_string_lossy().into_owned()));
    }
    // SAFETY: as for setpwent
    unsafe { libc::endpwent() };
    finish_list(out)
}

/// The same for groups.
pub fn all_groups() -> Vec<(u32, String)> {
    let mut out = Vec::new();
    // SAFETY: setgrent, getgrent and endgrent take nothing of ours
    unsafe { libc::setgrent() };
    while out.len() < LIST_CAP {
        // SAFETY: as above; the entry it returns lives in libc's static
        // storage until the next call, and is read before then
        let entry = unsafe { libc::getgrent() };
        // SAFETY: a non-null entry is a whole group, its name a
        // NUL-terminated string
        let Some((id, name)) = (unsafe { entry.as_ref() })
            .map(|e| (e.gr_gid, unsafe { std::ffi::CStr::from_ptr(e.gr_name) }))
        else {
            break;
        };
        out.push((id, name.to_string_lossy().into_owned()));
    }
    // SAFETY: as for setgrent
    unsafe { libc::endgrent() };
    finish_list(out)
}

/// The most [`all_users`] and [`all_groups`] list.
const LIST_CAP: usize = 4096;

/// Sorted by name, one row per name - NSS can hand the same account
/// back twice when two sources carry it.
fn finish_list(mut list: Vec<(u32, String)>) -> Vec<(u32, String)> {
    list.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
    list.dedup_by(|a, b| a.1 == b.1 && a.0 == b.0);
    list
}

/// Run a `get*_r` lookup with a buffer that grows until the entry fits.
/// A group's member list goes into the buffer with its name, and a big
/// LDAP or SSSD group does not fit in a few kilobytes: the call says
/// ERANGE, and with a fixed buffer the group showed as its number and
/// chown by its name failed. `call` returns the error number it got.
fn with_buffer<T>(mut call: impl FnMut(&mut [u8]) -> Result<Option<T>, i32>) -> Option<T> {
    // enough for any local entry; four times more each time it is not
    const FIRST: usize = 4096;
    // past any real entry: a lookup still short of room there is not
    // going to fit
    const LAST: usize = 1 << 24;
    let mut len = FIRST;
    loop {
        let mut buf = vec![0u8; len];
        match call(&mut buf) {
            Ok(found) => return found,
            Err(libc::ERANGE) if len < LAST => len *= 4,
            Err(_) => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_spec_parsing() {
        assert_eq!(parse_owner_spec("0:0", true), Ok((Some(0), Some(0))));
        assert_eq!(parse_owner_spec("1000", true), Ok((Some(1000), None)));
        assert_eq!(parse_owner_spec(":5", true), Ok((None, Some(5))));
        assert_eq!(parse_owner_spec("", true), Ok((None, None)));
        assert!(parse_owner_spec("alice", true).is_err()); // names need local passwd
        assert_eq!(parse_owner_spec("root:", false), Ok((Some(0), None)));
        assert!(parse_owner_spec("no-such-user-xyz", false).is_err());
    }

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
