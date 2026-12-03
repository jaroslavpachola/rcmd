//! A job's state on the UI side: its progress, its rate and time left,
//! and the question it is waiting on.

use super::*;

pub enum Ask {
    /// MC's overwrite prompt: what is on each side, and what may be
    /// done about it. `can_append` is false unless both sides are local
    /// files - Append and Reget have nothing to open otherwise.
    Overwrite {
        path: PathBuf,
        src: FileFacts,
        dst: FileFacts,
        can_append: bool,
    },
    Error {
        path: PathBuf,
        message: String,
    },
}

/// The overwrite buttons, in MC's two groups: what to do with *this*
/// file, then what to do with every remaining one.
const OVERWRITE_BUTTONS: &[&str] = &[
    "Overwrite",
    "Append",
    "Reget",
    "Skip",
    "All",
    "Update",
    "Size differs",
    "None",
    "Abort",
];
const OVERWRITE_REPLIES: &[ExistsReply] = &[
    ExistsReply::Overwrite,
    ExistsReply::Append,
    ExistsReply::Reget,
    ExistsReply::Skip,
    ExistsReply::OverwriteAll,
    ExistsReply::UpdateAll,
    ExistsReply::SizeDiffersAll,
    ExistsReply::SkipAll,
    ExistsReply::Abort,
];
/// The same without Append and Reget, for a target that is not a local
/// file.
const OVERWRITE_BUTTONS_PLAIN: &[&str] = &[
    "Overwrite",
    "Skip",
    "All",
    "Update",
    "Size differs",
    "None",
    "Abort",
];
const OVERWRITE_REPLIES_PLAIN: &[ExistsReply] = &[
    ExistsReply::Overwrite,
    ExistsReply::Skip,
    ExistsReply::OverwriteAll,
    ExistsReply::UpdateAll,
    ExistsReply::SizeDiffersAll,
    ExistsReply::SkipAll,
    ExistsReply::Abort,
];

impl Ask {
    pub fn buttons(&self) -> &'static [&'static str] {
        match self {
            Ask::Overwrite {
                can_append: true, ..
            } => OVERWRITE_BUTTONS,
            Ask::Overwrite { .. } => OVERWRITE_BUTTONS_PLAIN,
            Ask::Error { .. } => &["Retry", "Skip", "Skip all", "Abort"],
        }
    }

    /// How many buttons go on each drawn row. MC keeps "this file" and
    /// "all files" apart, and Abort on a line of its own.
    pub fn button_rows(&self) -> &'static [usize] {
        match self {
            Ask::Overwrite {
                can_append: true, ..
            } => &[4, 4, 1],
            Ask::Overwrite { .. } => &[2, 4, 1],
            Ask::Error { .. } => &[4],
        }
    }

    /// Up/Down between the rows, keeping the column where it fits.
    pub fn step_row(&self, button: usize, delta: isize) -> usize {
        let rows = self.button_rows();
        let mut start = 0;
        for (r, len) in rows.iter().enumerate() {
            if button < start + len {
                let column = button - start;
                let target = (r as isize + delta).rem_euclid(rows.len() as isize) as usize;
                let target_start: usize = rows[..target].iter().sum();
                return target_start + column.min(rows[target] - 1);
            }
            start += len;
        }
        button
    }

    fn reply(&self, button: usize) -> Answer {
        match self {
            Ask::Overwrite {
                can_append: true, ..
            } => Answer::Exists(OVERWRITE_REPLIES[button]),
            Ask::Overwrite { .. } => Answer::Exists(OVERWRITE_REPLIES_PLAIN[button]),
            Ask::Error { .. } => Answer::Error(
                [
                    ErrorReply::Retry,
                    ErrorReply::Skip,
                    ErrorReply::SkipAll,
                    ErrorReply::Abort,
                ][button],
            ),
        }
    }

    /// Skip this one (or `all` from here on), in this question's terms.
    fn skip(&self, all: bool) -> Answer {
        match (self, all) {
            (Ask::Overwrite { .. }, false) => Answer::Exists(ExistsReply::Skip),
            (Ask::Overwrite { .. }, true) => Answer::Exists(ExistsReply::SkipAll),
            (Ask::Error { .. }, false) => Answer::Error(ErrorReply::Skip),
            (Ask::Error { .. }, true) => Answer::Error(ErrorReply::SkipAll),
        }
    }

    /// Stop the job, in this question's terms.
    fn abort(&self) -> Answer {
        match self {
            Ask::Overwrite { .. } => Answer::Exists(ExistsReply::Abort),
            Ask::Error { .. } => Answer::Error(ErrorReply::Abort),
        }
    }
}

impl Job {
    /// Fold a fresh byte count into the smoothed throughput. Samples
    /// closer together than half a second are ignored: over a few
    /// milliseconds the arithmetic says either zero or gigabytes.
    pub fn sample_rate(&mut self, bytes_done: u64) {
        let (when, bytes) = self.rate_mark;
        let elapsed = when.elapsed().as_secs_f64();
        if elapsed < 0.25 {
            return;
        }
        let sample = bytes_done.saturating_sub(bytes) as f64 / elapsed;
        // the first reading stands on its own; later ones ease in
        self.rate = if self.rate == 0.0 {
            sample
        } else {
            self.rate * 0.6 + sample * 0.4
        };
        self.rate_mark = (Instant::now(), bytes_done);
    }

    /// Throughput to show. Before the first window closes there is no
    /// sample yet, so the average since the job started stands in - the
    /// first seconds of a copy are exactly when someone is looking.
    pub fn rate(&self) -> f64 {
        if self.rate > 0.0 {
            return self.rate;
        }
        let elapsed = self.started.elapsed().as_secs_f64();
        if elapsed > 0.05 {
            self.bytes_done as f64 / elapsed
        } else {
            0.0
        }
    }

    /// Seconds left at the current rate, once there is enough to say.
    pub fn eta(&self) -> Option<f64> {
        let left = self.total_bytes.checked_sub(self.bytes_done)?;
        let rate = self.rate();
        (rate > 1.0 && self.total_bytes > 0).then(|| left as f64 / rate)
    }
}

pub struct Job {
    pub handle: JobHandle,
    pub title: String,
    pub total_files: u64,
    pub total_bytes: u64,
    pub files_done: u64,
    pub bytes_done: u64,
    pub current: PathBuf,
    /// Bytes done and total for the file in hand; 0/0 for an operation
    /// that moves whole items rather than bytes.
    pub file_done: u64,
    pub file_total: u64,
    /// Throughput in bytes per second, smoothed - a raw sample jumps
    /// around too much to read while it is changing.
    pub rate: f64,
    /// The last sample the rate was taken from.
    pub(super) rate_mark: (Instant, u64),
    /// When the job started, so the very first seconds can still quote
    /// an average instead of nothing at all.
    pub(super) started: Instant,
    pub ask: Option<Ask>,
    pub button: usize,
    pub(super) src_panel: usize,
    /// Running detached ('b' in the progress dialog): the dialog is
    /// hidden, the panels stay interactive, asks pull it back up.
    pub background: bool,
    /// Every clean move this job made, in the order it made them: the
    /// record `C-x u` puts back. Empty for everything that is not a
    /// move, which is what makes those operations un-undoable rather
    /// than wrongly undoable.
    pub(super) moved: Vec<(PathBuf, PathBuf)>,
    /// What went to the trash, and what came back out of it: the same
    /// kind of record, for an F8 and for a restore.
    pub(super) trashed: Vec<PathBuf>,
    pub(super) restored: Vec<PathBuf>,
    /// What the job writes to - a device, or a server - for the queue:
    /// a queued job starts once no other job writes there. `None` for
    /// the jobs that are not copies or moves.
    pub device: Option<String>,
    /// What the job left alone, and why - the report C-x r shows.
    pub(super) skips: Vec<(PathBuf, String)>,
    /// A checksum check, where the count that did not match is the
    /// answer rather than a footnote about skipping.
    pub(super) checking: bool,
}

/// How long a job has to run before it is worth a notice when it ends.
pub const NOTIFY_AFTER: Duration = Duration::from_secs(10);

/// The desktop-notice escape for the terminal rcmd runs in, or nothing
/// where none is known to take one - an unknown OSC is ignored by most
/// terminals, but not by all, and a bell is enough there. kitty has its
/// own (99); foot, urxvt and Ghostty take 777; iTerm2, WezTerm, ConEmu
/// and Windows Terminal take 9.
fn notice_escape(text: &str) -> String {
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    let term = std::env::var("TERM").unwrap_or_default();
    let program = std::env::var("TERM_PROGRAM").unwrap_or_default();
    if std::env::var_os("TMUX").is_some() || term.starts_with("screen") {
        // a multiplexer eats OSC it does not know; the bell gets through
        return String::new();
    }
    if term == "xterm-kitty" {
        format!("\x1b]99;;{text}\x1b\\")
    } else if term.starts_with("foot") || term.starts_with("rxvt-unicode") || program == "ghostty" {
        format!("\x1b]777;notify;rcmd;{text}\x1b\\")
    } else if matches!(program.as_str(), "iTerm.app" | "WezTerm")
        || std::env::var_os("WT_SESSION").is_some()
        || std::env::var_os("ConEmuPID").is_some()
    {
        format!("\x1b]9;{text}\x07")
    } else {
        String::new()
    }
}

impl App {
    /// Ring for the jobs that finished since the last frame: the bell
    /// always - it reaches the user through tmux and ssh - and a
    /// desktop notice in the terminals known to pass one on.
    pub(super) fn ring_notices(&mut self) {
        if self.notices.is_empty() {
            return;
        }
        use std::io::Write;
        let mut out = std::io::stdout();
        for notice in std::mem::take(&mut self.notices) {
            let _ = write!(out, "\x07{}", notice_escape(&notice));
        }
        let _ = out.flush();
    }

    pub fn fg_job(&self) -> Option<&Job> {
        self.jobs.iter().find(|j| !j.background)
    }

    fn fg_job_mut(&mut self) -> Option<&mut Job> {
        self.jobs.iter_mut().find(|j| !j.background)
    }

    /// Let each queued job begin whose device nothing ahead of it is
    /// writing to - in the order they were queued, so the first one
    /// released keeps the rest waiting.
    pub(super) fn release_queued(&mut self) {
        for i in 0..self.jobs.len() {
            if !self.jobs[i].handle.is_held() {
                continue;
            }
            let device = &self.jobs[i].device;
            let busy =
                device.is_some()
                    && self.jobs.iter().enumerate().any(|(j, other)| {
                        j != i && !other.handle.is_held() && other.device == *device
                    });
            if !busy {
                self.jobs[i].handle.release();
            }
        }
    }

    pub(super) fn drain_job(&mut self) {
        self.release_queued();
        let confirm_overwrite = self.config.confirm_overwrite;
        let mut any_done = false;
        let mut i = 0;
        while i < self.jobs.len() {
            let job = &mut self.jobs[i];
            let mut done = None;
            while let Ok(event) = job.handle.events.try_recv() {
                match event {
                    JobEvent::Total { files, bytes } => {
                        job.total_files = files;
                        job.total_bytes = bytes;
                    }
                    JobEvent::Progress {
                        files_done,
                        bytes_done,
                        current,
                        file_done,
                        file_total,
                    } => {
                        job.files_done = files_done;
                        job.bytes_done = bytes_done;
                        job.current = current;
                        job.file_done = file_done;
                        job.file_total = file_total;
                        job.sample_rate(bytes_done);
                    }
                    JobEvent::AskOverwrite {
                        path,
                        src,
                        dst,
                        can_append,
                    } => {
                        if !confirm_overwrite {
                            // the user turned the question off: answer it
                            // once, for every remaining file in this job
                            job.handle.answer(Answer::Exists(ExistsReply::OverwriteAll));
                            continue;
                        }
                        job.ask = Some(Ask::Overwrite {
                            path,
                            src,
                            dst,
                            can_append,
                        });
                        job.button = 0;
                        // a question pulls a background job back up
                        job.background = false;
                    }
                    JobEvent::Moved { from, to } => job.moved.push((from, to)),
                    JobEvent::Trashed { path } => job.trashed.push(path),
                    JobEvent::Restored { path } => job.restored.push(path),
                    JobEvent::AskError { path, message } => {
                        job.ask = Some(Ask::Error { path, message });
                        job.button = 0;
                        job.background = false;
                    }
                    JobEvent::Skipped { path, reason } => {
                        // a report is for reading: past this it is noise
                        if job.skips.len() < 10_000 {
                            job.skips.push((path, reason));
                        }
                    }
                    JobEvent::Done {
                        files_done,
                        skipped,
                        aborted,
                    } => done = Some((files_done, skipped, aborted)),
                }
            }
            let Some((files_done, skipped, aborted)) = done else {
                i += 1;
                continue;
            };
            let mut job = self.jobs.remove(i);
            if let Some(thread) = job.handle.thread.take() {
                let _ = thread.join();
            }
            if !aborted {
                self.remember_marks(job.src_panel);
                self.panels[job.src_panel].marked.clear();
            }
            // what the job changed goes on the undo stack; a job that
            // changed nothing leaves it as it was
            if !job.moved.is_empty() {
                self.push_undo(UndoStep::Moved(std::mem::take(&mut job.moved)));
            }
            if !job.trashed.is_empty() {
                self.push_undo(UndoStep::Trashed(std::mem::take(&mut job.trashed)));
            }
            if !job.restored.is_empty() {
                self.push_undo(UndoStep::Restored(std::mem::take(&mut job.restored)));
            }
            any_done = true;
            if !job.skips.is_empty() {
                self.last_report = Some(SkipReport {
                    title: job.title.clone(),
                    skips: std::mem::take(&mut job.skips),
                });
            }
            let report = if self.last_report.is_some() && skipped > 0 {
                " - C-x r says why"
            } else {
                ""
            };
            self.status = Some(match (job.checking, aborted, skipped) {
                (true, _, 0) => format!(" checked: {files_done} matched "),
                (true, _, bad) => {
                    format!(" checked: {files_done} matched, {bad} did NOT ")
                }
                (false, true, _) => format!(" aborted - {files_done} item(s) processed "),
                (false, false, 0) => format!(" done - {files_done} item(s) processed "),
                (false, false, n) => {
                    format!(" done - {files_done} item(s) processed, {n} skipped{report} ")
                }
            });
            // a job watched to the end needs no one to say it ended
            if self.config.notify_done
                && (job.background || job.started.elapsed() >= NOTIFY_AFTER)
                && let Some(status) = &self.status
            {
                self.notices
                    .push(format!("{} - {}", job.title.trim(), status.trim()));
            }
        }
        if any_done {
            for panel in &mut self.panels {
                let _ = panel.refresh();
            }
            self.refresh_trees();
            self.git_refresh();
            if self.jobs.is_empty() && matches!(self.dialog, Some(Dialog::Jobs(_))) {
                self.dialog = None;
            }
        }
    }

    pub(super) fn on_job_key(&mut self, key: KeyEvent) {
        let Some(job) = self.fg_job_mut() else { return };
        let Some(ask) = &job.ask else {
            match key.code {
                KeyCode::Esc => job.handle.cancel(),
                // detach: the job keeps running, panels come back
                KeyCode::Char('b' | 'B') => job.background = true,
                KeyCode::Char('p' | 'P') => job.handle.set_paused(!job.handle.is_paused()),
                _ => {}
            }
            return;
        };
        let count = ask.buttons().len();
        let reply = match key.code {
            KeyCode::Left => {
                job.button = job.button.checked_sub(1).unwrap_or(count - 1);
                None
            }
            KeyCode::Right | KeyCode::Tab => {
                job.button = (job.button + 1) % count;
                None
            }
            KeyCode::Up => {
                job.button = ask.step_row(job.button, -1);
                None
            }
            KeyCode::Down => {
                job.button = ask.step_row(job.button, 1);
                None
            }
            KeyCode::Enter => Some(ask.reply(job.button)),
            KeyCode::Esc => Some(ask.abort()),
            KeyCode::Char('o') => matches!(ask, Ask::Overwrite { .. })
                .then_some(Answer::Exists(ExistsReply::Overwrite)),
            KeyCode::Char('a') => matches!(ask, Ask::Overwrite { .. })
                .then_some(Answer::Exists(ExistsReply::OverwriteAll)),
            KeyCode::Char('r') => {
                matches!(ask, Ask::Error { .. }).then_some(Answer::Error(ErrorReply::Retry))
            }
            KeyCode::Char('s') => Some(ask.skip(false)),
            KeyCode::Char('S') => Some(ask.skip(true)),
            _ => None,
        };
        if let Some(reply) = reply {
            job.handle.answer(reply);
            job.ask = None;
        }
    }

    /// A job with nothing special about it: the fields every one of them
    /// starts with, in one place.
    pub(super) fn push_job(&mut self, title: String, handle: fsops::JobHandle) {
        self.push_job_kind(title, handle, false);
    }

    /// ...and the one job whose "skipped" is the point.
    pub(super) fn push_job_kind(
        &mut self,
        title: String,
        handle: fsops::JobHandle,
        checking: bool,
    ) {
        self.jobs.push(Job {
            title,
            handle,
            total_files: 0,
            total_bytes: 0,
            files_done: 0,
            bytes_done: 0,
            current: PathBuf::new(),
            file_done: 0,
            file_total: 0,
            rate: 0.0,
            rate_mark: (Instant::now(), 0),
            started: Instant::now(),
            ask: None,
            button: 0,
            src_panel: self.active,
            background: false,
            moved: Vec::new(),
            trashed: Vec::new(),
            restored: Vec::new(),
            device: None,
            skips: Vec::new(),
            checking,
        });
    }
}
