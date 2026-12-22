//! Being told to end: SIGTERM, and the SIGHUP of a terminal that closes.
//!
//! The handler only notes which one came. The loops that wait - the
//! panels', the subshell session's, a running command's, the window's -
//! ask [`ended`] on every pass and leave the way F10 does, so the state
//! is saved and the terminal put back; [`pass_on`] then ends the process
//! by that same signal, which is what its parent expects to see.
//!
//! A loop that is stuck in something never asks. Without a handler the
//! signal would have ended it, so it still does: a thread waits for the
//! signal too, and ends the process if nobody has asked in [`GRACE`].
//!
//! A static, because a signal is sent to the process and to no `App` in
//! particular.

use std::io::Read as _;
use std::os::fd::IntoRawFd as _;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::Duration;

/// How long a signal waits to be noticed: longer than any loop's own
/// wait, shorter than the patience of whoever sent it.
const GRACE: Duration = Duration::from_secs(5);

/// The first of the signals that came; 0 = none yet.
static ENDED: AtomicI32 = AtomicI32::new(0);

/// A loop has seen it, and is on its way out.
static NOTICED: AtomicBool = AtomicBool::new(false);

/// The end of the pipe the handler wakes the waiting thread by; -1 = none.
static WAKE: AtomicI32 = AtomicI32::new(-1);

/// Async-signal-safe: atomics and one `write`, no allocation, no lock.
/// The write is made once, into an empty pipe, so it neither blocks nor
/// fails, and errno stays as the interrupted code left it.
extern "C" fn note(signal: libc::c_int) {
    let first = ENDED
        .compare_exchange(0, signal, Ordering::Relaxed, Ordering::Relaxed)
        .is_ok();
    let wake = WAKE.load(Ordering::Relaxed);
    if first && wake >= 0 {
        // SAFETY: writes one byte from a buffer of one; `wake` is never closed
        unsafe { libc::write(wake, [0u8].as_ptr().cast(), 1) };
    }
}

/// The thread that ends the process when nobody else does.
fn watch_for_stuck() {
    let Ok((mut woken, wake)) = std::io::pipe() else {
        return;
    };
    WAKE.store(wake.into_raw_fd(), Ordering::Relaxed);
    std::thread::spawn(move || {
        let _ = woken.read(&mut [0u8]);
        std::thread::sleep(GRACE);
        if !NOTICED.load(Ordering::Relaxed) {
            pass_on();
        }
    });
}

/// Take SIGTERM and SIGHUP over. One that is ignored stays so: that is
/// what `nohup rcmd` asked for.
pub fn install() {
    watch_for_stuck();
    for signal in [libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: a plain C struct; all zeroes is a value sigaction overwrites
        let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
        // SAFETY: a null new action only reads the current one into `old`
        unsafe { libc::sigaction(signal, std::ptr::null(), &mut old) };
        if old.sa_sigaction == libc::SIG_IGN {
            continue;
        }
        // SAFETY: all zeroes is a value, an empty mask among it
        let mut new: libc::sigaction = unsafe { std::mem::zeroed() };
        new.sa_sigaction = note as *const () as libc::sighandler_t;
        // the loops look for themselves: no read in some library has to
        // fail with EINTR for them to notice
        new.sa_flags = libc::SA_RESTART;
        // SAFETY: `new` is whole, and `note` is async-signal-safe
        unsafe { libc::sigaction(signal, &new, std::ptr::null_mut()) };
    }
}

/// Whether rcmd has been told to end. Who asks and hears yes must leave.
pub fn ended() -> bool {
    let ended = ENDED.load(Ordering::Relaxed) != 0;
    if ended {
        NOTICED.store(true, Ordering::Relaxed);
    }
    ended
}

/// End the process by the signal that asked for it, once everything is
/// saved and put back; returns if none did.
pub fn pass_on() {
    let signal = ENDED.load(Ordering::Relaxed);
    if signal != 0 {
        // SAFETY: the default action, for a signal `note` was called with
        unsafe { libc::signal(signal, libc::SIG_DFL) };
        // SAFETY: raise takes any signal number
        unsafe { libc::raise(signal) };
    }
}
