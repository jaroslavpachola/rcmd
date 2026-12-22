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
use rcmd_core::fsops::{
    self, Answer, Carry, ErrorReply, ExistsReply, FileFacts, JobEvent, JobHandle, Rename,
    TransferOpts,
};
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
use crate::{config, git, keymap, signals, state, ui};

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

/// Everything that moves on its own, each with how [`App::tick`] takes
/// in its news and whether it is still going - which keeps the loop
/// polling briskly. A new one is added here, once: the two halves were
/// two lists, a call in `tick` and a term in its `busy`, kept in step
/// by hand.
type Source = (fn(&mut App), fn(&App) -> bool);
const SOURCES: &[Source] = &[
    (App::drain_remote, |_| false),
    (App::drain_job, |app| !app.jobs.is_empty()),
    (App::drain_find, |app| app.find.is_some()),
    (
        |app| {
            app.drain_fuzzy();
        },
        |app| matches!(&app.dialog, Some(Dialog::Fuzzy(d)) if d.walking.is_some()),
    ),
    (App::drain_connect, |app| app.connect.is_some()),
    (App::drain_du, |app| app.du.is_some()),
    (App::drain_compare, |app| app.compare.is_some()),
    (App::drain_sync_scan, |app| app.sync_scan.is_some()),
    (
        |app| {
            if app.poll_diff() {
                app.dirty = true;
            }
        },
        |app| app.diff().is_some_and(DiffView::is_pending),
    ),
    (App::drain_panelize, |app| app.panelize.is_some()),
    (App::poll_loads, |app| {
        app.panels.iter().any(Panel::is_loading)
    }),
    (App::update_watches, |_| false),
    // a change waiting on a dialog to close is not something to spin
    // over: it cannot be acted on until the dialog goes
    (App::tick_watch, |app| {
        app.watch_can_fire()
            && app
                .watch
                .as_ref()
                .is_some_and(|w| w.dirty.iter().any(Option::is_some))
    }),
    (App::follow_tick, |app| {
        app.viewer().is_some_and(|v| v.follow)
    }),
    (App::update_quick_view, |_| false),
    (App::git_tick, |_| false),
    (App::du_tick, |_| false),
    (App::disk_tick, |_| false),
    (App::subshell_tick, |app| {
        app.subshell.as_ref().is_some_and(|s| !s.ready())
    }),
];

/// What a job left alone: its title, and each path it skipped with why.
pub struct SkipReport {
    pub title: String,
    pub skips: Vec<(PathBuf, String)>,
}

/// What remote-control subscribers were last told of the active panel:
/// where it is, the name under its cursor, how many are marked.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Told {
    dir: String,
    cursor: String,
    marked: usize,
}

/// Where [`App::route_exec`] sends a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecRoute {
    /// The subshell: the terminal's own screen, or the window's pane.
    Shell,
    /// A child of its own, the terminal handed over or detached.
    Child,
}

/// A command for the front end to run: typed, quiet (an editor or an
/// opener, no pause after), or a shell of its own.
pub enum Exec {
    Command(String),
    /// Like Command, but without the "Press Enter" pause - for editors
    /// and [[open]] rules (append `&` in the rule for GUI apps).
    Quiet(String),
    Shell,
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
mod jobs;
mod macros;
mod menus;
mod mouse;
mod palette;
mod panel;
mod reload;
mod repo;
mod search;
mod side;
mod term;
mod viewer;
mod watch;

use clipboard::{clip_file_read, clipboard_get, clipboard_set};
pub use du::Order;
use du::{DuJob, DuNext};
pub use editor::*;
pub use forms::*;
pub use jobs::*;
pub use macros::{Expanded, Macros, expand_template, names_other_panel};
pub use menus::*;
pub use side::Side;
use term::Tty;
pub use term::*;
pub use viewer::*;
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
    HidePanel(Side),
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
    Drives(Side),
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
    /// mc's Sort order dialog: every order and switch, each with a
    /// letter, the ones in use marked.
    SortOrder,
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

/// Where an App keeps its state and reads its config: the user's own,
/// as the environment names them, or a test's.
#[derive(Clone, Debug, Default)]
pub struct AppFiles {
    pub state: Option<PathBuf>,
    pub config: Option<PathBuf>,
}

impl AppFiles {
    /// `$XDG_STATE_HOME/rcmd/state.toml` and `$XDG_CONFIG_HOME/rcmd/config.toml`,
    /// or their fallbacks under `$HOME`.
    pub fn from_env() -> AppFiles {
        AppFiles {
            state: state::state_path(),
            config: config::config_path(),
        }
    }
}

pub struct App {
    /// Where its state and config live.
    files: AppFiles,
    pub panels: [Panel; 2],
    pub table_states: [TableState; 2],
    pub active: Side,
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
    /// What a panel shows in place of its listing, if one does: the
    /// live preview (Ctrl+X q) or the info pane (Ctrl+X i), never both.
    pub pane: Option<Pane>,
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
    /// The last job that skipped anything.
    pub last_report: Option<SkipReport>,
    /// The find results a viewer or editor was opened from, which M-.
    /// and M-, walk.
    pub hit_walk: Option<HitWalk>,
    pub find: Option<FindState>,
    pub connect: Option<ConnectState>,
    /// Live remote connections by URL prefix; weak so that leaving a
    /// remote directory on both panels closes the connection.
    connections: Vec<(String, Weak<dyn RemoteFs>)>,
    remote_edit: Option<RemoteEdit>,
    /// Said on stderr once the terminal is the user's again.
    exit_notes: Vec<String>,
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
    hidden: Option<Side>,
    /// The marks each panel had before the last thing that cleared
    /// them, for `C-x m`.
    marks_before: [Option<std::collections::HashSet<std::ffi::OsString>>; 2],
    /// The socket other processes drive this instance through; None
    /// when it could not be opened, which is not fatal.
    remote: Option<crate::remote::Server>,
    /// Scripts listening for what the panels do, each with the kinds
    /// of event it asked for; and what they were last told.
    subscribers: Vec<(Vec<String>, std::sync::mpsc::Sender<String>)>,
    told: Told,
    /// Where the panels have been, this session and every one before:
    /// the hotlist's recent half is ranked by it. Merged back into the
    /// state file on the way out.
    visits: Vec<state::Visit>,
    /// What each panel was showing when its last visit was counted, so
    /// one cd counts once however many redraws follow it.
    visited: [String; 2],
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
    /// Disk usage mode, per panel, with the order it replaced, to go
    /// back to.
    pub du_mode: [Option<Order>; 2],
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
        warnings: Vec<String>,
        startup: &Startup,
    ) -> Result<Self> {
        App::new_in(dirs, config, warnings, startup, AppFiles::from_env())
    }

    /// [`App::new`] keeping its state and reading its config where
    /// `files` says rather than where the environment does: a test's
    /// App lives in a directory of its own, and never touches the
    /// user's files.
    pub fn new_in(
        dirs: &[PathBuf],
        config: Config,
        mut warnings: Vec<String>,
        startup: &Startup,
        files: AppFiles,
    ) -> Result<Self> {
        // read once: what the panels, the command line and the logs
        // start from
        let saved = files
            .state
            .as_deref()
            .map_or_else(state::State::default, |path| state::load_at(path).0);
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
        // A panel no directory was named for can pick up where it was
        // left: the right one does, the left one when asked - it is the
        // one that starts where the shell is. A directory that has since
        // gone away is no reason to refuse to start.
        let left_dir = match config.restore_left_dir && dirs.is_empty() && startup.is_panels() {
            true => saved.panel_dir(Side::Left),
            false => None,
        };
        let left_dir = left_dir.map_or_else(|| dir_at(0), Ok)?;
        let right_dir = if dirs.len() > 1 {
            dir_at(1)?
        } else {
            config
                .restore_other_dir
                .then(|| saved.panel_dir(Side::Right))
                .flatten()
                .unwrap_or_else(|| left_dir.clone())
        };
        let mut left = Panel::new(left_dir.clone())
            .with_context(|| format!("cannot read directory {}", left_dir.display()))?;
        let mut right = Panel::new(right_dir.clone())
            .with_context(|| format!("cannot read directory {}", right_dir.display()))?;
        // each panel as it was left, where the state file says; the
        // shared settings where it does not (a first run, or a state
        // file older than per-panel looks)
        let looks = saved.panels.clone();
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
        cmdline.restore_history(saved.cmd_history.clone());
        // both front ends: the window never sets these any other way
        ui::set_editor_look(&config);
        Ok(App {
            files,
            panels: [left, right],
            table_states: [TableState::default(), TableState::default()],
            active: Side::Left,
            status,
            panel_rows: 1,
            dialog: None,
            jobs: Vec::new(),
            undo: Vec::new(),
            trash: None,
            procs: None,
            disks: None,
            filter_sets_on: [Vec::new(), Vec::new()],
            file_history: saved.file_history.clone(),
            du_queue: std::collections::VecDeque::new(),
            hidden: None,
            marks_before: [None, None],
            remote: None,
            subscribers: Vec::new(),
            told: Default::default(),
            visits: saved.visits.clone(),
            visited: [String::new(), String::new()],
            sync_scan: None,
            pending_key: None,
            sync_return: None,
            screens: Vec::new(),
            current: None,
            screen_list: None,
            pane: None,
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
            exit_notes: Vec::new(),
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
                git::Scanner::new(Side::Left, git_tx.clone()),
                git::Scanner::new(Side::Right, git_tx),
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

    /// Where this App keeps its state and reads its config.
    pub fn files(&self) -> &AppFiles {
        &self.files
    }

    /// The state file as it is now: another instance may have saved
    /// since this one started.
    pub(crate) fn load_state(&self) -> state::State {
        self.files
            .state
            .as_deref()
            .map_or_else(state::State::default, |path| state::load_at(path).0)
    }

    /// Change the state file, this App's: read, changed, written whole.
    pub(crate) fn update_state(&self, f: impl FnOnce(&mut state::State)) -> Result<()> {
        match &self.files.state {
            Some(path) => state::update_at(path, f),
            None => Ok(()),
        }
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
        for (take_in, _) in SOURCES {
            take_in(self);
        }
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
        // "busy" is anything that moves on its own: a job's progress, a
        // listing still arriving, a followed file - or a lone Esc
        // waiting to see whether a key follows it
        self.esc_at.is_some() || SOURCES.iter().any(|(_, going)| going(self))
    }

    /// Brought up on an editor, a viewer or a diff, with no panels
    /// underneath it.
    pub fn is_standalone(&self) -> bool {
        self.standalone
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
        let exec = self.pending_exec.take()?;
        // a command for a shell whose hook has gone quiet would wait for
        // a prompt that never comes: the shell is given up, and this
        // command and the rest run one-shot (PLAN11 D2.6)
        if matches!(exec, Exec::Command(_))
            && let Some(sub) = self.subshell.as_mut()
            && sub.silent()
        {
            sub.give_up("the subshell stopped reporting its prompt");
            self.status = sub.note.take();
            self.subshell = None;
        }
        Some(exec)
    }

    /// The front end has no terminal behind the subshell: whatever the
    /// shell writes goes to a parser that never answers a query, so
    /// the shim keeps answering while a session is on screen.
    pub fn set_subshell_headless(&mut self) {
        self.subshell_headless = true;
        // the shell App::new started had the terminal's TERM, or none:
        // started again, unused yet, with an identity of its own
        if let Some(old) = self.subshell.take() {
            let dir = self.panels[self.active].local_cwd();
            let (cols, rows) = old.size();
            drop(old);
            match Subshell::spawn_headless(&dir, cols, rows) {
                Ok(sub) => self.subshell = Some(sub),
                Err(err) => self.status = Some(format!(" subshell disabled: {err} ")),
            }
        }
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
    ///
    /// A name is anyone's - a tarball's, a server's - and the terminal
    /// gets the title raw, so control characters are dropped: a BEL
    /// ended the title and an escape after it was obeyed (an OSC 52
    /// sets the clipboard). The bidi overrides go too, which would turn
    /// the rest of it around.
    pub fn title(&self) -> String {
        let place: String = self.panels[self.active]
            .display_path()
            .chars()
            .filter(|&c| !c.is_control() && !is_bidi_override(c))
            .collect();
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

    /// Whether a frame is owed: when something changed, when something
    /// is moving, or once in a while regardless - the last is insurance
    /// against a state change that forgot to say so, and at one frame
    /// every two seconds it costs nothing. Both front ends ask.
    pub fn frame_due(&self, busy: bool, last_frame: Instant) -> bool {
        self.dirty || busy || last_frame.elapsed() >= IDLE_FRAME
    }

    /// How long to wait for input before the next tick: briefly while
    /// something moves, longer when nothing does. The terminal polls
    /// for it; the window asks to be woken after it.
    pub fn poll_interval(busy: bool) -> Duration {
        match busy {
            true => BUSY_POLL,
            false => IDLE_POLL,
        }
    }

    /// Where a queued command runs: in the subshell, which keeps its
    /// state between commands - unless it is `Exec::Quiet` (an editor,
    /// an opener), or there is no subshell - or as a child of its own.
    pub fn route_exec(&self, exec: &Exec) -> ExecRoute {
        match !matches!(exec, Exec::Quiet(_)) && self.subshell_alive() {
            true => ExecRoute::Shell,
            false => ExecRoute::Child,
        }
    }

    pub fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        let mut last_frame = Instant::now();
        let tty = Tty::open();
        while !self.exiting() && !signals::ended() {
            let busy = self.tick();
            if self.frame_due(busy, last_frame) {
                if self.take_repaint() {
                    terminal.clear()?;
                }
                terminal.draw(|frame| ui::draw(frame, self))?;
                self.update_title();
                self.ring_notices();
                self.dirty = false;
                last_frame = Instant::now();
            }
            if let Some(event) = tty.next_event(App::poll_interval(busy))? {
                // whatever the event turns out to be, the screen may
                // answer it
                self.dirty = true;
                match event {
                    Event::Key(key) if key.kind == KeyEventKind::Press => self.on_key(key),
                    Event::Paste(text) => self.on_paste(&text),
                    Event::Mouse(mouse) => self.on_mouse(mouse),
                    Event::Resize(cols, rows) => self.resize_subshell(cols, rows),
                    _ => {}
                }
            }
            if let Some(exec) = self.take_exec() {
                match self.route_exec(&exec) {
                    ExecRoute::Shell => self.subshell_session(terminal, exec)?,
                    ExecRoute::Child => {
                        self.execute(terminal, exec)?;
                        self.finish_remote_edit();
                    }
                }
            }
            self.hold_quit_for_jobs();
        }
        self.cancel_background();
        Ok(())
    }

    fn poll_loads(&mut self) {
        for i in Side::BOTH {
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
        for side in Side::BOTH {
            if self.panels[side].list_mode == ListMode::Tree
                && let Some(tree) = self.trees[side].as_mut()
            {
                tree.refresh();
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
        self.finish_remote_edits();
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

/// The Unicode controls that reorder the text after them: the
/// embeddings, overrides and isolates (U+202A-202E, U+2066-2069).
fn is_bidi_override(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An App given its own files keeps its state in them: a test's App
    /// is in a directory of its own, and the user's state file is not
    /// An App in a directory of its own, `dirs` its panels (both in the
    /// first when there is one), no subshell, its own state file.
    fn app_in(dir: &std::path::Path, dirs: &[PathBuf]) -> App {
        let files = AppFiles {
            state: Some(dir.join("state.toml")),
            config: None,
        };
        let config = Config {
            subshell: false,
            ..Config::default()
        };
        App::new_in(dirs, config, Vec::new(), &Startup::Panels, files).unwrap()
    }

    /// Lynx-like Right enters a directory and leaves an archive alone,
    /// as mc's does; Enter still goes into one (PLAN11 D7.8).
    #[test]
    fn lynx_right_leaves_an_archive_to_enter() {
        let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
        let dir = tempfile::tempdir().unwrap();
        // two zero blocks: a tar with nothing in it
        std::fs::write(dir.path().join("pack.tar"), [0; 1024]).unwrap();
        let files = AppFiles {
            state: Some(dir.path().join("state.toml")),
            config: None,
        };
        let config = Config {
            subshell: false,
            lynx: Some(true),
            ..Config::default()
        };
        let dirs = [dir.path().to_path_buf()];
        let mut app = App::new_in(&dirs, config, Vec::new(), &Startup::Panels, files).unwrap();
        let panel = app.panel();
        panel.cursor = panel
            .entries
            .iter()
            .position(|e| e.name == "pack.tar")
            .unwrap();
        app.on_key(key(KeyCode::Right));
        assert!(app.panel().is_local(), "Right went into the archive");
        app.on_key(key(KeyCode::Enter));
        assert!(!app.panel().is_local(), "Enter goes into it");
    }

    /// F9 s is the sort order, as in mc, and the menu it lives in fits
    /// a 24-line screen: an order's letter puts it in place and closes
    /// the list (F9 s s = by size, mc's letters), a switch's flips and
    /// stays, and every line has a letter of its own.
    #[test]
    fn f9_s_is_the_sort_order() {
        let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
        let dir = tempfile::tempdir().unwrap();
        for (name, size) in [("a-big", 900), ("b-small", 1), ("c-mid", 50)] {
            std::fs::write(dir.path().join(name), vec![b'x'; size]).unwrap();
        }
        let mut app = app_in(dir.path(), &[dir.path().to_path_buf()]);
        let names = |app: &App| -> Vec<String> {
            app.panels[app.active]
                .entries
                .iter()
                .filter(|e| !e.is_parent())
                .map(|e| e.name.to_string_lossy().into_owned())
                .collect()
        };
        // the bar, a border above and below: 24 lines is mc's screen
        let menus = app.menus();
        let panel_menu = &menus[app.f9_menu()].1;
        assert!(
            panel_menu.len() + 3 <= 24,
            "the panel menu is {} lines and runs off a 24-line screen",
            panel_menu.len() + 3
        );
        let letters: Vec<char> = SORT_ROWS.iter().map(|(_, c, _)| *c).collect();
        let mut unique = letters.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(
            unique.len(),
            letters.len(),
            "a letter per line: {letters:?}"
        );

        app.on_key(key(KeyCode::F(9)));
        app.on_key(key(KeyCode::Char('s')));
        assert!(
            matches!(app.dialog, Some(Dialog::SortOrder(_))),
            "F9 s opens the sort order"
        );
        app.on_key(key(KeyCode::Char('s')));
        assert!(app.dialog.is_none(), "an order closes the list");
        assert_eq!(names(&app), ["b-small", "c-mid", "a-big"]);

        app.on_key(key(KeyCode::F(9)));
        app.on_key(key(KeyCode::Char('s')));
        app.on_key(key(KeyCode::Char('r')));
        assert!(
            matches!(app.dialog, Some(Dialog::SortOrder(_))),
            "a switch keeps the list open"
        );
        assert_eq!(names(&app), ["a-big", "c-mid", "b-small"], "reversed");
        assert!(
            app.sort_row_labels()
                .iter()
                .any(|l| l.starts_with("[x] Reverse"))
        );
        assert!(
            app.sort_row_labels()
                .iter()
                .any(|l| l.starts_with("(*) Size"))
        );
        // a lone Esc is mc's meta prefix: two are an Escape
        app.on_key(key(KeyCode::Esc));
        app.on_key(key(KeyCode::Esc));
        assert!(app.dialog.is_none());
        assert_eq!(app.panels[app.active].sort_key, SortKey::Size);
    }

    /// The brief listing's columns have a line between them, as mc's
    /// do: a column of directories, each with its leading `/`, ran into
    /// the next with one space between.
    #[test]
    fn brief_columns_have_a_line_between_them() {
        use ratatui::backend::TestBackend;
        let dir = tempfile::tempdir().unwrap();
        for i in 0..40 {
            std::fs::create_dir(dir.path().join(format!("dir{i:02}"))).unwrap();
        }
        let mut app = app_in(dir.path(), &[dir.path().to_path_buf()]);
        app.panels[Side::Left].list_mode = ListMode::Brief;
        let mut terminal = ratatui::Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|frame| crate::ui::draw(frame, &mut app))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let row = |y: u16| -> String { (0..40).map(|x| buffer[(x, y)].symbol()).collect() };
        // the left panel's border is at 0 and 39: a line between the
        // two name columns is a third one, inside, on every row
        let screen: Vec<String> = (0..24).map(row).collect();
        let body: Vec<&String> = screen.iter().filter(|l| l.contains("/dir")).collect();
        assert!(body.len() > 5, "{screen:#?}");
        for line in body {
            let inner: String = line.chars().skip(1).take(38).collect();
            assert!(inner.contains('│'), "no line between the columns: {line:?}");
        }
    }

    /// An entry picked up with `m` in the hotlist stays where it is
    /// until `m` puts it down: Esc, or the dialog closing any other
    /// way, used to lose it and the whole group it might be, already
    /// saved without it (PLAN11 D1.10).
    #[test]
    fn a_hotlist_entry_is_moved_only_when_put_down() {
        use crate::config::HotEntry;
        let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
        let entry = |label: &str, path: &str| HotEntry {
            label: label.into(),
            path: path.into(),
            entries: Vec::new(),
        };
        let labels = |entries: &[HotEntry]| -> Vec<String> {
            entries.iter().map(|e| e.label.clone()).collect()
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), &[dir.path().to_path_buf()]);
        let mut places = entry("Places", "");
        places.entries.push(entry("deep", "/srv"));
        app.config.hotlist = vec![entry("one", "/tmp"), entry("two", "/usr"), places];
        let open = |app: &mut App, row| {
            app.dialog = Some(Dialog::Hotlist(HotlistDialog::at(Vec::new(), row)));
        };

        // picked up, then Esc: it stays, on screen and in the state file
        open(&mut app, 0);
        app.on_key(key(KeyCode::Char('m')));
        assert_eq!(labels(&app.config.hotlist), ["one", "two", "Places"]);
        app.on_key(key(KeyCode::Esc));
        app.on_key(key(KeyCode::Esc));
        app.dialog = None;
        assert_eq!(labels(&app.config.hotlist), ["one", "two", "Places"]);
        let state = std::fs::read_to_string(dir.path().join("state.toml")).unwrap_or_default();
        assert!(
            state.is_empty() || state.contains("\"one\""),
            "the state file lost it: {state}"
        );

        // picked up, walked into the group, put down: it moves
        open(&mut app, 0);
        app.on_key(key(KeyCode::Char('m')));
        app.on_key(key(KeyCode::Down));
        app.on_key(key(KeyCode::Down));
        app.on_key(key(KeyCode::Enter));
        app.on_key(key(KeyCode::Char('m')));
        assert_eq!(labels(&app.config.hotlist), ["two", "Places"]);
        assert_eq!(labels(&app.config.hotlist[1].entries), ["deep", "one"]);
        let Some(Dialog::Hotlist(d)) = &app.dialog else {
            panic!("the hotlist closed");
        };
        assert_eq!(d.group, [1], "still in the group, now at its new place");

        // a group cannot go into itself
        app.dialog = None;
        open(&mut app, 1);
        app.on_key(key(KeyCode::Char('m')));
        app.on_key(key(KeyCode::Enter));
        app.on_key(key(KeyCode::Char('m')));
        assert_eq!(labels(&app.config.hotlist), ["two", "Places"]);
        assert_eq!(labels(&app.config.hotlist[1].entries), ["deep", "one"]);
    }

    /// A name too long for its column keeps its start and its end with
    /// a `~` between, as mc draws it: cut at the end, two statements
    /// whose names differ only near the end - the time, the extension -
    /// read the same.
    #[test]
    fn a_long_name_keeps_its_end() {
        use ratatui::backend::TestBackend;
        let dir = tempfile::tempdir().unwrap();
        let names = [
            "Vypis_Jan Novak Svoboda_20261212172615.zip",
            "Vypis_Jan Novak Svoboda_20261212172715.zip",
        ];
        for name in names {
            std::fs::write(dir.path().join(name), b"").unwrap();
        }
        for brief in [false, true] {
            let mut app = app_in(dir.path(), &[dir.path().to_path_buf()]);
            if brief {
                app.panels[Side::Left].list_mode = ListMode::Brief;
            }
            let mut terminal = ratatui::Terminal::new(TestBackend::new(120, 30)).unwrap();
            terminal
                .draw(|frame| crate::ui::draw(frame, &mut app))
                .unwrap();
            let buffer = terminal.backend().buffer();
            let rows: Vec<String> = (0..30)
                .map(|y| (0..60).map(|x| buffer[(x, y)].symbol()).collect::<String>())
                .filter(|l| l.contains("Vypis"))
                .collect();
            assert_eq!(rows.len(), 2, "{rows:#?}");
            assert_ne!(rows[0], rows[1], "the two read the same (brief {brief})");
            for row in &rows {
                assert!(row.contains('~') && row.contains("15.zip"), "{row:?}");
            }
        }
    }

    /// The title is written to the terminal raw, so a name with a BEL
    /// and an escape in it ended it early and the rest was the
    /// terminal's to obey - an OSC 52 sets the clipboard. Control
    /// characters and the bidi overrides stay out of it (PLAN11 D1.5).
    #[test]
    fn the_title_carries_no_control_characters() {
        let dir = tempfile::tempdir().unwrap();
        let evil = dir.path().join("x\u{7}\u{1b}]52;c;aGk=\u{7}\u{202e}tail");
        std::fs::create_dir(&evil).unwrap();
        let app = app_in(dir.path(), &[evil]);
        let title = app.title();
        assert!(
            title.contains("tail") && title.contains("52;c;aGk="),
            "{title:?}"
        );
        assert!(
            !title.chars().any(|c| c.is_control() || c == '\u{202e}'),
            "{title:?}"
        );
    }

    /// A command runs on this machine, but on a panel inside an archive
    /// `%f` named the member, so `rm %f` took a local file of the same
    /// name, and `%D` of a panel that is not local was `$HOME`. Such
    /// commands are refused, as mc refuses them (PLAN11 D1.7).
    #[test]
    fn commands_are_refused_on_a_panel_that_is_not_local() {
        let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("README"), "keep me").unwrap();
        let mut tar = tar::Builder::new(std::fs::File::create(dir.path().join("a.tar")).unwrap());
        let mut header = tar::Header::new_gnu();
        header.set_size(5);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, "README", &b"inner"[..])
            .unwrap();
        tar.finish().unwrap();
        drop(tar);
        let mut app = app_in(dir.path(), &[dir.path().to_path_buf()]);
        let run = |app: &mut App, line: &str| {
            app.cmdline.set_line(line);
            app.on_key(key(KeyCode::Enter));
            app.take_exec()
        };

        // the other panel in the archive: what names it is refused, what
        // names only this one runs
        app.active = Side::Right;
        app.panels[Side::Right].select_name(std::ffi::OsStr::new("a.tar"));
        app.on_key(key(KeyCode::Enter));
        assert!(app.panels[Side::Right].archive.is_some());
        app.active = Side::Left;
        app.panels[Side::Left].select_name(std::ffi::OsStr::new("README"));
        assert!(run(&mut app, "cp %f %D").is_none());
        assert!(
            app.status
                .as_deref()
                .unwrap_or_default()
                .contains("not local")
        );
        assert!(matches!(run(&mut app, "wc %f"), Some(Exec::Command(c)) if c == "wc README"));

        // this panel in the archive: nothing runs, from the command line,
        // the user menu's way or C-g
        app.active = Side::Right;
        app.panels[Side::Right].select_name(std::ffi::OsStr::new("README"));
        app.status = None;
        assert!(run(&mut app, "rm %f").is_none());
        assert!(
            app.status
                .as_deref()
                .unwrap_or_default()
                .contains("not local")
        );
        app.run_macro_command("rm %f", false);
        assert!(app.take_exec().is_none());
        app.run_apply("rm %f");
        assert!(app.take_exec().is_none());
        // cd and the calculator still work there
        app.cmdline.set_line("= 1+2");
        app.on_key(key(KeyCode::Enter));
        assert!(app.status.as_deref().unwrap_or_default().contains("= 3"));
        assert!(dir.path().join("README").exists());
    }

    /// F10 in a focused Quick View or Info pane set `quit` itself: no
    /// "Quit rcmd?", no word of an editor's unsaved changes, the
    /// viewers' scratch files left behind. It asks as F10 does
    /// anywhere else (PLAN11 D1.8).
    #[test]
    fn f10_in_a_focused_pane_asks_first() {
        let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "text").unwrap();
        let mut app = app_in(dir.path(), &[dir.path().to_path_buf()]);
        app.config.confirm_exit = true;
        for action in [Action::QuickView, Action::InfoView] {
            app.run_action(action);
            app.active = app.active.other();
            assert!(app.pane.is_some());
            app.on_key(key(KeyCode::F(10)));
            assert!(!app.quit, "{action:?} quit unasked");
            assert!(
                matches!(&app.dialog, Some(Dialog::Confirm(d)) if matches!(d.kind, ConfirmKind::Quit)),
                "{action:?}"
            );
            app.dialog = None;
            app.run_action(action);
            app.active = app.active.other();
        }
    }

    /// A remote file's changes went up only when its editor closed: F2
    /// in one left open on another screen, then F10, dropped the upload
    /// and left the saved copy in the scratch directory that goes on the
    /// way out. Quitting counts such an edit as unsaved, uploads it, and
    /// keeps a copy that could not go up where it outlives rcmd
    /// (PLAN11 D1.9).
    #[test]
    fn quitting_uploads_a_saved_remote_edit() {
        let dir = tempfile::tempdir().unwrap();
        let server = dir.path().join("server");
        std::fs::create_dir(&server).unwrap();
        std::fs::write(server.join("notes.txt"), "old\n").unwrap();
        let mut app = app_in(dir.path(), &[dir.path().to_path_buf()]);
        assert!(!app.config.confirm_exit);
        // an editor on a scratch copy, saved since it was fetched (named
        // as scratch names them; the process's scratch directory is not
        // used, another test may clean it away meanwhile)
        let edit = |app: &mut App, remote_path: PathBuf| {
            let temp = dir.path().join("a1B2c3-notes.txt");
            std::fs::write(&temp, "new\n").unwrap();
            let hook = RemoteEdit {
                fs: Arc::new(LocalFs),
                remote_path,
                temp: temp.clone(),
                mtime_before: Some(std::time::SystemTime::UNIX_EPOCH),
            };
            assert!(app.open_internal_editor_with(
                &temp,
                "notes.txt".into(),
                Some(EditFollowUp::Remote(hook))
            ));
            app.current = None; // back to the panels, the editor left open
            temp
        };

        let temp = edit(&mut app, server.join("notes.txt"));
        app.run_action(Action::Quit);
        assert!(!app.quit, "quit with an edit not uploaded, unasked");
        assert!(
            matches!(&app.dialog, Some(Dialog::Confirm(d)) if d.message.contains("not uploaded")),
            "{:?}",
            app.dialog.as_ref().map(|_| ())
        );
        app.dialog = None;
        app.quit_now();
        assert!(app.quit);
        assert_eq!(
            std::fs::read_to_string(server.join("notes.txt")).unwrap(),
            "new\n"
        );
        assert!(
            !temp.exists(),
            "the scratch copy is done with once it is up"
        );
        assert!(app.take_exit_notes().is_empty());

        // one that cannot go up is kept outside the scratch directory,
        // and the way out says where
        let mut app = app_in(dir.path(), &[dir.path().to_path_buf()]);
        let temp = edit(&mut app, server.join("gone").join("notes.txt"));
        app.quit_now();
        let notes = app.take_exit_notes();
        assert_eq!(notes.len(), 1, "{notes:?}");
        let rescued: Vec<_> = std::fs::read_dir(dir.path().join("rescued"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(rescued.len(), 1);
        assert_eq!(std::fs::read_to_string(&rescued[0]).unwrap(), "new\n");
        assert!(rescued[0].to_string_lossy().ends_with("notes.txt"));
        assert!(
            notes[0].contains(&*rescued[0].to_string_lossy()),
            "{notes:?}"
        );
        let _ = std::fs::remove_file(temp);
    }

    /// A frame is owed when something changed or moves, or when the
    /// idle one is due - and not otherwise.
    #[test]
    fn a_frame_is_drawn_when_one_is_owed() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path(), &[dir.path().to_path_buf()]);
        app.clear_dirty();
        let now = Instant::now();
        assert!(!app.frame_due(false, now));
        assert!(app.frame_due(true, now), "something moving");
        assert!(app.frame_due(false, now - IDLE_FRAME), "the idle frame");
        app.set_dirty();
        assert!(app.frame_due(false, now), "something changed");
        assert!(App::poll_interval(true) < App::poll_interval(false));
    }

    /// Without a subshell everything runs as a child; a quiet command
    /// does even with one.
    #[test]
    fn a_command_goes_where_it_can_run() {
        let dir = tempfile::tempdir().unwrap();
        let app = app_in(dir.path(), &[dir.path().to_path_buf()]);
        assert_eq!(
            app.route_exec(&Exec::Command("ls".into())),
            ExecRoute::Child
        );
        assert_eq!(app.route_exec(&Exec::Quiet("ls".into())), ExecRoute::Child);
        assert_eq!(app.route_exec(&Exec::Shell), ExecRoute::Child);
    }

    /// Actions by name, as the keymap and the remote control run them,
    /// on an App that stands in a temp directory.
    #[test]
    fn named_actions_change_what_they_name() {
        let dir = tempfile::tempdir().unwrap();
        let (left, right) = (dir.path().join("left"), dir.path().join("right"));
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        std::fs::write(left.join(".hidden"), "x").unwrap();
        let mut app = app_in(dir.path(), &[left.clone(), right.clone()]);
        assert!(!app.run_named_action("no-such-action"));

        let shown = app.panels[app.active].show_hidden;
        assert!(app.run_named_action("toggle-hidden"));
        assert_eq!(app.panels[app.active].show_hidden, !shown);

        let before = (app.panels[0].cwd.clone(), app.panels[1].cwd.clone());
        assert!(app.run_named_action("swap-panels"));
        assert_eq!(
            (app.panels[1].cwd.clone(), app.panels[0].cwd.clone()),
            before
        );

        // F7 asks for the new directory's name first
        assert!(app.run_named_action("mkdir"));
        assert!(matches!(app.dialog, Some(Dialog::Input(_))));
    }

    /// read for it nor written by it.
    #[test]
    fn an_app_in_a_directory_of_its_own_keeps_its_state_there() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state.toml");
        let files = AppFiles {
            state: Some(state.clone()),
            config: None,
        };
        let config = Config {
            subshell: false,
            ..Config::default()
        };
        let mut app = App::new_in(
            &[dir.path().to_path_buf()],
            config,
            Vec::new(),
            &Startup::Panels,
            files,
        )
        .unwrap();
        app.cmdline.push_history("echo kept");
        crate::state::save_session(&app).unwrap();
        let (saved, warning) = crate::state::load_at(&state);
        assert!(warning.is_none(), "{warning:?}");
        assert_eq!(saved.cmd_history, ["echo kept"]);
        assert_eq!(app.load_state().cmd_history, ["echo kept"]);
    }

    /// Each panel's directory is kept for its own side, whichever was
    /// active: quit from the right one, and the left one's directory
    /// used to come back on the right.
    #[test]
    fn each_panel_comes_back_on_its_own_side() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (left, right) = (root.join("left"), root.join("right"));
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        let start = |dirs: &[PathBuf], restore_left_dir: bool, startup: &Startup| {
            let files = AppFiles {
                state: Some(root.join("state.toml")),
                config: None,
            };
            let config = Config {
                subshell: false,
                restore_left_dir,
                ..Config::default()
            };
            App::new_in(dirs, config, Vec::new(), startup, files).unwrap()
        };
        let cwds = |app: &App| (app.panels[0].cwd.clone(), app.panels[1].cwd.clone());
        let here = std::env::current_dir().unwrap();

        let mut app = start(&[left.clone(), right.clone()], false, &Startup::Panels);
        app.active = Side::Right;
        crate::state::save_session(&app).unwrap();
        assert_eq!(
            cwds(&start(&[], false, &Startup::Panels)),
            (here.clone(), right.clone())
        );
        assert_eq!(
            cwds(&start(&[], true, &Startup::Panels)),
            (left.clone(), right.clone())
        );
        // a directory named on the command line wins
        assert_eq!(
            cwds(&start(std::slice::from_ref(&root), true, &Startup::Panels)),
            (root.clone(), right.clone())
        );

        // an editor on its own has no panels to remember
        let edit = Startup::Edit(vec![root.join("notes.txt")]);
        let app = start(&[], true, &edit);
        assert_eq!(app.panels[0].cwd, root, "the file's directory");
        crate::state::save_session(&app).unwrap();
        assert_eq!(
            cwds(&start(&[], true, &Startup::Panels)),
            (left.clone(), right.clone())
        );

        // a directory that has gone is passed over
        std::fs::remove_dir(&left).unwrap();
        assert_eq!(cwds(&start(&[], true, &Startup::Panels)), (here, right));

        // a state file from before the sides were kept
        std::fs::write(
            root.join("state.toml"),
            format!("other_dir = {:?}\n", root.display().to_string()),
        )
        .unwrap();
        assert_eq!(start(&[], true, &Startup::Panels).panels[1].cwd, root);
    }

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
