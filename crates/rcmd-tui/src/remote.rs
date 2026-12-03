//! Driving a running rcmd from outside it.
//!
//! Every instance listens on a unix socket of its own; `rcmd --remote`
//! connects to one and hands it a line. That one mechanism is also the
//! plugin story: a shell script that can `cd` the panel, mark files and
//! run any action by name does not need an ABI, a runtime, or a
//! versioned interface to be a plugin - it needs a socket and the name
//! of a command, both of which are in the environment as `RCMD_SOCKET`
//! while the command runs.
//!
//! The socket lives under the user's runtime directory, 0700: anyone
//! who can reach it can already run commands as the user.
//!
//! A request is a line, and for the verbs that take a list (`panelize`,
//! `menu`) the lines after it, up to the end of what the client sends.
//! An answer is everything the server writes before it closes the
//! connection - one line, many, or for `subscribe` a stream of events
//! for as long as the client listens.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

use anyhow::{Context, Result, bail};

/// One request from a client, and where to send the answer.
pub struct Request {
    pub line: String,
    /// What came after the line: the list `panelize` and `menu` take.
    pub data: String,
    /// The answer; for `subscribe`, each event, until the client goes.
    pub reply: Sender<String>,
}

/// The verbs whose request carries a list after its line.
const TAKES_DATA: &[&str] = &["panelize", "menu"];

/// How long a client waits for a command's answer, one that does not
/// ask the user, before it is told there is none.
const REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// The verbs a person answers, not rcmd: no timeout on those.
const ASKS_THE_USER: &[&str] = &["prompt", "menu"];

fn verb(line: &str) -> &str {
    line.split_whitespace().next().unwrap_or("")
}

/// The listener, alive as long as this instance is.
pub struct Server {
    pub requests: Receiver<Request>,
    path: PathBuf,
}

impl Server {
    /// Where to reach this instance. Handed to every command rcmd runs
    /// as `RCMD_SOCKET`, which is how a script knows which of several
    /// instances asked for it.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// `$XDG_RUNTIME_DIR/rcmd`, or `/tmp/rcmd-<uid>` where there is no
/// runtime directory (a bare ssh, a cron job). Created 0700.
pub fn socket_dir() -> Result<PathBuf> {
    let dir = match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(runtime) => PathBuf::from(runtime).join("rcmd"),
        // SAFETY: getuid cannot fail and touches no memory
        None => PathBuf::from(format!("/tmp/rcmd-{}", unsafe { libc::getuid() })),
    };
    own_dir(&dir)?;
    Ok(dir)
}

/// Make `dir` (or take the one there) as a directory only we can enter.
/// In /tmp anyone can be first to a name: a directory someone else made
/// would hand them our socket, and a symlink planted there would have
/// the chmod below land on whatever it points at. Both are refused.
fn own_dir(dir: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::create_dir_all(dir).with_context(|| format!("cannot make {}", dir.display()))?;
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.is_dir() {
        bail!("{} is not a directory", dir.display());
    }
    // SAFETY: getuid cannot fail and touches no memory
    if meta.uid() != unsafe { libc::getuid() } {
        bail!("{} belongs to someone else", dir.display());
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// Where this instance's socket is, whether or not it is listening
/// yet: the name is only the process id, so it can be handed to a
/// child spawned before the listener starts.
pub fn socket_path() -> Result<PathBuf> {
    Ok(socket_dir()?.join(format!("{}.sock", std::process::id())))
}

/// Start listening. Every accepted line goes to the channel; the answer
/// the app puts back goes to the client and the connection closes, so a
/// client is one line and one answer.
pub fn serve() -> Result<Server> {
    let path = socket_path()?;
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)
        .with_context(|| format!("cannot listen on {}", path.display()))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    let (tx, requests) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            // a connection each: a subscriber, or a prompt waiting on
            // the user, must not hold up the next client
            let tx = tx.clone();
            std::thread::spawn(move || handle(stream, &tx));
        }
    });
    Ok(Server { requests, path })
}

fn handle(mut stream: UnixStream, tx: &Sender<Request>) -> Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let line = line.trim().to_string();
    let mut data = String::new();
    if TAKES_DATA.contains(&verb(&line)) {
        reader.read_to_string(&mut data)?;
    }
    let (reply, answer) = channel();
    let (subscribe, asks) = (
        verb(&line) == "subscribe",
        ASKS_THE_USER.contains(&verb(&line)),
    );
    tx.send(Request { line, data, reply })
        .map_err(|_| anyhow::anyhow!("the app has stopped listening"))?;
    if subscribe {
        // events until the client stops reading or rcmd stops sending
        for event in answer {
            if writeln!(stream, "{event}").is_err() {
                break;
            }
        }
        return Ok(());
    }
    let answer = match asks {
        // a question waits for as long as the person takes; closing it
        // unanswered is a cancel
        true => answer
            .recv()
            .unwrap_or_else(|_| "error: cancelled".to_string()),
        // anything else that never answers must not wedge the client
        false => answer
            .recv_timeout(REPLY_TIMEOUT)
            .unwrap_or_else(|_| "error: no answer".to_string()),
    };
    let _ = writeln!(stream, "{answer}");
    Ok(())
}

/// The client half: `rcmd --remote [--to PID] LINE`. Prints whatever
/// the instance answers.
pub fn send(to: Option<u32>, line: &str) -> Result<()> {
    let dir = socket_dir()?;
    let path = match to {
        Some(pid) => dir.join(format!("{pid}.sock")),
        // a command rcmd itself started was told which instance asked
        // for it, and that is the one it means
        None if std::env::var_os("RCMD_SOCKET").is_some() => {
            PathBuf::from(std::env::var_os("RCMD_SOCKET").unwrap_or_default())
        }
        None => match live_sockets(&dir)?.as_slice() {
            [] => bail!("no rcmd is running (no socket in {})", dir.display()),
            [one] => one.clone(),
            many => bail!(
                "{} instances are running - name one with --to PID: {}",
                many.len(),
                many.iter()
                    .filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        },
    };
    let mut stream =
        UnixStream::connect(&path).with_context(|| format!("cannot reach {}", path.display()))?;
    writeln!(stream, "{line}")?;
    // the list a `panelize` or a `menu` takes comes on stdin
    if TAKES_DATA.contains(&verb(line)) {
        std::io::copy(&mut std::io::stdin().lock(), &mut stream)?;
    }
    stream.shutdown(std::net::Shutdown::Write)?;
    // line by line as it comes: a subscription never ends by itself
    let mut first = true;
    let mut out = std::io::stdout().lock();
    for answer in BufReader::new(stream).lines() {
        let answer = answer?;
        if first {
            first = false;
            if let Some(err) = answer.strip_prefix("error: ") {
                bail!("{err}");
            }
            if answer == "ok" {
                continue;
            }
        }
        writeln!(out, "{answer}")?;
        out.flush()?;
    }
    Ok(())
}

/// Sockets in the directory that something is actually listening on;
/// the rest are what a crash left behind, and are cleaned up.
fn live_sockets(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir)?.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "sock") {
            continue;
        }
        match UnixStream::connect(&path) {
            Ok(_) => out.push(path),
            Err(_) => {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    out.sort();
    Ok(out)
}

#[cfg(test)]
mod dir_tests {
    use super::*;

    #[test]
    fn the_socket_directory_is_ours_or_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let fresh = tmp.path().join("rcmd-fresh");
        own_dir(&fresh).unwrap();
        let mode = std::fs::metadata(&fresh).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        // a symlink planted under the name is refused, and what it
        // points at keeps its mode
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o755)).unwrap();
        let planted = tmp.path().join("rcmd-planted");
        std::os::unix::fs::symlink(&elsewhere, &planted).unwrap();
        assert!(own_dir(&planted).is_err());
        let mode = std::fs::metadata(&elsewhere).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }
}
