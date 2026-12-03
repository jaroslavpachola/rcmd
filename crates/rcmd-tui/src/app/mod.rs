use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

pub use crate::field::TextField;
use crate::field::{byte_index, edit_line};
use anyhow::{Context, Result};
use notify::Watcher as _;
use ratatui::DefaultTerminal;
use ratatui::crossterm::cursor;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::layout::{Position, Rect};
use ratatui::widgets::TableState;
use rcmd_core::entry;
use rcmd_core::find::{self, FindEvent, FindHandle};
use rcmd_core::fish;
use rcmd_core::fsops::{self, FileFacts, JobEvent, JobHandle, Rename, Reply, TransferOpts};
use rcmd_core::ftp::{self, FtpUrl};
use rcmd_core::mask::{self, Mask};
use rcmd_core::panel::{ListMode, LoadKind, Panel, SortKey};
use rcmd_core::remote::{self, ConnectEvent, ConnectHandle, ConnectReply};
use rcmd_core::sftp::{self, SftpUrl};
use rcmd_core::shell::quote as shell_quote;
use rcmd_core::tree::Tree;
use rcmd_core::users::parse_owner_spec;

use crate::format::{self, Field, Format, Item};
use rcmd_core::vfs::{FsProvider, LocalFs, RemoteFs};
use rcmd_core::view::{FileView, Search, SearchKind};

use crate::config::{Config, HotEntry, UserCommand};
use crate::keymap::Keymap;
use crate::subshell::Subshell;
use crate::{config, git, keymap, state, ui};

/// How long an idle rcmd goes without repainting: long enough that the
/// terminal is left alone, short enough that a state change nobody
/// flagged still turns up.
const IDLE_FRAME: Duration = Duration::from_secs(2);

/// How long the loop waits for a key: briefly while a job, a search or
/// a reload is under way and has something to show, longer when idle.
/// The window repaints on the same two.
pub const BUSY_POLL: Duration = Duration::from_millis(50);
pub const IDLE_POLL: Duration = Duration::from_millis(500);

/// Fallback for `esc_timeout_ms`: how long a lone Esc waits for its
/// follow-up key before acting as a plain Escape (MC's meta prefix).
/// Short, so "Esc clears the command line" feels immediate; raise it in
/// the config when typing Esc-1..0 for F1..F10 by hand.
pub const ESC_TIMEOUT_MS: u64 = 250;

/// Command lines kept across sessions (in the state file).
const HISTORY_CAP: usize = 100;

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
const OVERWRITE_REPLIES: &[Reply] = &[
    Reply::Overwrite,
    Reply::Append,
    Reply::Reget,
    Reply::Skip,
    Reply::OverwriteAll,
    Reply::UpdateAll,
    Reply::SizeDiffersAll,
    Reply::SkipAll,
    Reply::Abort,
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
const OVERWRITE_REPLIES_PLAIN: &[Reply] = &[
    Reply::Overwrite,
    Reply::Skip,
    Reply::OverwriteAll,
    Reply::UpdateAll,
    Reply::SizeDiffersAll,
    Reply::SkipAll,
    Reply::Abort,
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

    fn reply(&self, button: usize) -> Reply {
        match self {
            Ask::Overwrite {
                can_append: true, ..
            } => OVERWRITE_REPLIES[button],
            Ask::Overwrite { .. } => OVERWRITE_REPLIES_PLAIN[button],
            Ask::Error { .. } => [Reply::Retry, Reply::Skip, Reply::SkipAll, Reply::Abort][button],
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
    rate_mark: (Instant, u64),
    /// When the job started, so the very first seconds can still quote
    /// an average instead of nothing at all.
    started: Instant,
    pub ask: Option<Ask>,
    pub button: usize,
    src_panel: usize,
    /// Running detached ('b' in the progress dialog): the dialog is
    /// hidden, the panels stay interactive, asks pull it back up.
    pub background: bool,
    /// Every clean move this job made, in the order it made them: the
    /// record `C-x u` puts back. Empty for everything that is not a
    /// move, which is what makes those operations un-undoable rather
    /// than wrongly undoable.
    moved: Vec<(PathBuf, PathBuf)>,
    /// What went to the trash, and what came back out of it: the same
    /// kind of record, for an F8 and for a restore.
    trashed: Vec<PathBuf>,
    restored: Vec<PathBuf>,
    /// What the job writes to - a device, or a server - for the queue:
    /// a queued job starts once no other job writes there. `None` for
    /// the jobs that are not copies or moves.
    pub device: Option<String>,
    /// What the job left alone, and why - the report C-x r shows.
    skips: Vec<(PathBuf, String)>,
    /// A checksum check, where the count that did not match is the
    /// answer rather than a footnote about skipping.
    checking: bool,
}

pub enum Exec {
    Command(String),
    /// Like Command, but without the "Press Enter" pause - for editors
    /// and [[open]] rules (append `&` in the rule for GUI apps).
    Quiet(String),
    Shell,
}

/// Full-screen F4 internal editor: buffer logic lives in `rcmd_edit`,
/// this is viewport + prompt presentation state.
pub struct EditorState {
    pub ed: rcmd_edit::Editor,
    /// What each line is next to the saved text - [`change`] - for the
    /// gutter, and the revision it was worked out at.
    pub marks: (u64, Vec<u8>),
    pub hl: Option<rcmd_edit::Highlighter>,
    /// Shown in the title bar (the sftp URL for remote scratch edits).
    pub title: String,
    pub top: usize,
    /// In wrap mode: which wrapped segment of `top` is the first row.
    pub top_seg: usize,
    /// Horizontal scroll in screen columns.
    pub left: usize,
    /// Soft-wrap (Alt+W) instead of horizontal scrolling.
    pub wrap: bool,
    /// Text area size; updated on every draw.
    pub rows: usize,
    pub cols: usize,
    /// What the last search asked, answers and all, for Shift+F7.
    pub search: ViewSearch,
    pub prompt: Option<EditPrompt>,
    pub note: Option<String>,
    /// Fixed soft-wrap column from the editor options; 0 = the window
    /// width, which is mc's "dynamic" wrap.
    pub wrap_column: usize,
    /// The editor's own menu bar (F9) when it is open.
    pub menu: Option<MenuState>,
    /// What closing this editor has to do afterwards, if anything.
    pub follow_up: Option<EditFollowUp>,
    /// Bookmarked lines (M-k), in order.
    pub bookmarks: Vec<usize>,
    /// Draw the line-number gutter (M-n).
    pub line_numbers: bool,
    /// Width the gutter took in the last draw, so a mouse click knows
    /// where the text starts.
    pub gutter: usize,
}

/// Each line of `now` marked against `saved`: added, changed, or with
/// saved lines gone from below it.
pub fn line_marks(saved: &[String], now: &[String]) -> Vec<u8> {
    let mut marks = vec![0u8; now.len().max(1)];
    let mut last = None;
    for row in rcmd_core::diff::rows(saved, now) {
        match (row.left, row.right) {
            (Some(_), Some(at)) => {
                if !row.same {
                    marks[at] |= change::CHANGED;
                }
                last = Some(at);
            }
            (None, Some(at)) => {
                marks[at] |= change::ADDED;
                last = Some(at);
            }
            (Some(_), None) => marks[last.unwrap_or(0)] |= change::DELETED_BELOW,
            (None, None) => {}
        }
    }
    marks
}

/// A line's mark in the editor gutter, next to the text as it was saved.
pub mod change {
    pub const ADDED: u8 = 1;
    pub const CHANGED: u8 = 2;
    /// Lines that were saved are gone from just below this one.
    pub const DELETED_BELOW: u8 = 4;
}

/// Past this many lines the gutter's diff is not worth a keystroke.
const MARKS_MAX_LINES: usize = 100_000;

impl EditorState {
    /// Bring the gutter's change marks up to the text, if it moved.
    pub fn refresh_marks(&mut self) {
        let revision = self.ed.revision();
        if self.marks.0 == revision && !self.marks.1.is_empty() {
            return;
        }
        let marks = match self.ed.line_count() > MARKS_MAX_LINES {
            true => Vec::new(),
            false => {
                let (now, saved) = self.ed.lines_and_saved();
                line_marks(&saved, &now)
            }
        };
        self.marks = (revision, marks);
    }

    /// How wide a wrapped row is: the window, or the column the options
    /// pin it to when that is narrower.
    pub fn wrap_width(&self) -> usize {
        let cols = self.cols.max(1);
        match self.wrap_column {
            0 => cols,
            fixed => fixed.clamp(1, cols),
        }
    }
}

pub enum EditPrompt {
    /// F7: mc's search dialog, the viewer's own - a literal pattern, a
    /// regular expression or hexadecimal bytes, case, whole words,
    /// backwards.
    Search(Box<ViewSearch>),
    ReplaceFind(TextField),
    ReplaceWith {
        pattern: String,
        field: TextField,
    },
    /// Per-match decision: Replace / Skip / All / Quit.
    ConfirmReplace {
        pattern: String,
        replacement: String,
        m: rcmd_edit::Match,
        count: usize,
        button: usize,
    },
    /// Quit with unsaved changes: Save / Discard / Cancel.
    ConfirmQuit {
        button: usize,
    },
    /// mc's editor options, as a form of the editor's own.
    Options(EditOptions),
    /// M-l: which line to go to.
    Goto {
        value: String,
        cursor: usize,
    },
    /// F12: the name to save under.
    SaveAs(TextField),
    /// A save would overwrite a change someone else made on disk.
    Clobber {
        button: usize,
    },
    /// M-Tab with several words to choose from: which one.
    Complete {
        words: Vec<String>,
        selected: usize,
        /// How much of each word is already typed.
        typed: usize,
    },
    /// Options > Syntax: which syntax to highlight as, whatever the
    /// file is called. Row 0 is plain text.
    Syntax {
        row: usize,
        top: usize,
    },
    /// M-e: which codepage the file is in. Re-reads it, so it is only
    /// offered while there is nothing unsaved to lose.
    Charset(usize),
}

/// The codepage picker's rows, which are the charset labels.
pub static CHARSET_ROWS: std::sync::LazyLock<Vec<&'static str>> = std::sync::LazyLock::new(|| {
    rcmd_core::charset::CHARSETS
        .iter()
        .map(|(label, _)| *label)
        .collect()
});

/// Which row a codepage sits on; row 0 (UTF-8) for "none".
pub fn charset_row(label: Option<&str>) -> usize {
    match label {
        None => 0,
        Some(label) => CHARSET_ROWS
            .iter()
            .position(|row| *row == label)
            .unwrap_or(0),
    }
}

/// ...and back: row 0 is UTF-8, which is no recoding at all.
pub fn charset_at(row: usize) -> Option<&'static rcmd_core::charset::Encoding> {
    match row {
        0 => None,
        at => CHARSET_ROWS
            .get(at)
            .and_then(|label| rcmd_core::charset::by_label(label)),
    }
}

/// What a key does in a pick list. One reading of the keys, so the
/// codepage picker answers to the same hands wherever it is opened.
pub enum PickKey {
    Move(usize),
    Chose(usize),
    Close,
    Ignored,
}

pub fn charset_pick_key(row: usize, key: KeyEvent) -> PickKey {
    pick_key(&CHARSET_ROWS, row, key)
}

/// One key in a pick-one list. Shared by the codepage picker and the
/// skin list, so both answer to the same hands.
pub fn pick_key(rows: &[impl AsRef<str>], row: usize, key: KeyEvent) -> PickKey {
    let last = rows.len().saturating_sub(1);
    match key.code {
        KeyCode::Esc => PickKey::Close,
        KeyCode::Enter => PickKey::Chose(row),
        KeyCode::Up => PickKey::Move(row.saturating_sub(1)),
        KeyCode::Down => PickKey::Move((row + 1).min(last)),
        KeyCode::PageUp => PickKey::Move(row.saturating_sub(10)),
        KeyCode::PageDown => PickKey::Move((row + 10).min(last)),
        KeyCode::Home => PickKey::Move(0),
        KeyCode::End => PickKey::Move(last),
        // a letter walks the rows starting with it, from the one the
        // cursor is on - a list of skins has a dozen `mod...` in it,
        // and always landing on the first is a key that stops working
        KeyCode::Char(c) => {
            let c = c.to_ascii_lowercase();
            let starts = |label: &str| {
                label
                    .chars()
                    .next()
                    .is_some_and(|f| f.to_ascii_lowercase() == c)
            };
            let after = rows
                .iter()
                .skip(row + 1)
                .position(|label| starts(label.as_ref()));
            match after.map(|at| at + row + 1).or_else(|| {
                rows.iter()
                    .take(row + 1)
                    .position(|label| starts(label.as_ref()))
            }) {
                Some(at) => PickKey::Move(at),
                None => PickKey::Ignored,
            }
        }
        _ => PickKey::Ignored,
    }
}

/// How many rows of the syntax picker are on screen at once.
pub const SYNTAX_ROWS: usize = 15;

/// The syntax picker's rows: plain text, then everything syntect knows.
pub fn syntax_rows() -> Vec<&'static str> {
    let mut rows = vec!["Plain text (no highlighting)"];
    rows.extend(rcmd_edit::syntax_names());
    rows
}

/// The editor's settings form. mc keeps these in a dialog of their own
/// and so does rcmd: they belong to the editor, are set while editing,
/// and the panel's grouped options dialog is already a screenful.
#[derive(Clone)]
pub struct EditOptions {
    pub tab_size: u16,
    pub fill_tabs: bool,
    pub auto_indent: bool,
    pub backspace_tabs: bool,
    /// 0 = the window width (mc's dynamic wrap).
    pub wrap_column: u16,
    pub line_numbers: bool,
    pub backups: bool,
    pub clipboard: bool,
    pub trim_trailing: bool,
    pub final_newline: bool,
    pub show_whitespace: bool,
    /// 0 = no margin.
    pub margin: u16,
    /// Focused row: an index into [`EDIT_OPTION_ROWS`], or its length
    /// for the OK/Cancel row.
    pub cursor: usize,
    pub ok: bool,
}

/// One row of that form. The numbers are nudged with Left/Right, the
/// rest tick with Space - the same hands the panel's form takes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EditOpt {
    TabSize,
    FillTabs,
    AutoIndent,
    BackspaceTabs,
    WrapColumn,
    LineNumbers,
    Backups,
    Clipboard,
    TrimTrailing,
    FinalNewline,
    ShowWhitespace,
    Margin,
}

pub const EDIT_OPTION_ROWS: &[(EditOpt, &str)] = &[
    (EditOpt::TabSize, "Tab size"),
    (EditOpt::FillTabs, "Fill tabs with spaces"),
    (EditOpt::AutoIndent, "Return does autoindent"),
    (EditOpt::BackspaceTabs, "Backspace through tabs"),
    (EditOpt::WrapColumn, "Wrap column"),
    (EditOpt::LineNumbers, "Show line numbers"),
    (EditOpt::Backups, "Keep a file~ backup on save"),
    (EditOpt::Clipboard, "Share the system clipboard"),
    (EditOpt::TrimTrailing, "Trim trailing blanks on save"),
    (EditOpt::FinalNewline, "End the file with a newline"),
    (EditOpt::ShowWhitespace, "Show tabs and trailing blanks"),
    (EditOpt::Margin, "Right margin"),
];

impl EditOptions {
    pub fn get(&self, opt: EditOpt) -> bool {
        match opt {
            EditOpt::FillTabs => self.fill_tabs,
            EditOpt::AutoIndent => self.auto_indent,
            EditOpt::BackspaceTabs => self.backspace_tabs,
            EditOpt::LineNumbers => self.line_numbers,
            EditOpt::Backups => self.backups,
            EditOpt::Clipboard => self.clipboard,
            EditOpt::TrimTrailing => self.trim_trailing,
            EditOpt::FinalNewline => self.final_newline,
            EditOpt::ShowWhitespace => self.show_whitespace,
            _ => false,
        }
    }

    /// How the row reads: a number shows its value, a switch its box.
    pub fn value(&self, opt: EditOpt) -> String {
        match opt {
            EditOpt::TabSize => format!("{:>6}", self.tab_size),
            // a column of zero is not a column: it is "as wide as the
            // window is", which is what mc calls dynamic wrapping
            EditOpt::WrapColumn => match self.wrap_column {
                0 => "window".to_string(),
                n => format!("{n:>6}"),
            },
            EditOpt::Margin => match self.margin {
                0 => "none".to_string(),
                n => format!("{n:>6}"),
            },
            _ => String::new(),
        }
    }

    fn toggle(&mut self) {
        match EDIT_OPTION_ROWS.get(self.cursor).map(|(opt, _)| *opt) {
            Some(EditOpt::FillTabs) => self.fill_tabs = !self.fill_tabs,
            Some(EditOpt::AutoIndent) => self.auto_indent = !self.auto_indent,
            Some(EditOpt::BackspaceTabs) => self.backspace_tabs = !self.backspace_tabs,
            Some(EditOpt::LineNumbers) => self.line_numbers = !self.line_numbers,
            Some(EditOpt::Backups) => self.backups = !self.backups,
            Some(EditOpt::Clipboard) => self.clipboard = !self.clipboard,
            Some(EditOpt::TrimTrailing) => self.trim_trailing = !self.trim_trailing,
            Some(EditOpt::FinalNewline) => self.final_newline = !self.final_newline,
            Some(EditOpt::ShowWhitespace) => self.show_whitespace = !self.show_whitespace,
            _ => {}
        }
    }

    /// Left/Right on a number row. False = this row has no number, so
    /// the key means something else.
    fn nudge(&mut self, step: i32) -> bool {
        match EDIT_OPTION_ROWS.get(self.cursor).map(|(opt, _)| *opt) {
            Some(EditOpt::TabSize) => {
                self.tab_size = (self.tab_size as i32 + step).clamp(1, 16) as u16;
                true
            }
            Some(EditOpt::WrapColumn) => {
                // 0, then the useful range: one step off zero lands on
                // a column worth wrapping at rather than on 1
                let now = self.wrap_column as i32;
                let next = match (now, step) {
                    (0, s) if s > 0 => 40,
                    (40, s) if s < 0 => 0,
                    (n, s) => (n + s * 5).clamp(0, 512),
                };
                self.wrap_column = if next < 40 && next != 0 {
                    if step < 0 { 0 } else { 40 }
                } else {
                    next as u16
                };
                true
            }
            // none, then the columns people set a margin at
            Some(EditOpt::Margin) => {
                const STOPS: &[u16] = &[0, 72, 79, 80, 100, 120];
                let at = STOPS.iter().position(|m| *m >= self.margin).unwrap_or(0) as i32;
                let next = (at + step.signum()).clamp(0, STOPS.len() as i32 - 1);
                self.margin = STOPS[next as usize];
                true
            }
            _ => false,
        }
    }

    fn step(&mut self, step: isize) {
        let last = EDIT_OPTION_ROWS.len() as isize; // the button row
        let mut cursor = self.cursor as isize + step;
        if cursor < 0 {
            cursor = last;
        } else if cursor > last {
            cursor = 0;
        }
        self.cursor = cursor as usize;
    }
}

use keymap::EditorAction as EA;

mod clipboard;
mod connect;
mod control;
mod dialog;
mod diffview;
mod du;
mod editor;
mod exec;
mod focus;
mod forms;
mod fuzzy;
mod hotlist;
mod macros;
mod menus;
mod mouse;
mod palette;
mod panel;
mod reload;
mod repo;
mod search;
mod viewer;
mod watch;

use clipboard::{clip_file_read, clipboard_get, clipboard_set};
use du::{DuJob, DuNext};
pub use forms::*;
pub use macros::{Expanded, Macros, expand_template};
pub use menus::*;
use viewer::{viewer_scroll, viewer_search};
use watch::{WatchState, build_watch};

pub use diffview::{DiffPrompt, DiffSide, DiffSource, DiffView};
pub use exec::{SubshellSession, SubshellStep};
pub use palette::{PaletteDialog, PaletteRow};

/// One panel side's cached free-space measurement.
pub type DiskSpace = Option<(PathBuf, Instant, Option<(u64, u64)>)>;

/// What a click on a form dialog landed on: one of its rows - a field
/// or a switch - or one of its buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormHit {
    Row(usize),
    Button(usize),
    /// One entry of a form's list: which list, and which entry.
    Item(usize, usize),
}

/// Where the open list dialog drew its rows, and which index the
/// topmost drawn row answers to. Filled in on every draw and spent by
/// the mouse.
#[derive(Clone)]
pub struct DialogRows {
    pub area: Rect,
    /// Which selectable row each drawn line answers to, top-down.
    /// `None` is a line that is not one - a heading, say.
    pub rows: Vec<Option<usize>>,
}

/// Where the main-screen regions landed in the last draw; filled by
/// [`ui::draw`], read by the mouse hit-testing.
#[derive(Default, Clone, Copy)]
pub struct Areas {
    pub screen: Rect,
    pub left: Rect,
    pub right: Rect,
    pub keybar: Rect,
    pub menubar: Rect,
}

/// A list over the line being typed into: M-h's history of a field,
/// or the candidates of a completion that had more than one.
pub struct FieldPopup {
    pub title: &'static str,
    /// What the rows say, top first.
    pub rows: Vec<String>,
    /// What picking each row puts on the line.
    pub picks: Vec<String>,
    pub selected: usize,
    /// The stretch of the line, in characters, a pick replaces: the
    /// word being completed. `None` = the whole line, as a history
    /// entry is.
    pub span: Option<(usize, usize)>,
}

/// The line that has the keyboard, if one does: a form's field with
/// its history, or a plain line - the command line, a password, a
/// goto - that has none.
pub enum FocusedLine<'a> {
    Field(&'a mut TextField),
    Plain(&'a mut String, &'a mut usize),
}

impl FocusedLine<'_> {
    fn insert(self, text: &str) {
        match self {
            FocusedLine::Field(field) => field.insert(text),
            FocusedLine::Plain(value, cursor) => crate::field::insert_text(value, cursor, text),
        }
    }

    /// The text and its cursor, whichever kind of line it is.
    fn parts(&mut self) -> (&mut String, &mut usize) {
        match self {
            FocusedLine::Field(field) => (&mut field.value, &mut field.cursor),
            FocusedLine::Plain(value, cursor) => (value, cursor),
        }
    }
}

/// The kitty keyboard protocol is on: the terminal said it has it, and
/// the flags were pushed. Esc is then an Esc and nothing else.
static KITTY_KEYS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn kitty_keys() -> bool {
    KITTY_KEYS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Ask for the kitty keyboard protocol where the terminal is one that
/// might have it, and turn it on when it says it does: Esc stops being
/// the first byte of every other key, Ctrl+I stops being Tab, and the
/// Ctrl-digits arrive. Only asked of terminals known to answer - one
/// that never does would cost two seconds at every start.
pub fn start_kitty_keys() {
    let term = std::env::var("TERM").unwrap_or_default();
    let program = std::env::var("TERM_PROGRAM").unwrap_or_default();
    let known = term == "xterm-kitty"
        || term.starts_with("foot")
        || term == "alacritty"
        || term == "xterm-ghostty"
        || matches!(program.as_str(), "WezTerm" | "ghostty");
    if known
        && std::env::var_os("TMUX").is_none()
        && ratatui::crossterm::terminal::supports_keyboard_enhancement().unwrap_or(false)
    {
        KITTY_KEYS.store(true, std::sync::atomic::Ordering::Relaxed);
        set_keyboard_protocol(true);
    }
}

/// The kitty flags pushed or popped - popped whenever the terminal goes
/// to a shell or a program, which want the keys the old way.
pub fn set_keyboard_protocol(on: bool) {
    use ratatui::crossterm::event::{
        KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    };
    if !kitty_keys() {
        return;
    }
    let mut out = std::io::stdout();
    let _ = if on {
        ratatui::crossterm::execute!(
            out,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )
    } else {
        ratatui::crossterm::execute!(out, PopKeyboardEnhancementFlags)
    };
}

/// Bracketed paste on or off. On, a paste arrives as one event rather
/// than as keystrokes, so a newline in it is text and not Enter, and a
/// leading `+` is not the select-group key. Off whenever the terminal
/// is handed to a shell or a program, which want pastes as their own.
pub fn set_bracketed_paste(on: bool) {
    let mut out = std::io::stdout();
    let _ = if on {
        ratatui::crossterm::execute!(out, event::EnableBracketedPaste)
    } else {
        ratatui::crossterm::execute!(out, event::DisableBracketedPaste)
    };
}

/// Turn terminal mouse reporting on or off (a no-op if the terminal
/// ignores it). Kept here so the shell suspend can toggle it too.
pub fn set_mouse_capture(on: bool) {
    let mut out = std::io::stdout();
    let _ = if on {
        ratatui::crossterm::execute!(out, EnableMouseCapture)
    } else {
        ratatui::crossterm::execute!(out, DisableMouseCapture)
    };
}

/// Ctrl+X Q: one panel becomes a live preview of the file under the
/// other panel's cursor (chunked access via [`FileView`], so huge files
/// preview instantly).
pub struct QuickView {
    /// Which panel renders the preview.
    pub side: usize,
    pub view: Option<(PathBuf, FileView)>,
    /// Shown instead of content when there is nothing to preview.
    pub note: String,
    pub top: usize,
    /// F4 while the preview is focused: hex dump instead of text.
    pub hex: bool,
    /// Content rows; updated on every draw, drives paging.
    pub rows: usize,
}

/// Full-screen F3 viewer state; the chunked file access lives in
/// [`FileView`], this is only presentation state.
pub struct Viewer {
    pub file: FileView,
    pub path: PathBuf,
    /// Syntect highlighting, present only under the editor's size
    /// ceiling (2 MB) for a recognized syntax; None = plain (fast).
    pub hl: Option<rcmd_edit::Highlighter>,
    pub hex: bool,
    /// Soft-wrap long lines (F2) instead of horizontal scrolling.
    pub wrap: bool,
    /// Follow mode ('f', tail -f): pick up appended data every loop
    /// tick and stick to the bottom.
    pub follow: bool,
    pub top: usize,
    /// In wrap mode: which wrapped segment of `top` is the first row.
    pub top_seg: usize,
    pub left: usize,
    /// Content columns; updated on every draw, drives wrapping.
    pub cols: usize,
    /// Top row of the hex view (16 bytes per row).
    pub hex_top: u64,
    /// Hex mode with a cursor on it: F2 turns it on where the viewer is
    /// on the file itself rather than a copy of it.
    pub hex_edit: bool,
    /// Which byte that cursor is on.
    pub hex_cursor: u64,
    /// In the hex column: the low nibble is what the next digit fills.
    pub hex_low: bool,
    /// The cursor is in the ASCII column rather than the hex one.
    pub hex_ascii: bool,
    /// Bytes changed and not yet written, by offset - the file on disk
    /// is untouched until F6.
    pub hex_edits: BTreeMap<u64, u8>,
    /// Each byte change and what the byte was before it (`None` = as it
    /// is on disk): Ctrl+Z walks back through them.
    pub hex_undo: Vec<(u64, Option<u8>)>,
    /// The last search hit in the hex view, as (offset, length): the
    /// hex view shows bytes, so its hit is a byte range, not a line.
    pub hex_hit: Option<(u64, u64)>,
    /// Leaving with bytes unwritten: Save / Discard / Cancel.
    pub confirm_quit: Option<usize>,
    /// The viewer is on a scratch copy (an archive member, a remote
    /// file), so writing to it would write to nothing that lasts.
    pub scratch: bool,
    /// Content rows; updated on every draw, drives paging.
    pub rows: usize,
    /// What the last search asked for, so "next" repeats it exactly.
    pub search: ViewSearch,
    pub found: Option<usize>,
    /// The search dialog when it is open.
    pub prompt: Option<ViewSearch>,
    /// The goto prompt (value, cursor) when it is open.
    pub goto: Option<(String, usize)>,
    /// MC's ten numbered marks; `m<digit>` sets one, `r<digit>`
    /// returns to it.
    pub bookmarks: [Option<usize>; 10],
    /// An `m` or `r` waiting for its digit - Some(true) is set,
    /// Some(false) is go.
    pub pending_mark: Option<bool>,
    /// A column ruler under the title.
    pub ruler: bool,
    /// The codepage picker (M-e) when it is open, with its row.
    pub charset_pick: Option<usize>,
    /// nroff mode (F8): overstrikes read as bold and underline rather
    /// than shown as the control characters they are.
    pub nroff: bool,
    /// The file on disk to read when unfiltered - the file itself, or
    /// the scratch copy of an archive member or a remote file.
    pub source: PathBuf,
    /// What the title says in that state.
    pub source_title: PathBuf,
    /// The `[[view]]` rule this file matches, if any: F6 swaps the
    /// filter in and out without leaving the viewer.
    pub filter: Option<crate::config::OpenRule>,
    /// Whether what is on screen is the filter's output.
    pub filtered: bool,
    /// Whether the filter is unwanted - Shift+F3, or F6 - so that
    /// stepping to the next file keeps the answer.
    pub opened_raw: bool,
    pub note: Option<String>,
    /// Scratch files (an extracted archive member, a filter's output);
    /// removed when the viewer closes.
    pub temps: Vec<PathBuf>,
}

/// Viewer state that survives swapping the filter in and out or moving
/// to the next file: how the text is shown, and what to look for in it.
#[derive(Clone, Default)]
pub struct ViewKeep {
    pub wrap: bool,
    pub hex: bool,
    pub ruler: bool,
    pub nroff: bool,
    pub search: ViewSearch,
    /// M-!'s command: a filter for this one opening, in place of
    /// whatever `[[view]]` rule the name would have matched.
    pub filter: Option<crate::config::OpenRule>,
}

impl Viewer {
    /// Whether the bytes on screen are bytes of a file that can be
    /// written back: the file itself, not a copy and not a filter's
    /// output.
    pub fn editable(&self) -> Option<&'static str> {
        if self.scratch {
            return Some(" this is a copy, not the file - hex edit needs the file ");
        }
        if self.filtered {
            return Some(" this is the filter's output - F6 for the file itself ");
        }
        None
    }

    /// The byte at `offset` as it stands, pending edits included.
    pub fn byte_at(&self, offset: u64) -> Option<u8> {
        if let Some(&byte) = self.hex_edits.get(&offset) {
            return Some(byte);
        }
        self.file.read_at(offset, 1).ok()?.first().copied()
    }
}

/// MC's viewer search dialog: what to look for, and the four answers
/// that change how. The same struct is the open dialog and the
/// remembered search, so "search next" repeats the options too.
#[derive(Clone, Debug, Default)]
pub struct ViewSearch {
    pub field: TextField,
    pub kind: SearchKind,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub backwards: bool,
    /// Which row has the focus, indexing [`VIEW_SEARCH_ROWS`].
    pub row: usize,
}

/// The dialog's rows in display order: the field, then the answers.
pub const VIEW_SEARCH_ROWS: usize = 5;
/// The row holding the pattern itself.
pub const VIEW_SEARCH_FIELD: usize = 0;
/// The row holding the Normal / Regular expression / Hexadecimal choice.
pub const VIEW_SEARCH_KIND: usize = 1;

impl ViewSearch {
    /// The core's shape of the same question.
    pub fn to_search(&self) -> Search {
        Search {
            pattern: self.field.value.trim().to_string(),
            kind: self.kind,
            case_sensitive: self.case_sensitive,
            whole_word: self.whole_word,
            backwards: self.backwards,
            // the dialog does not ask; the viewer's mode answers
            nroff: false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.field.value.trim().is_empty()
    }

    /// One key in the dialog. `Some(true)` = Enter, search; `Some(false)`
    /// = Esc, never mind; `None` = the dialog goes on.
    pub fn key(&mut self, key: KeyEvent) -> Option<bool> {
        match key.code {
            KeyCode::Esc => return Some(false),
            KeyCode::Enter => return Some(true),
            KeyCode::Tab | KeyCode::Down => self.row = (self.row + 1) % VIEW_SEARCH_ROWS,
            KeyCode::BackTab | KeyCode::Up => {
                self.row = (self.row + VIEW_SEARCH_ROWS - 1) % VIEW_SEARCH_ROWS;
            }
            KeyCode::Char(' ') if self.row != VIEW_SEARCH_FIELD => self.toggle(),
            KeyCode::Left | KeyCode::Right if self.row == VIEW_SEARCH_KIND => self.toggle(),
            _ if self.row == VIEW_SEARCH_FIELD => {
                self.field.key(key);
            }
            _ => {}
        }
        None
    }

    /// The same question as a regular expression over a line of text,
    /// which is what the editor searches: a literal pattern escaped, a
    /// hexadecimal one spelled out as the text its bytes make, whole
    /// words bounded where the pattern begins and ends in a word.
    pub fn to_regex(&self) -> Result<regex::Regex, String> {
        let text = self.field.value.trim();
        let body = match self.kind {
            SearchKind::Regex => text.to_string(),
            SearchKind::Normal => regex::escape(text),
            SearchKind::Hex => {
                let bytes: Vec<u8> = text
                    .split_whitespace()
                    .flat_map(|w| {
                        let w = w.trim_start_matches("0x");
                        (0..w.len() / 2)
                            .filter_map(move |i| u8::from_str_radix(&w[i * 2..i * 2 + 2], 16).ok())
                    })
                    .collect();
                regex::escape(&String::from_utf8_lossy(&bytes))
            }
        };
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        let pattern = if self.whole_word {
            let lead = if word(text.chars().next()) { r"\b" } else { "" };
            let tail = if word(text.chars().last()) { r"\b" } else { "" };
            format!("{lead}(?:{body}){tail}")
        } else {
            body
        };
        regex::RegexBuilder::new(&pattern)
            .case_insensitive(!self.case_sensitive)
            .build()
            .map_err(|err| err.to_string())
    }

    /// Space on a row: the kind cycles, the rest tick.
    pub fn toggle(&mut self) {
        match self.row {
            VIEW_SEARCH_KIND => {
                self.kind = match self.kind {
                    SearchKind::Normal => SearchKind::Regex,
                    SearchKind::Regex => SearchKind::Hex,
                    SearchKind::Hex => SearchKind::Normal,
                }
            }
            2 => self.case_sensitive = !self.case_sensitive,
            3 => self.whole_word = !self.whole_word,
            4 => self.backwards = !self.backwards,
            _ => {}
        }
    }
}

/// Rows the tree dialog shows at most - also its page step.
pub const TREE_ROWS: usize = 18;

#[derive(Debug, Clone, Copy)]
pub enum Action {
    Help,
    Menu,
    Mark,
    QuickSearch,
    Hotlist,
    /// F9 > Command > Directory tree: the tree in a dialog.
    DirTree,
    Filter,
    UpDir,
    Enter,
    FindFile,
    /// C-b: every file under the panel's directory in one listing -
    /// TC's branch view - or, on it already, the directory back.
    FlatView,
    /// Files under the panel's directory that have a twin, in groups,
    /// every copy but the first marked.
    FindDuplicates,
    /// M-/: the fuzzy finder over the tree under the panel.
    FuzzyFind,
    Panelize,
    CompareDirs,
    DirSize,
    View,
    Edit,
    Copy,
    Move,
    Mkdir,
    /// M-F5: pack what is marked into an archive of its own.
    Pack,
    /// C-x u: put the last move back.
    Undo,
    /// F9 > Command > Synchronize: compare, then copy the differences.
    Sync,
    /// `C-x f`: the named filter sets.
    Filters,
    /// Copy the marked names to the clipboard; with paths, the whole
    /// path of each.
    CopyNames {
        paths: bool,
    },
    /// Put back the marks the last operation or reload cleared.
    RestoreMarks,
    /// Size every directory in the panel, not only the cursor one.
    DirSizeAll,
    /// ncdu's view of the active panel: every directory sized, the
    /// listing by size, a bar for each - or back to how it was.
    DiskUsage,
    /// Give one panel the whole screen by hiding the other; again
    /// brings it back. The index is the panel to hide.
    HidePanel(usize),
    /// M-Del: overwrite, then delete.
    Wipe,
    /// C-g: run one command per marked file.
    Apply,
    /// `C-x <digit>`: the ten numbered places, which are hotlist
    /// entries whose label is that digit.
    Shortcut(u8),
    /// The files opened in the viewer or the editor, newest first.
    FileHistory,
    /// Write a sha256sum file for what is marked.
    Checksum,
    /// Check the sha256sum file under the cursor.
    VerifyChecksum,
    /// Far's M-F1 / M-F2: the list of everywhere this *named* panel can
    /// go - the open connections and archives, and what is mounted.
    Drives(usize),
    Delete,
    DeletePerm,
    SelectGroup,
    UnselectGroup,
    InvertSelection,
    Quit,
    Shell,
    SftpLink,
    HistoryBack,
    HistoryForward,
    QuickView,
    InfoView,
    UserMenu,
    /// Run `config.commands[i]` directly (per-command `key = "..."`).
    UserCommand(usize),
    Listing(ListMode),
    /// M-t, like MC: brief → full → long → brief. The tree is not in
    /// the rotation - it is entered on purpose, not stumbled into.
    ListingCycle,
    OtherSameDir,
    OtherOpenDir,
    Reload,
    SwapPanels,
    ToggleHidden,
    Options,
    /// F9 > Options > Appearance: the skin list.
    Appearance,
    /// F9 > Options > Learn keys: what the terminal really sends.
    LearnKeys,
    /// F9 > Command > Edit config file: mc's "edit extension/menu
    /// file", of which rcmd has one.
    EditConfig,
    Sort(SortKey),
    SortReverse,
    /// mc's "Mix all files": directories among the files, or first.
    SortMix,
    /// M-g / M-r / M-j: the cursor to the top, the middle or the bottom
    /// of what the panel shows, as in mc.
    ScreenTop,
    ScreenMiddle,
    ScreenBottom,
    /// C-x h: the panel's directory into the hotlist, as mc's.
    HotlistAdd,
    /// C-x r: what the last job skipped, and why, in the viewer.
    JobReport,
    /// The `trash://` panel.
    Trash,
    /// The `proc://` panel: the running processes.
    Processes,
    /// The `disks://` panel: the mounted filesystems.
    Disks,
    /// The cursor file against the last commit's version of it.
    DiffHead,
    /// Stage the marked files (or the cursor's) in git's index.
    GitStage,
    /// Take them back out of the index.
    GitUnstage,
    /// Pick a local branch to check out.
    GitBranch,
    /// Alt+X: every action, found by a few letters of its name.
    Palette,
    /// The saved connections.
    Connections,
    /// Alt+F6: the marked archives unpacked into the other panel.
    Extract,
    /// M-,: panels side by side, or one above the other.
    ToggleSplit,
    /// mc's "Case sensitive" sort switch.
    SortCase,
    /// Far's sort groups on or off for the panel.
    SortGroups,
    /// The sort groups dialog: which groups, in what order.
    EditSortGroups,
    /// `config.toml` read again, what it changed applied.
    ReloadConfig,
    /// S-F4: open the editor on a file that need not exist yet.
    EditNew,
    /// S-F5 / S-F6: copy / rename the cursor file in place - the
    /// dialog prefills the bare name, targeting the same directory.
    CopyHere,
    MoveHere,
    /// C-x t / C-x p: tagged names / the panel path → command line.
    PasteTags,
    PastePath,
    /// M-c: MC's quick cd dialog.
    QuickCd,
    /// Marked names open as an editable list; the saved diff becomes
    /// renames and deletes (after a preview).
    BulkRename,
    /// The active VFS list (C-x a / F9 > Command): archives and remote
    /// connections the panels are on.
    VfsList,
    /// The running-jobs list (C-x j / F9 > Command > Jobs).
    Jobs,
    /// M-h: the command-line history as a pick list.
    HistoryList,
    /// M-H: the panel's directory history as a pick list.
    DirHistory,
    /// Shift+F3: the internal viewer without any [[view]] filter.
    ViewRaw,
    /// M-!: the viewer on the output of a command asked for now.
    FilteredView,
    /// M-`: the list of open editors and viewers.
    ScreenList,
    /// M-e: which codepage this panel's filenames are written in.
    Charset,
    /// F9 > Command > Compare files: the cursor file of each panel,
    /// side by side.
    CompareFiles,
    /// C-l: redraw the screen from scratch.
    Repaint,
}

/// The complete key table for a config: preset + lynx state + custom
/// bindings, plus any `[[commands]]` hotkeys. Rebuilt when a toggle
/// (F9 > Options) changes the config at runtime.
fn full_keymap(config: &config::Config) -> (Keymap, Vec<String>) {
    let (contexts, mut warnings) = config.key_contexts();
    let (mut keymap, keymap_warnings) =
        keymap::build(&config.keymap, config.lynx_on(), &contexts.panel);
    warnings.extend(keymap_warnings);
    for (i, cmd) in config.commands.iter().enumerate() {
        if let Some(key) = &cmd.key {
            match keymap::parse_key(key) {
                Some(parsed) => {
                    keymap.insert(parsed, Action::UserCommand(i));
                }
                None => warnings.push(format!("bad key '{key}' for command '{}'", cmd.name)),
            }
        }
    }
    (keymap, warnings)
}

/// One open full-screen view. mc calls these screens and switches
/// between them with M-`; rcmd keeps the same word and the same list.
pub enum Screen {
    Editor(Box<EditorState>),
    Viewer(Box<Viewer>),
    Diff(Box<DiffView>),
}

impl Screen {
    /// The row the screen list shows for it: what kind it is, and what
    /// it is on.
    pub fn title(&self) -> String {
        match self {
            Screen::Editor(st) => format!(
                "Edit  {}{}",
                st.title,
                if st.ed.modified() { " [+]" } else { "" }
            ),
            Screen::Viewer(v) => format!("View  {}", v.path.display()),
            Screen::Diff(d) => format!("Diff  {} | {}", d.left.title, d.right.title),
        }
    }
}

/// mc's quick search: what has been typed, and whether anything in the
/// listing answers to it. A character that matches nothing used to be
/// swallowed - the search stayed where it was and said nothing, which
/// reads as a dropped keystroke. It is kept now, and the field says so.
pub struct QuickSearch {
    pub text: String,
    pub miss: bool,
}

pub use crate::help::HelpState;

/// The MC-style command line at the bottom of the screen.
#[derive(Default)]
pub struct CmdLine {
    pub value: String,
    /// Cursor position in characters, not bytes.
    pub cursor: usize,
    history: Vec<String>,
    hist_pos: Option<usize>,
    saved: String,
}

impl CmdLine {
    fn take(&mut self) -> String {
        let value = self.value.trim().to_string();
        self.value.clear();
        self.cursor = 0;
        self.hist_pos = None;
        value
    }

    fn push_history(&mut self, cmd: &str) {
        // the history is written to the state file: no passwords in it
        let cmd = rcmd_core::vfslog::redact_urls(cmd);
        if self.history.last() != Some(&cmd) {
            self.history.push(cmd);
        }
        if self.history.len() > HISTORY_CAP {
            let drop = self.history.len() - HISTORY_CAP;
            self.history.drain(..drop);
        }
    }

    /// Newest last, as stored: what M-h lists and the state file keeps.
    pub fn history(&self) -> &[String] {
        &self.history
    }

    /// Seed from the state file at startup (oldest first).
    fn restore_history(&mut self, history: Vec<String>) {
        // an older state file may still hold a password; the next save
        // writes it out without
        self.history = history
            .iter()
            .map(|cmd| rcmd_core::vfslog::redact_urls(cmd))
            .collect();
        if self.history.len() > HISTORY_CAP {
            let drop = self.history.len() - HISTORY_CAP;
            self.history.drain(..drop);
        }
    }

    /// M-h: put a history entry on the line, ready to edit or run.
    fn set_line(&mut self, text: &str) {
        self.value = text.to_string();
        self.cursor = self.value.chars().count();
        self.hist_pos = None;
    }

    fn hist_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let pos = match self.hist_pos {
            None => {
                self.saved = self.value.clone();
                self.history.len() - 1
            }
            Some(p) => p.saturating_sub(1),
        };
        self.hist_pos = Some(pos);
        self.value = self.history[pos].clone();
        self.cursor = self.value.chars().count();
    }

    fn hist_next(&mut self) {
        let Some(pos) = self.hist_pos else { return };
        if pos + 1 < self.history.len() {
            self.hist_pos = Some(pos + 1);
            self.value = self.history[pos + 1].clone();
        } else {
            self.hist_pos = None;
            self.value = self.saved.clone();
        }
        self.cursor = self.value.chars().count();
    }
}

/// What the program came up as. mc's `mcedit` / `mcview` / `mcdiff`
/// are the same binary in a different personality, reached by argv[0]
/// or by `-e` / `-v`, and the personality is: one screen instead of the
/// panels, and closing it ends the session rather than landing there.
pub enum Startup {
    Panels,
    Edit(Vec<PathBuf>),
    View(PathBuf),
    Diff(PathBuf, PathBuf),
}

impl Startup {
    /// The directories the panels open on, and the name to put the
    /// cursor on in each. A file named on the command line is opened
    /// through the panel that holds it, so the openers - the `[[view]]`
    /// filters, the codepage, the size guard on a diff - are the same
    /// ones F3 and F4 go through.
    fn panels(&self, dirs: &[PathBuf]) -> Result<(Vec<PathBuf>, [Option<OsString>; 2])> {
        let split = |file: &Path| -> Result<(PathBuf, OsString)> {
            let file = std::path::absolute(file)
                .with_context(|| format!("cannot resolve {}", file.display()))?;
            let dir = file
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("/"));
            let name = file.file_name().unwrap_or_default().to_os_string();
            Ok((dir, name))
        };
        Ok(match self {
            Startup::Panels => (dirs.to_vec(), [None, None]),
            // the editor is opened on the path itself (it can be a file
            // that does not exist yet), so the panel only has to be
            // somewhere sensible underneath it
            Startup::Edit(files) => match files.first() {
                Some(file) => (vec![split(file)?.0], [None, None]),
                None => (dirs.to_vec(), [None, None]),
            },
            Startup::View(file) => {
                let (dir, name) = split(file)?;
                (vec![dir], [Some(name), None])
            }
            Startup::Diff(left, right) => {
                let (left_dir, left_name) = split(left)?;
                let (right_dir, right_name) = split(right)?;
                (
                    vec![left_dir, right_dir],
                    [Some(left_name), Some(right_name)],
                )
            }
        })
    }

    pub fn is_panels(&self) -> bool {
        matches!(self, Startup::Panels)
    }
}

pub struct App {
    pub panels: [Panel; 2],
    pub table_states: [TableState; 2],
    pub active: usize,
    pub status: Option<String>,
    /// Rows visible inside a panel; updated on every draw, drives PgUp/PgDn.
    pub panel_rows: usize,
    pub dialog: Option<Dialog>,
    /// Running jobs; at most one is foreground (its dialog is modal).
    pub jobs: Vec<Job>,
    /// What `C-x u` can put back, oldest first: every move, bulk
    /// rename, F8 to the trash and restore out of it this session. Each
    /// is undone on its own and checked against the disk as it stands -
    /// other programs write to it too - so an undo never overwrites.
    undo: Vec<UndoStep>,
    /// The `trash://` panel's filesystem, made the first time it is
    /// wanted: what F6 there and an undo of F8 restore through.
    trash: Option<Arc<rcmd_core::trashcan::TrashFs>>,
    /// The `proc://` panel's filesystem, likewise: it remembers what
    /// each process had used, which is what a CPU share is counted from.
    procs: Option<Arc<rcmd_core::procs::ProcFs>>,
    /// The `disks://` panel's filesystem, likewise: it keeps the last
    /// listing's volumes for F3 and the line under the panel.
    disks: Option<Arc<rcmd_core::disks::DisksFs>>,
    /// The full-screen things open besides the panels - mc's screens,
    /// listed behind M-`. The panels are what is underneath them all
    /// rather than one of them, which is why this can be empty.
    pub screens: Vec<Screen>,
    /// Which screen is on top; None = the panels.
    pub current: Option<usize>,
    /// The screen list (M-`) when it is open, with the row it is on.
    pub screen_list: Option<usize>,
    pub quick_view: Option<QuickView>,
    /// Ctrl+X i: which panel shows the info pane, if any (mutually
    /// exclusive with `quick_view`).
    pub info: Option<usize>,
    /// `listing_format`, parsed once at startup - the config file is
    /// read-only while rcmd runs, so the format cannot change under it.
    pub listing_format: Format,
    /// The directory-tree figure of each panel in [`ListMode::Tree`],
    /// built when the mode is entered and dropped when it is left, so
    /// the next visit starts from wherever the panel has got to.
    pub trees: [Option<Tree>; 2],
    /// Free space per side: (dir it was measured for, when, free/total
    /// bytes). Local panels only, refreshed by [`Self::disk_tick`].
    pub disk: [DiskSpace; 2],
    pub menu: Option<MenuState>,
    pub help: Option<HelpState>,
    pub cmdline: CmdLine,
    /// Quick-search prefix while Ctrl+S type-ahead is active.
    pub quick_search: Option<QuickSearch>,
    /// M-h inside a text field: that field's history as a list.
    pub field_popup: Option<FieldPopup>,
    /// The last job that skipped anything: its title, and what it left
    /// alone with why.
    pub last_report: Option<(String, Vec<(PathBuf, String)>)>,
    /// The find results a viewer or editor was opened from, which M-.
    /// and M-, walk.
    pub hit_walk: Option<HitWalk>,
    pub find: Option<FindState>,
    pub connect: Option<ConnectState>,
    /// Live remote connections by URL prefix; weak so that leaving a
    /// remote directory on both panels closes the connection.
    connections: Vec<(String, Weak<dyn RemoteFs>)>,
    remote_edit: Option<RemoteEdit>,
    du: Option<DuJob>,
    compare: Option<CompareState>,
    /// The key a saved connection names, handed to the connect it
    /// starts.
    pending_key: Option<PathBuf>,
    /// Synchronize's tree comparison, while it runs.
    sync_scan: Option<rcmd_core::sync::ScanHandle>,
    /// The plan F3 left for a diff, to come back to when it closes.
    sync_return: Option<Box<SyncDialog>>,
    /// Which `[[filter]]` sets each panel is under, in config order.
    filter_sets_on: [Vec<bool>; 2],
    /// Files the viewer and the editor have opened, newest last.
    file_history: Vec<String>,
    /// Directories still waiting to be sized, when a whole listing was
    /// asked for.
    du_queue: std::collections::VecDeque<DuNext>,
    /// A panel hidden outright with C-F1 / C-F2.
    hidden: Option<usize>,
    /// The marks each panel had before the last thing that cleared
    /// them, for `C-x m`.
    marks_before: [Option<std::collections::HashSet<std::ffi::OsString>>; 2],
    /// The socket other processes drive this instance through; None
    /// when it could not be opened, which is not fatal.
    remote: Option<crate::remote::Server>,
    /// Scripts listening for what the panels do, each with the kinds
    /// of event it asked for; and what they were last told.
    subscribers: Vec<(Vec<String>, std::sync::mpsc::Sender<String>)>,
    told: (String, String, usize),
    /// Where the panels have been, this session and every one before:
    /// the hotlist's recent half is ranked by it. Merged back into the
    /// state file on the way out.
    visits: Vec<state::Visit>,
    /// What each panel was showing when its last visit was counted, so
    /// one cd counts once however many redraws follow it.
    visited: [String; 2],
    /// The comparison now running was asked for by Synchronize, so its
    /// result opens the plan instead of only marking the panels.
    compare_then_sync: bool,
    panelize: Option<PanelizeJob>,
    watch: Option<WatchState>,
    /// Something on screen has changed since the last frame. The loop
    /// wakes on a timer to poll jobs, watches and the like; drawing on
    /// every one of those wakeups repainted an idle rcmd eighteen times
    /// a second, which is a stream of escape sequences down every ssh
    /// connection for a screen that is not moving.
    dirty: bool,
    /// Ctrl+X was pressed; the next key completes the chord.
    prefix_cx: bool,
    /// C-l: clear the terminal before the next draw.
    repaint: bool,
    /// What the terminal's title was last set to, so it is written only
    /// when it changes; `None` after the terminal was handed away.
    pub title_shown: Option<String>,
    /// Finished jobs to tell the desktop about, oldest first: the
    /// terminal loop rings for them, the window build sends a notice.
    pub notices: Vec<String>,
    pub areas: Areas,
    /// Set by the drawing code; see [`DialogRows`].
    pub dialog_rows: Option<DialogRows>,
    /// Where the open form dialog drew its rows and buttons, from the
    /// last draw, for the mouse.
    pub form_hits: Vec<(Rect, FormHit)>,
    /// Last left-button press, for double-click detection.
    last_click: Option<(Instant, u16, u16)>,
    /// A lone Esc waiting for its follow-up key (MC's ESC-as-Meta
    /// prefix); resolved by the next key or a 1 s timeout.
    esc_at: Option<Instant>,
    /// Git status per panel side (dir it was computed for + result);
    /// filled by background scans, cleared when a side leaves the repo.
    pub git_info: [Option<(PathBuf, git::GitStatus)>; 2],
    /// Directory a scan was already dispatched for; None forces a rescan.
    git_seen: [Option<PathBuf>; 2],
    /// Disk usage mode, per panel, with the order it replaced - the
    /// key, reverse and mix-directories switches - to go back to.
    pub du_mode: [Option<(rcmd_core::panel::SortKey, bool, bool, bool)>; 2],
    /// The directory each panel's sizes were last filled in for.
    du_seen: [Option<PathBuf>; 2],
    /// Every directory sized this session, by path: climbing back up
    /// does not walk again. Emptied when anything may have changed.
    du_cache: std::collections::HashMap<PathBuf, u64>,
    /// Each side's git scanner, and where both hand their results.
    git_scanners: [git::Scanner; 2],
    git_rx: std::sync::mpsc::Receiver<git::Scanned>,
    pub config: Config,
    /// The config as the file and the state file last said it, before
    /// the command line's flags: what a reload compares an edit with.
    loaded: Config,
    keymap: Keymap,
    /// Action keys inside the F3 viewer and the F4 editor; rebindable
    /// through `[keys.viewer]` / `[keys.editor]`.
    viewer_keys: keymap::ViewerMap,
    editor_keys: keymap::EditorMap,
    /// `[keys.dialog]`: keys that stand in for Enter / Esc / Tab /
    /// Shift+Tab wherever a dialog is open.
    dialog_keys: keymap::DialogMap,
    pending_exec: Option<Exec>,
    /// The persistent subshell (PLAN3 R1); None = plain exec fallback,
    /// either by `subshell = false` or because the spawn failed.
    subshell: Option<Subshell>,
    /// No real terminal ever sees the subshell's output - a window
    /// draws it from a VT parser - so the query shim has to answer
    /// DA1 and DSR during a session too, not only while the shell is
    /// hidden. fish asks before every prompt and waits for the reply.
    subshell_headless: bool,
    /// The front end draws the menu bar itself, outside the cell grid
    /// (the window build's native bar). The row `show_menubar` would
    /// take is not drawn, and F9 asks that bar to open rather than
    /// dropping the terminal build's own menu over the panels.
    external_menubar: bool,
    /// F9 was pressed with an external menu bar: the front end takes
    /// this and opens its bar. Cleared by [`Self::take_menu_request`].
    menu_requested: bool,
    /// Started as an editor/viewer/diff rather than as a file manager:
    /// there is nothing to land back on, so closing the last screen is
    /// the end of the session.
    standalone: bool,
    pub quit: bool,
}

impl App {
    pub fn new(
        dirs: &[PathBuf],
        config: Config,
        mut warnings: Vec<String>,
        startup: &Startup,
    ) -> Result<Self> {
        let cwd = std::env::current_dir().context("cannot determine current directory")?;
        let (dirs, cursors) = startup.panels(dirs)?;
        let dirs = &dirs[..];
        let dir_at = |i: usize| -> Result<PathBuf> {
            match dirs.get(i) {
                Some(dir) => std::fs::canonicalize(dir)
                    .with_context(|| format!("cannot open directory {}", dir.display())),
                None => Ok(cwd.clone()),
            }
        };
        let left_dir = dir_at(0)?;
        // With no second directory named, the right panel picks up
        // where it was left - mc's panels.ini rule. A directory that
        // has since gone away is no reason to refuse to start.
        let right_dir = if dirs.len() > 1 {
            dir_at(1)?
        } else {
            config
                .restore_other_dir
                .then(|| state::load().0.other_dir)
                .flatten()
                .map(PathBuf::from)
                .filter(|dir| dir.is_dir())
                .unwrap_or_else(|| left_dir.clone())
        };
        let mut left = Panel::new(left_dir.clone())
            .with_context(|| format!("cannot read directory {}", left_dir.display()))?;
        let mut right = Panel::new(right_dir.clone())
            .with_context(|| format!("cannot read directory {}", right_dir.display()))?;
        // each panel as it was left, where the state file says; the
        // shared settings where it does not (a first run, or a state
        // file older than per-panel looks)
        let looks = state::load().0.panels;
        let (groups, group_warnings) = config::SortGroupRule::compile(&config.sort_group);
        warnings.extend(group_warnings);
        let groups = (!groups.is_empty()).then(|| Arc::new(groups));
        for (i, panel) in [&mut left, &mut right].into_iter().enumerate() {
            panel.sort_groups = groups.clone();
            match looks.get(i) {
                Some(look) => look.put_on(panel),
                None => {
                    panel.show_hidden = config.show_hidden;
                    panel.sort_key = config::sort_key_from_name(&config.sort_key);
                    panel.sort_reverse = config.sort_reverse;
                    panel.list_mode = config::list_mode_from_name(&config.listing);
                }
            }
            let _ = panel.reload();
        }
        for (panel, name) in [&mut left, &mut right].into_iter().zip(&cursors) {
            if let Some(name) = name {
                panel.select_name(name);
            }
        }
        let (keymap, keymap_warnings) = full_keymap(&config);
        warnings.extend(keymap_warnings);
        let (contexts, _) = config.key_contexts();
        let (viewer_keys, viewer_warnings) = keymap::build_viewer(&contexts.viewer);
        let (editor_keys, editor_warnings) = keymap::build_editor(&contexts.editor);
        let (dialog_keys, dialog_warnings) = keymap::build_dialog(&contexts.dialog);
        warnings.extend(viewer_warnings);
        warnings.extend(editor_warnings);
        warnings.extend(dialog_warnings);
        let watch = if config.watch {
            let (watch, warning) = build_watch();
            warnings.extend(warning);
            watch
        } else {
            None
        };
        // no subshell behind an editor or a viewer: mcedit is not a
        // file manager, and a pty nobody can reach is a process to no end
        let subshell = if config.subshell && startup.is_panels() {
            let (cols, rows) = ratatui::crossterm::terminal::size().unwrap_or((80, 24));
            match Subshell::spawn(&left.local_cwd(), cols, rows) {
                Ok(sub) => Some(sub),
                Err(err) => {
                    warnings.push(format!("subshell disabled: {err}"));
                    None
                }
            }
        } else {
            None
        };
        let (listing_format, format_warnings) = format::parse(&config.listing_format);
        warnings.extend(format_warnings);
        warnings.extend(crate::ui::init_highlight(&config.highlight));
        let status = if warnings.is_empty() {
            None
        } else {
            Some(format!(" {} ", warnings.join(" · ")))
        };
        // a panel that starts in tree mode (`listing = "tree"`) needs
        // its figure before the first draw
        let trees = [&left, &right].map(|panel| {
            (panel.list_mode == ListMode::Tree)
                .then(|| Tree::new(&panel.local_cwd(), panel.show_hidden))
        });
        let (git_tx, git_rx) = std::sync::mpsc::channel();
        // command history survives sessions (it lives in the state file)
        let mut cmdline = CmdLine::default();
        cmdline.restore_history(state::load().0.cmd_history);
        // both front ends: the window never sets these any other way
        ui::set_editor_look(&config);
        Ok(App {
            panels: [left, right],
            table_states: [TableState::default(), TableState::default()],
            active: 0,
            status,
            panel_rows: 1,
            dialog: None,
            jobs: Vec::new(),
            undo: Vec::new(),
            trash: None,
            procs: None,
            disks: None,
            filter_sets_on: [Vec::new(), Vec::new()],
            file_history: state::load().0.file_history,
            du_queue: std::collections::VecDeque::new(),
            hidden: None,
            marks_before: [None, None],
            remote: None,
            subscribers: Vec::new(),
            told: Default::default(),
            visits: state::load().0.visits,
            visited: [String::new(), String::new()],
            compare_then_sync: false,
            sync_scan: None,
            pending_key: None,
            sync_return: None,
            screens: Vec::new(),
            current: None,
            screen_list: None,
            quick_view: None,
            info: None,
            listing_format,
            trees,
            disk: [None, None],
            menu: None,
            help: None,
            cmdline,
            quick_search: None,
            field_popup: None,
            last_report: None,
            hit_walk: None,
            find: None,
            connect: None,
            connections: Vec::new(),
            remote_edit: None,
            du: None,
            compare: None,
            panelize: None,
            watch,
            dirty: true,
            prefix_cx: false,
            repaint: false,
            title_shown: None,
            notices: Vec::new(),
            areas: Areas::default(),
            dialog_rows: None,
            form_hits: Vec::new(),
            last_click: None,
            esc_at: None,
            git_info: [None, None],
            git_seen: [None, None],
            du_mode: [None, None],
            du_seen: [None, None],
            du_cache: std::collections::HashMap::new(),
            git_scanners: [
                git::Scanner::new(0, git_tx.clone()),
                git::Scanner::new(1, git_tx),
            ],
            git_rx,
            // what the file said, apart from the command line's flags,
            // for a reload to tell an edit from them
            loaded: config::load().0,
            config,
            keymap,
            viewer_keys,
            editor_keys,
            dialog_keys,
            pending_exec: None,
            subshell,
            subshell_headless: false,
            external_menubar: false,
            menu_requested: false,
            standalone: !startup.is_panels(),
            quit: false,
        })
    }

    /// Open what the command line asked to come up on. Fails rather
    /// than dropping the user into the panels: `rcedit binary-file`
    /// that quietly turned into a file manager would be worse than an
    /// error message.
    pub fn open_startup(&mut self, startup: Startup) -> Result<()> {
        match startup {
            Startup::Panels => return Ok(()),
            Startup::Edit(files) => {
                for file in &files {
                    let title = file.display().to_string();
                    self.open_internal_editor(file, title);
                }
                // several files open as several screens, and the one in
                // front is the first named, not the last opened
                if !self.screens.is_empty() {
                    self.current = Some(0);
                }
            }
            Startup::View(_) => self.open_viewer(false),
            Startup::Diff(_, _) => self.open_diff(),
        }
        if self.screens.is_empty() {
            let why = self.status.take().unwrap_or_default();
            anyhow::bail!("{}", why.trim().trim_matches('-').trim());
        }
        Ok(())
    }

    /// The per-frame background work: drain the channels the worker
    /// threads report through, retire an abandoned ESC prefix, and say
    /// whether anything is still moving (which is what decides between
    /// a lazy and a busy poll timeout).
    ///
    /// Split out of [`Self::run`] so a front end that does not own its
    /// event loop can do the same work: `rcmd-egui` calls this once per
    /// egui frame and then draws the same [`ui::draw`] into a window.
    pub fn tick(&mut self) -> bool {
        // what the background work says on the status line is worth a
        // frame of its own: a job that ends, the last directory sized,
        // arrive with nothing else moving to draw them
        let status_before = self.status.clone();
        self.note_visits();
        self.drain_remote();
        self.drain_job();
        self.drain_find();
        let fuzzy = self.drain_fuzzy();
        self.drain_connect();
        self.drain_du();
        self.drain_compare();
        self.drain_sync_scan();
        if self.poll_diff() {
            self.dirty = true;
        }
        self.drain_panelize();
        self.poll_loads();
        self.update_watches();
        self.tick_watch();
        self.follow_tick();
        self.update_quick_view();
        self.git_tick();
        self.du_tick();
        self.disk_tick();
        self.subshell_tick();
        // an abandoned ESC prefix becomes a real Escape, like MC
        if let Some(at) = self.esc_at
            && at.elapsed() >= Duration::from_millis(self.config.esc_timeout_ms)
        {
            self.esc_at = None;
            self.dirty = true;
            self.dispatch_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        }
        if self.status != status_before {
            self.dirty = true;
        }
        let loading = self.panels.iter().any(Panel::is_loading);
        // a change waiting on a dialog to close is not something
        // to spin over: it cannot be acted on until the dialog goes
        let watch_pending = self.watch_can_fire()
            && self
                .watch
                .as_ref()
                .is_some_and(|w| w.dirty.iter().any(Option::is_some));
        // "busy" is anything that moves on its own: a job's
        // progress, a listing still arriving, a followed file
        !self.jobs.is_empty()
            || self.compare.is_some()
            || self.sync_scan.is_some()
            || self.panelize.is_some()
            || self.find.is_some()
            || (fuzzy && matches!(&self.dialog, Some(Dialog::Fuzzy(d)) if d.walking.is_some()))
            || self.connect.is_some()
            || self.du.is_some()
            || loading
            || watch_pending
            || self.esc_at.is_some()
            || self.subshell.as_ref().is_some_and(|s| !s.ready())
            || self.viewer().is_some_and(|v| v.follow)
            || self.diff().is_some_and(DiffView::is_pending)
    }

    /// The session is over: quit was asked for, or the last screen of a
    /// standalone editor/viewer/diff closed with nothing underneath it.
    pub fn exiting(&self) -> bool {
        self.quit || (self.standalone && self.screens.is_empty())
    }

    /// Something on screen changed since the last frame.
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// Say a frame is owed - a front end calls this when an event
    /// arrives, whatever the event turns out to be.
    pub fn set_dirty(&mut self) {
        self.dirty = true;
    }

    /// A frame has been drawn.
    pub fn clear_dirty(&mut self) {
        self.dirty = false;
    }

    /// C-l asked for the screen to be thrown away before the next draw;
    /// taking it clears it.
    pub fn take_repaint(&mut self) -> bool {
        std::mem::take(&mut self.repaint)
    }

    /// The command a key press queued, if any. What running it means is
    /// the front end's: a terminal hands over the tty, a window cannot.
    pub fn take_exec(&mut self) -> Option<Exec> {
        self.pending_exec.take()
    }

    /// The front end has no terminal behind the subshell: whatever the
    /// shell writes goes to a parser that never answers a query, so
    /// the shim keeps answering while a session is on screen.
    pub fn set_subshell_headless(&mut self) {
        self.subshell_headless = true;
    }

    /// The front end draws the menu bar itself, above the grid: the
    /// terminal build's bar row and its dropdowns stay off, and F9
    /// becomes a request the front end reads with
    /// [`Self::take_menu_request`].
    pub fn set_external_menubar(&mut self) {
        self.external_menubar = true;
    }

    pub fn external_menubar(&self) -> bool {
        self.external_menubar
    }

    /// F9 since the last call, with an external menu bar; taking it
    /// clears it.
    pub fn take_menu_request(&mut self) -> bool {
        std::mem::take(&mut self.menu_requested)
    }

    /// Whether an F9 is waiting to be taken.
    pub fn menu_requested(&self) -> bool {
        self.menu_requested
    }

    /// Which menu bar an external one should show, and whether it
    /// may act: the panels' bar is greyed under a dialog, a job, the
    /// help or a viewer, the editor's under one of the editor's own
    /// prompts. What is on top takes the keys, and a menu entry run
    /// from under it would act on a screen nobody is looking at.
    pub fn menu_bar_for(&self) -> (MenuBarFor, bool) {
        if self.editor().is_some() {
            let busy = self.fg_job().is_some()
                || self.dialog.is_some()
                || self.screen_list.is_some()
                || self.field_popup.is_some()
                || self
                    .editor()
                    .is_some_and(|st| st.prompt.is_some() || st.menu.is_some());
            return (MenuBarFor::Editor, !busy);
        }
        let busy = self.fg_job().is_some()
            || self.connect.is_some()
            || self.find.is_some()
            || self.dialog.is_some()
            || self.help.is_some()
            || self.screen_list.is_some()
            || self.field_popup.is_some()
            || self.viewer().is_some()
            || self.diff().is_some()
            || self.menu.is_some()
            || self.quick_search.is_some();
        (MenuBarFor::Panels, !busy)
    }

    /// An entry of [`MENUS`] chosen from an external menu bar - the
    /// same call the terminal build's dropdown makes on Enter, so the
    /// Left and Right menus land on their own panel either way.
    pub fn run_menu_entry(&mut self, menu: usize, action: Action) {
        self.run_menu_action(menu, action);
    }

    /// An entry of [`EDIT_MENUS`] chosen from an external menu bar.
    pub fn run_edit_menu_entry(&mut self, action: EditMenuAction) {
        self.run_edit_menu_action(action);
    }

    /// Tell the subshell how big its terminal now is.
    pub fn resize_subshell(&mut self, cols: u16, rows: u16) {
        if let Some(sub) = self.subshell.as_mut() {
            sub.resize(cols, rows);
        }
    }

    /// Quitting with jobs still running would orphan them, so the quit
    /// is refused and says why.
    pub fn hold_quit_for_jobs(&mut self) {
        if self.quit && !self.jobs.is_empty() {
            self.quit = false;
            self.status = Some(format!(
                " {} job(s) still running - C-x j lists them (Esc/c cancels) ",
                self.jobs.len()
            ));
        }
    }

    /// On the way out: nothing started here outlives the session.
    pub fn cancel_background(&mut self) {
        for job in &self.jobs {
            job.handle.cancel();
        }
        if let Some(find) = &self.find {
            find.handle.cancel();
        }
    }

    /// What the window or terminal title says: the program, and where
    /// the active panel is - and while jobs run, how far along they are,
    /// which is what a title is looked at for from another window.
    pub fn title(&self) -> String {
        let place = self.panels[self.active].display_path();
        match self.jobs_percent() {
            Some(pct) => format!("[{pct}%] rcmd - {place}"),
            None => format!("rcmd - {place}"),
        }
    }

    /// How far the running jobs are, together: by bytes where they
    /// count bytes, by items where they do not. `None` with none
    /// running.
    pub fn jobs_percent(&self) -> Option<u64> {
        let running = self.jobs.iter().filter(|j| !j.handle.is_held());
        let (mut done, mut total) = (0u64, 0u64);
        for job in running {
            let (d, t) = match job.total_bytes {
                0 => (job.files_done, job.total_files),
                bytes => (job.bytes_done, bytes),
            };
            // a job still counting has no total yet: it is at 0%
            let t = t.max(1);
            done += d.min(t) * 1000 / t;
            total += 1000;
        }
        (total > 0).then(|| done * 100 / total)
    }

    /// Ring for the jobs that finished since the last frame: the bell
    /// always - it reaches the user through tmux and ssh - and a
    /// desktop notice in the terminals known to pass one on.
    fn ring_notices(&mut self) {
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

    /// Set the terminal's title when the place it names has changed.
    fn update_title(&mut self) {
        if !self.config.terminal_title {
            return;
        }
        let title = self.title();
        if self.title_shown.as_deref() != Some(title.as_str()) {
            let _ = ratatui::crossterm::execute!(
                std::io::stdout(),
                ratatui::crossterm::terminal::SetTitle(&title)
            );
            self.title_shown = Some(title);
        }
    }

    pub fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        let mut last_frame = Instant::now();
        while !self.exiting() {
            let busy = self.tick();
            // ...and a frame is drawn when something changed, when
            // something is moving, or once in a while regardless - the
            // last of those is insurance against a state change that
            // forgot to say so, and at one frame every two seconds it
            // costs nothing.
            if self.dirty || busy || last_frame.elapsed() >= IDLE_FRAME {
                if self.take_repaint() {
                    terminal.clear()?;
                }
                terminal.draw(|frame| ui::draw(frame, self))?;
                self.update_title();
                self.ring_notices();
                self.dirty = false;
                last_frame = Instant::now();
            }
            let timeout = if busy { BUSY_POLL } else { IDLE_POLL };
            if event::poll(timeout)? {
                // whatever the event turns out to be, the screen may
                // answer it
                self.dirty = true;
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => self.on_key(key),
                    Event::Paste(text) => self.on_paste(&text),
                    Event::Mouse(mouse) => self.on_mouse(mouse),
                    Event::Resize(cols, rows) => self.resize_subshell(cols, rows),
                    _ => {}
                }
            }
            if let Some(exec) = self.take_exec() {
                if self.subshell.is_some() && !matches!(exec, Exec::Quiet(_)) {
                    // Ctrl+O and typed commands live in the subshell;
                    // Quiet (editors, openers) stays a one-shot child
                    self.subshell_session(terminal, exec)?;
                } else {
                    self.execute(terminal, exec)?;
                    self.finish_remote_edit();
                }
            }
            self.hold_quit_for_jobs();
        }
        self.cancel_background();
        Ok(())
    }

    fn poll_loads(&mut self) {
        for i in 0..2 {
            match self.panels[i].poll_pending() {
                Some(Err(err)) => {
                    self.status = Some(format!(" {err} "));
                    self.dirty = true;
                }
                Some(Ok(())) => self.dirty = true,
                None => {}
            }
        }
    }
}
impl App {
    /// The job whose dialog is on screen (modal); background jobs run
    /// without one until they finish or need an answer.
    /// The subshell's own prompt for the command line - only while the
    /// shell stands where the panel does, or it would name a directory
    /// the panel has left (the two sync before the next command).
    pub fn subshell_prompt(&mut self) -> Option<String> {
        let here = self.panels[self.active].local_cwd();
        let sub = self.subshell.as_mut()?;
        (sub.cwd() == here).then(|| sub.prompt()).flatten()
    }

    /// A tree panel looks again around its selection after something
    /// changed the directories under it.
    pub(super) fn refresh_trees(&mut self) {
        for side in [0, 1] {
            if self.panels[side].list_mode == ListMode::Tree
                && let Some(tree) = self.trees[side].as_mut()
            {
                tree.refresh();
            }
        }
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
    fn release_queued(&mut self) {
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

    fn drain_job(&mut self) {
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
                            let _ = job.handle.replies.send(Reply::OverwriteAll);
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
                self.last_report = Some((job.title.clone(), std::mem::take(&mut job.skips)));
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

    /// MC's ESC-as-Meta prefix, for terminals without working F-keys or
    /// Alt: a lone Esc waits for a follow-up key - a digit becomes an
    /// F-key (Esc 1 = F1 … Esc 0 = F10), anything else gets Alt added
    /// (Esc t = Alt+T, Esc Enter = Alt+Enter), and Esc Esc is a real
    /// Escape. Fast Esc+key already arrives as Alt from the terminal;
    /// this handles the deliberate, slow-typed form.
    pub fn on_key(&mut self, key: KeyEvent) {
        if self.esc_at.take().is_some() {
            match key.code {
                KeyCode::Char(c @ '0'..='9') if key.modifiers.is_empty() => {
                    let n = if c == '0' { 10 } else { c as u8 - b'0' };
                    self.on_key(KeyEvent::new(KeyCode::F(n), KeyModifiers::NONE));
                    return;
                }
                KeyCode::Esc => {} // deliberate double-Esc: a real Escape
                _ => {
                    self.on_key(KeyEvent::new(key.code, key.modifiers | KeyModifiers::ALT));
                    return;
                }
            }
        } else if key.code == KeyCode::Esc && !kitty_keys() {
            // with the kitty protocol an Esc is only ever an Esc, and
            // the F-keys arrive as themselves: no prefix to wait for
            self.esc_at = Some(Instant::now());
            self.status = Some(" ESC-  (1..0 = F1..F10, key = Alt+key, Esc = Esc) ".into());
            return;
        }
        self.dispatch_key(key);
    }

    fn dispatch_key(&mut self, key: KeyEvent) {
        self.status = None;
        if self.screen_list.is_some() {
            self.on_screen_list_key(key);
            return;
        }
        if self.field_popup.is_some() {
            self.on_field_popup_key(key);
            return;
        }
        // help over a dialog, an editor or a viewer takes the keys until
        // it closes, and closing it lands back where F1 was pressed
        if self.help.is_some() {
            self.on_help_key(key);
            return;
        }
        if key.code == KeyCode::F(1) && self.help_here() {
            return;
        }
        // mc's M-h inside a field: its history as a list to pick from,
        // rather than M-p pressed until the right one comes round
        if key.code == KeyCode::Char('h')
            && key.modifiers == KeyModifiers::ALT
            && self.open_field_popup()
        {
            return;
        }
        // M-Tab completes in any field, as it does on the command line
        // (which the panels handle themselves, Tab included)
        if key.code == KeyCode::Tab
            && key.modifiers == KeyModifiers::ALT
            && !self.on_panels()
            && self.complete_focused(false)
        {
            return;
        }
        // M-` reaches the list from wherever you are - that is the
        // point of it - but not out from under a modal question
        if key.code == KeyCode::Char('`')
            && key.modifiers.contains(KeyModifiers::ALT)
            && self.fg_job().is_none()
            && self.connect.is_none()
            && self.find.is_none()
            && self.dialog.is_none()
            && self.help.is_none()
            && !self
                .editor()
                .is_some_and(|st| st.prompt.is_some() || st.menu.is_some())
            && !self
                .viewer()
                .is_some_and(|v| v.prompt.is_some() || v.goto.is_some() || v.confirm_quit.is_some())
        {
            self.open_screen_list();
            return;
        }
        if self.fg_job().is_some() {
            self.on_job_key(key);
        } else if self.connect.is_some() {
            self.on_connect_key(key);
        } else if self.find.is_some() {
            self.on_find_key(key);
        } else if self.dialog.is_some() {
            self.on_dialog_key(key);
        } else if self.help.is_some() {
            self.on_help_key(key);
        } else if self.editor().is_some() {
            self.on_editor_key(key);
        } else if self.viewer().is_some() {
            self.on_viewer_key(key);
        } else if self.diff().is_some() {
            self.on_diff_key(key);
        } else if self.menu.is_some() {
            self.on_menu_key(key);
        } else if self.quick_search.is_some() {
            self.on_quick_search_key(key);
        } else {
            self.on_panel_key(key);
        }
    }

    /// Run an action by the name the keymap and the socket use - the
    /// window's context menu picks them that way. False = no such name.
    pub fn run_named_action(&mut self, name: &str) -> bool {
        match keymap::parse_action(name) {
            Some(action) => {
                self.run_action(action);
                self.dirty = true;
                true
            }
            None => false,
        }
    }

    /// Leave, taking the scratch files any open viewer was reading
    /// with us - they were made for this session.
    fn quit_now(&mut self) {
        for screen in self.screens.drain(..) {
            if let Screen::Viewer(v) = screen {
                for temp in v.temps {
                    let _ = std::fs::remove_file(temp);
                }
            }
        }
        self.current = None;
        self.quit = true;
    }

    /// M-`: mc's screen list. Row 0 is the panels, which are what is
    /// underneath every screen rather than one of them.
    fn open_screen_list(&mut self) {
        self.screen_list = Some(self.current.map(|at| at + 1).unwrap_or(0));
    }

    fn on_screen_list_key(&mut self, key: KeyEvent) {
        let Some(mut row) = self.screen_list else {
            return;
        };
        let rows = self.screens.len() + 1;
        match key.code {
            KeyCode::Esc | KeyCode::Char('`') => self.screen_list = None,
            KeyCode::Up | KeyCode::BackTab => {
                self.screen_list = Some((row + rows - 1) % rows);
            }
            KeyCode::Down | KeyCode::Tab => {
                row = (row + 1) % rows;
                self.screen_list = Some(row);
            }
            KeyCode::Enter => {
                self.screen_list = None;
                self.current = row.checked_sub(1);
            }
            _ => {}
        }
    }

    /// The diff on top, if the screen on top is one.
    pub fn diff(&self) -> Option<&DiffView> {
        match self.screens.get(self.current?) {
            Some(Screen::Diff(d)) => Some(d),
            _ => None,
        }
    }

    pub fn diff_mut(&mut self) -> Option<&mut DiffView> {
        match self.screens.get_mut(self.current?) {
            Some(Screen::Diff(d)) => Some(d),
            _ => None,
        }
    }

    /// Put a new screen on top and switch to it.
    fn open_screen(&mut self, screen: Screen) {
        self.screens.push(screen);
        self.current = Some(self.screens.len() - 1);
    }

    /// Take the screen on top out of the list; the panels come back up,
    /// which is where mc lands after closing one too - unless there are
    /// no panels to land on, `rcedit a b` having opened two screens and
    /// nothing underneath them.
    fn take_current_screen(&mut self) -> Option<Screen> {
        let at = self.current.take()?;
        let screen = (at < self.screens.len()).then(|| self.screens.remove(at));
        if self.standalone && !self.screens.is_empty() {
            self.current = Some(at.min(self.screens.len() - 1));
        }
        screen
    }

    fn on_job_key(&mut self, key: KeyEvent) {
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
            KeyCode::Esc => Some(Reply::Abort),
            KeyCode::Char('o') => matches!(ask, Ask::Overwrite { .. }).then_some(Reply::Overwrite),
            KeyCode::Char('a') => {
                matches!(ask, Ask::Overwrite { .. }).then_some(Reply::OverwriteAll)
            }
            KeyCode::Char('r') => matches!(ask, Ask::Error { .. }).then_some(Reply::Retry),
            KeyCode::Char('s') => Some(Reply::Skip),
            KeyCode::Char('S') => Some(Reply::SkipAll),
            _ => None,
        };
        if let Some(reply) = reply {
            let _ = job.handle.replies.send(reply);
            job.ask = None;
        }
    }

    /// One key in the diff view.
    /// Close whatever screen is on top, cleaning up after a viewer.
    fn close_screen(&mut self) {
        match self.take_current_screen() {
            Some(Screen::Viewer(v)) => {
                for temp in v.temps {
                    let _ = std::fs::remove_file(temp);
                }
            }
            // a diff opened from the synchronize plan goes back to it
            Some(Screen::Diff(_)) => {
                if let Some(plan) = self.sync_return.take() {
                    self.dialog = Some(Dialog::Sync(plan));
                }
            }
            _ => {}
        }
    }

    /// A job with nothing special about it: the fields every one of them
    /// starts with, in one place.
    fn push_job(&mut self, title: String, handle: fsops::JobHandle) {
        self.push_job_kind(title, handle, false);
    }

    /// ...and the one job whose "skipped" is the point.
    fn push_job_kind(&mut self, title: String, handle: fsops::JobHandle, checking: bool) {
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

/// Inverse of [`ui::screen_col`]: the character index whose cell covers
/// screen column `target`, for mouse clicks.
fn col_at_screen(text: &str, target: usize) -> usize {
    rcmd_edit::col_at_screen(text, target, ui::tab_size())
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// Whether an image by its name: what the window paints as a picture.
pub fn is_image(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"
        )
    })
}

/// What a listing entry looks like to mc's `t` conditions.
fn menu_kind(entry: &entry::Entry) -> rcmd_core::usermenu::FileKind {
    use rcmd_core::entry::EntryKind;
    use rcmd_core::usermenu::FileKind;
    match entry.kind {
        EntryKind::Dir => FileKind::Dir,
        EntryKind::SymlinkDir => FileKind::LinkDir,
        EntryKind::SymlinkFile | EntryKind::SymlinkBroken => FileKind::Link,
        EntryKind::File if entry.is_executable() => FileKind::Executable,
        EntryKind::File => FileKind::File,
    }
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

/// A location that lives on a server rather than on this machine.
fn is_remote_url(target: &str) -> bool {
    remote::is_remote_url(target)
}

fn split_vfs_dest(input: &str) -> Option<(PathBuf, PathBuf)> {
    let (archive, inside) = input.split_once("://")?;
    Some((
        PathBuf::from(archive),
        PathBuf::from(inside.trim_matches('/')),
    ))
}

/// `cd`? Returns the target ("" = home) or None if this isn't a cd command.
fn parse_cd(cmd: &str) -> Option<&str> {
    let rest = cmd.strip_prefix("cd")?;
    if rest.is_empty() {
        return Some("");
    }
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    Some(rest.trim().trim_matches('"').trim_matches('\''))
}

/// Lexical path normalization: resolves `.` and `..` without touching the
/// filesystem, so `cd ..` yields a clean cwd for the panel title.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every setting must have a row, or it exists in the config and in
    /// the values array while being unreachable in the form - which is
    /// the other half of the mistake `Opt::Count` now prevents.
    #[test]
    fn every_option_has_a_row_in_the_form() {
        let mut seen = [false; OPT_COUNT];
        for row in OPTION_ROWS {
            match row {
                OptRow::Check(opt, _) | OptRow::Radio(opt, ..) => seen[*opt as usize] = true,
                OptRow::Head(_) | OptRow::Ratio(_) => {}
            }
        }
        let missing: Vec<usize> = seen
            .iter()
            .enumerate()
            .filter(|(_, shown)| !**shown)
            .map(|(i, _)| i)
            .collect();
        assert!(missing.is_empty(), "settings with no row: {missing:?}");
    }

    #[test]
    fn options_cursor_skips_section_headings() {
        let mut d = OptionsDialog {
            cursor: 1,
            values: [false; OPT_COUNT],
            ratio: 50,
            ok: true,
        };
        // every stop is a setting, never a heading, all the way down
        let mut seen = 0;
        for _ in 0..OPTION_ROWS.len() * 2 {
            d.step(1);
            if d.cursor == OPTION_ROWS.len() {
                seen += 1; // the button row
                continue;
            }
            assert!(
                OPTION_ROWS[d.cursor].selectable(),
                "landed on a heading at row {}",
                d.cursor
            );
        }
        assert!(seen >= 1, "never reached the button row");
        // and the same walking backwards
        for _ in 0..OPTION_ROWS.len() * 2 {
            d.step(-1);
            assert!(d.cursor == OPTION_ROWS.len() || OPTION_ROWS[d.cursor].selectable());
        }
    }

    #[test]
    fn options_toggle_flips_only_the_focused_setting() {
        // look the row up rather than hardcoding an index: the form
        // grows a section at a time as the parity work lands
        let hidden_row = OPTION_ROWS
            .iter()
            .position(|r| r.opt() == Some(Opt::Hidden))
            .expect("the form has a hidden-files row");
        let mut d = OptionsDialog {
            cursor: hidden_row,
            values: [false; OPT_COUNT],
            ratio: 50,
            ok: true,
        };
        d.toggle();
        assert!(d.get(Opt::Hidden));
        assert!(!d.get(Opt::Lynx));
        d.cursor = 0; // a heading: toggling does nothing (row 0 is one)
        d.toggle();
        assert_eq!(d.values.iter().filter(|v| **v).count(), 1);
    }

    #[test]
    fn options_ratio_nudges_within_bounds() {
        let ratio_row = OPTION_ROWS
            .iter()
            .position(|r| matches!(r, OptRow::Ratio(_)))
            .expect("the form has a ratio row");
        let mut d = OptionsDialog {
            cursor: ratio_row,
            values: [false; OPT_COUNT],
            ratio: 50,
            ok: true,
        };
        assert!(d.nudge(5));
        assert_eq!(d.ratio, 55);
        for _ in 0..20 {
            d.nudge(5);
        }
        assert_eq!(d.ratio, 80, "clamped at the top");
        for _ in 0..40 {
            d.nudge(-5);
        }
        assert_eq!(d.ratio, 20, "clamped at the bottom");
        // any other row ignores the nudge, so Left/Right still toggles
        d.cursor = OPTION_ROWS
            .iter()
            .position(|r| r.opt() == Some(Opt::Hidden))
            .unwrap();
        assert!(!d.nudge(5));
    }

    #[test]
    fn command_history_caps_and_dedups() {
        let mut cl = CmdLine::default();
        cl.push_history("ls");
        cl.push_history("ls"); // consecutive duplicate is dropped
        cl.push_history("pwd");
        assert_eq!(cl.history(), ["ls", "pwd"]);
        for i in 0..HISTORY_CAP + 10 {
            cl.push_history(&format!("cmd{i}"));
        }
        assert_eq!(cl.history().len(), HISTORY_CAP);
        // the oldest entries fell off the front, the newest is last
        assert_eq!(
            cl.history().last().unwrap(),
            &format!("cmd{}", HISTORY_CAP + 9)
        );
        assert!(!cl.history().contains(&"ls".to_string()));
    }

    #[test]
    fn restored_history_is_capped_too() {
        let mut cl = CmdLine::default();
        cl.restore_history((0..HISTORY_CAP + 5).map(|i| format!("c{i}")).collect());
        assert_eq!(cl.history().len(), HISTORY_CAP);
        assert_eq!(cl.history()[0], format!("c{}", 5));
    }

    #[test]
    fn parse_cd_variants() {
        assert_eq!(parse_cd("cd"), Some(""));
        assert_eq!(parse_cd("cd /tmp"), Some("/tmp"));
        assert_eq!(parse_cd("cd   sub dir"), Some("sub dir"));
        assert_eq!(parse_cd("cd \"my dir\""), Some("my dir"));
        assert_eq!(parse_cd("cdrecord -x"), None);
        assert_eq!(parse_cd("ls"), None);
    }

    #[test]
    fn normalize_resolves_dots_lexically() {
        assert_eq!(normalize(Path::new("/a/b/..")), PathBuf::from("/a"));
        assert_eq!(normalize(Path::new("/a/./b")), PathBuf::from("/a/b"));
        assert_eq!(normalize(Path::new("/../..")), PathBuf::from("/"));
        assert_eq!(normalize(Path::new("/a/b/../../c")), PathBuf::from("/c"));
    }

    #[test]
    fn cmdline_history_round_trip() {
        let mut cl = CmdLine::default();
        cl.push_history("first");
        cl.push_history("second");
        cl.push_history("second"); // consecutive duplicate is dropped
        assert_eq!(cl.history.len(), 2);
        cl.value = "draft".into();
        cl.hist_prev();
        assert_eq!(cl.value, "second");
        cl.hist_prev();
        assert_eq!(cl.value, "first");
        cl.hist_next();
        assert_eq!(cl.value, "second");
        cl.hist_next();
        assert_eq!(cl.value, "draft"); // back to the stashed draft
        assert_eq!(cl.hist_pos, None);
    }

    #[test]
    fn a_letter_walks_the_rows_that_start_with_it() {
        let rows = ["mc", "dark", "mc46", "midnight", "sand"];
        let m = KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE);
        // from the first `m`, the next one - not the first one again
        assert!(matches!(pick_key(&rows, 0, m), PickKey::Move(2)));
        assert!(matches!(pick_key(&rows, 2, m), PickKey::Move(3)));
        // ...and round the end back to the top
        assert!(matches!(pick_key(&rows, 3, m), PickKey::Move(0)));
        let z = KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE);
        assert!(matches!(pick_key(&rows, 1, z), PickKey::Ignored));
    }
}

#[cfg(test)]
mod change_mark_tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_string).collect()
    }

    #[test]
    fn lines_are_marked_against_the_saved_text() {
        let saved = lines("a\nb\nc\nd\ne");
        let now = lines("a\nB\nc\nnew\nd");
        let marks = line_marks(&saved, &now);
        assert_eq!(marks[0], 0);
        assert_eq!(marks[1], change::CHANGED);
        assert_eq!(marks[2], 0);
        assert_eq!(marks[3], change::ADDED);
        // e is gone from below d
        assert_eq!(marks[4], change::DELETED_BELOW);
        // nothing changed, nothing marked
        assert!(line_marks(&saved, &saved).iter().all(|&m| m == 0));
        // a first line deleted marks the top
        assert_eq!(
            line_marks(&lines("x\ny"), &lines("y"))[0],
            change::DELETED_BELOW
        );
    }
}
