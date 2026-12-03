//! Sizes: Ctrl+Space and Ctrl+X Space on directories, disk usage
//! mode, which sizes every directory and sorts by it, and the free
//! space on a panel's frame.

use super::*;

/// How old a panel's free-space figure may grow before it is asked again.
const FREE_SPACE_AGE: Duration = Duration::from_secs(3);

/// A running Ctrl+Space directory-size scan.
/// A panel's order: what disk usage mode keeps of the one it replaces,
/// to put it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Order {
    pub key: rcmd_core::panel::SortKey,
    pub reverse: bool,
    pub mix_dirs: bool,
    pub use_groups: bool,
}

impl Order {
    /// The order `panel` has now.
    fn of(panel: &rcmd_core::panel::Panel) -> Order {
        Order {
            key: panel.sort_key,
            reverse: panel.sort_reverse,
            mix_dirs: panel.mix_dirs,
            use_groups: panel.use_groups,
        }
    }

    /// Give `panel` this order back.
    fn restore(self, panel: &mut rcmd_core::panel::Panel) {
        panel.sort_key = self.key;
        panel.sort_reverse = self.reverse;
        panel.mix_dirs = self.mix_dirs;
        panel.use_groups = self.use_groups;
    }
}

pub(super) struct DuJob {
    rx: std::sync::mpsc::Receiver<(u64, u64)>,
    panel: Side,
    cwd: PathBuf,
    name: std::ffi::OsString,
    /// Where the entry was in the listing when the scan began: a guess,
    /// checked against the name, since the panel may have changed.
    at: usize,
}

/// One directory waiting for its size: where it is in the listing, and
/// its name.
pub(super) type DuNext = (usize, std::ffi::OsString);

/// (free, total) bytes of the filesystem holding `path`.
#[cfg(unix)]
fn free_space(path: &Path) -> Option<(u64, u64)> {
    let vfs = rcmd_core::statvfs(path).ok()?;
    let frsize = vfs.f_frsize as u64;
    Some((vfs.f_bavail as u64 * frsize, vfs.f_blocks as u64 * frsize))
}

#[cfg(not(unix))]
fn free_space(_path: &Path) -> Option<(u64, u64)> {
    None
}

impl App {
    /// Ctrl+Space: recursive size of the selected directory, computed in
    /// the background and written into the Size column when done.
    pub(super) fn dir_size(&mut self) {
        if self.du.is_some() {
            self.status = Some(" a size scan is already running ".into());
            return;
        }
        let panel = &self.panels[self.active];
        let Some(entry) = panel.selected() else {
            return;
        };
        if !entry.is_dir() || entry.is_parent() {
            self.status = Some(" not a directory ".into());
            return;
        }
        let next = (panel.cursor, entry.name.clone());
        self.start_du(next);
        self.panel().move_down();
    }

    /// Every directory in the panel, one after the other. Total
    /// Commander does the whole listing in one keystroke; the scans are
    /// still one at a time, which is what the disk wants anyway.
    pub(super) fn dir_size_all(&mut self) {
        if self.du.is_some() {
            self.status = Some(" a size scan is already running ".into());
            return;
        }
        let mut names: std::collections::VecDeque<DuNext> = self.panels[self.active]
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.is_dir() && !entry.is_parent())
            .map(|(at, entry)| (at, entry.name.clone()))
            .collect();
        let Some(first) = names.pop_front() else {
            self.status = Some(" no directories here ".into());
            return;
        };
        self.du_queue = names;
        self.start_du(first);
    }

    /// Start one scan, wherever it came from.
    fn start_du(&mut self, (at, name): DuNext) {
        let panel = &self.panels[self.active];
        let cwd = panel.cwd.clone();
        let rx = if panel.is_local() {
            fsops::spawn_dir_size(cwd.join(&name))
        } else {
            // sftp and archive panels size through their provider
            fsops::spawn_dir_size_fs(panel.fs.clone(), cwd.join(&name))
        };
        self.du = Some(DuJob {
            rx,
            panel: self.active,
            cwd,
            name,
            at,
        });
    }

    pub(super) fn drain_du(&mut self) {
        let Some(du) = self.du.as_ref() else { return };
        match du.rx.try_recv() {
            Ok((files, bytes)) => {
                // the last size arrives with nothing else moving: it
                // has to ask for the frame that shows it
                self.dirty = true;
                let du = self.du.take().expect("du present");
                let panel = &mut self.panels[du.panel];
                if panel.cwd == du.cwd {
                    // where it was, unless the listing has changed since;
                    // a scan for it then
                    let at = match panel.entries.get(du.at) {
                        Some(entry) if entry.name == du.name => Some(du.at),
                        _ => panel.entries.iter().position(|e| e.name == du.name),
                    };
                    if let Some(entry) = at.and_then(|at| panel.entries.get_mut(at)) {
                        entry.size = bytes;
                    }
                }
                self.du_cache.insert(du.cwd.join(&du.name), bytes);
                // sorted once, by every size, when the last is in: a sort
                // per size was a sort per directory, and moved the
                // places the rest of the queue was going to look
                if self.du_mode[du.panel].is_some()
                    && panel.cwd == du.cwd
                    && self.du_queue.is_empty()
                {
                    panel.resort();
                }
                self.status = Some(match self.du_queue.len() {
                    0 => format!(
                        " {}: {bytes} bytes in {files} file(s) ",
                        du.name.to_string_lossy()
                    ),
                    left => format!(" sizing… {left} to go "),
                });
                // ...and on to the next one, where a whole listing was
                // asked for - unless the panel has moved on, when the
                // names left are another directory's
                if self.panels[du.panel].cwd != du.cwd {
                    self.du_queue.clear();
                }
                if let Some(next) = self.du_queue.pop_front() {
                    let was = self.active;
                    self.active = du.panel;
                    self.start_du(next);
                    self.active = was;
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.status = Some(" sizing… ".into());
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.du = None,
        }
    }

    /// Disk usage mode on or off for the active panel.
    pub(super) fn toggle_disk_usage(&mut self) {
        let side = self.active;
        let panel = &mut self.panels[side];
        match self.du_mode[side].take() {
            Some(was) => {
                was.restore(panel);
                panel.resort();
                self.status = Some(" disk usage off ".into());
            }
            None => {
                self.du_mode[side] = Some(Order::of(panel));
                // biggest first, directories among the files, and no
                // group keeping a big one down
                panel.sort_key = rcmd_core::panel::SortKey::Size;
                panel.sort_reverse = true;
                panel.mix_dirs = true;
                panel.use_groups = false;
                panel.resort();
                self.du_seen[side] = None;
                self.status = Some(" disk usage: sizing every directory… ".into());
            }
        }
    }

    /// In disk usage mode: fill in the sizes the cache has, and size the
    /// rest, whenever a panel's directory is not the one it was.
    pub(super) fn du_tick(&mut self) {
        for side in Side::BOTH {
            if self.du_mode[side].is_none() {
                continue;
            }
            let panel = &self.panels[side];
            if panel.is_loading() || self.du_seen[side].as_ref() == Some(&panel.cwd) {
                continue;
            }
            // one scan at a time, shared with C-space and C-x space
            if self.du.is_some() || !self.du_queue.is_empty() {
                continue;
            }
            self.du_seen[side] = Some(self.panels[side].cwd.clone());
            let cwd = self.panels[side].cwd.clone();
            let mut missing = std::collections::HashSet::new();
            for entry in self.panels[side].entries.iter_mut() {
                if !entry.is_dir() || entry.is_parent() {
                    continue;
                }
                match self.du_cache.get(&cwd.join(&entry.name)) {
                    Some(&bytes) => entry.size = bytes,
                    None => {
                        missing.insert(entry.name.clone());
                    }
                }
            }
            self.panels[side].resort();
            self.dirty = true;
            // where each is once sorted by the sizes known so far
            let mut queue: std::collections::VecDeque<DuNext> = self.panels[side]
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| missing.contains(&e.name))
                .map(|(at, e)| (at, e.name.clone()))
                .collect();
            let Some(first) = queue.pop_front() else {
                continue;
            };
            self.du_queue = queue;
            let was = self.active;
            self.active = side;
            self.start_du(first);
            self.active = was;
        }
    }

    /// Keep the free-space cache fresh: per local panel, re-measure when
    /// the directory changed or the last figure is older than 3 s.
    pub(super) fn disk_tick(&mut self) {
        for side in Side::BOTH {
            let panel = &self.panels[side];
            if !panel.is_local() {
                self.disk[side] = None;
                continue;
            }
            let stale = match &self.disk[side] {
                Some((dir, at, _)) => dir != &panel.cwd || at.elapsed() > FREE_SPACE_AGE,
                None => true,
            };
            if stale {
                let now = Some((panel.cwd.clone(), Instant::now(), free_space(&panel.cwd)));
                // only a changed figure is worth a frame; the clock
                // ticking over is not
                if now.as_ref().map(|(dir, _, free)| (dir, free))
                    != self.disk[side].as_ref().map(|(dir, _, free)| (dir, free))
                {
                    self.dirty = true;
                }
                self.disk[side] = now;
            }
        }
    }
}
