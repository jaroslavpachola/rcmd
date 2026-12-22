//! The dialogs' and forms' own state: what each one holds while it is
//! open, its rows and buttons, and the steps between them. What a key
//! does in one is app/dialog.rs's.

use super::*;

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

/// One line of the sort-order dialog: an order to pick, or a switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortRow {
    Key(SortKey),
    Reverse,
    Mix,
    Case,
    /// Opens the Group by kind of file dialog in this one's place.
    Groups,
}

impl SortRow {
    /// The action the same thing is anywhere else - the palette's, a
    /// key binding's - which says where it means anything.
    pub fn action(self) -> Action {
        match self {
            SortRow::Key(key) => Action::Sort(key),
            SortRow::Reverse => Action::SortReverse,
            SortRow::Mix => Action::SortMix,
            SortRow::Case => Action::SortCase,
            SortRow::Groups => Action::EditSortGroups,
        }
    }
}

/// The sort-order dialog's lines, in order, each with its letter. Every
/// line has one - the dialog has no menu titles to keep clear of, which
/// is why the sorts left the Left/Right menu for it. The letters are
/// mc's where mc has the line (s for Size, h for Change time, r for
/// Reverse); mc's Cas&e shares its e with Extension in a separate box,
/// which one list cannot do, so case is c and CPU, rcmd's own, is p.
pub const SORT_ROWS: &[(SortRow, char, &str)] = &[
    (SortRow::Key(SortKey::Name), 'n', "Name"),
    (SortRow::Key(SortKey::Ext), 'e', "Extension"),
    (SortRow::Key(SortKey::Size), 's', "Size"),
    (SortRow::Key(SortKey::Mtime), 'm', "Modify time"),
    (SortRow::Key(SortKey::Atime), 'a', "Access time"),
    (SortRow::Key(SortKey::Ctime), 'h', "Change time"),
    (SortRow::Key(SortKey::Owner), 'w', "Owner"),
    (SortRow::Key(SortKey::Group), 'g', "Unix group"),
    (SortRow::Key(SortKey::Version), 'v', "Version (2 < 10)"),
    (SortRow::Key(SortKey::Unsorted), 'u', "Unsorted (as listed)"),
    (SortRow::Key(SortKey::Cpu), 'p', "CPU"),
    (SortRow::Reverse, 'r', "Reverse"),
    (SortRow::Mix, 'x', "Mix directories and files"),
    (SortRow::Case, 'c', "Case sensitive"),
    (SortRow::Groups, 'k', "Group by kind of file..."),
];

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

impl InputAction {
    /// The name of the history ring this field walks. Fields that ask
    /// the same kind of question share one - a destination is a
    /// destination whether F5 or F6 asked for it. `None` = a question
    /// too specific to be worth remembering (a `%{...}` prompt asks
    /// something different every time).
    pub fn history(&self) -> Option<&'static str> {
        Some(match self {
            InputAction::CopyTo { .. } | InputAction::MoveTo { .. } => "destination",
            InputAction::Mkdir => "mkdir",
            InputAction::Apply => "apply",
            InputAction::Checksum { .. } => "destination",
            InputAction::Pack { .. } => "pack",
            InputAction::SftpConnect => "connect",
            InputAction::EditNew => "edit",
            InputAction::QuickCd => "cd",
            InputAction::FilteredView => "filter",
            InputAction::Chown { .. } => "chown",
            InputAction::HotlistLabel { .. } => "label",
            InputAction::MacroPrompt { .. } => return None,
            InputAction::RemoteAnswer(_) => return None,
            InputAction::SaveConnection => "connection",
        })
    }
}

pub enum InputAction {
    /// A new saved connection: its name and URL, and a key if any.
    SaveConnection,
    /// `rcmd --remote prompt QUESTION`: the answer goes back to the
    /// script that asked; closing the dialog unanswered is its cancel.
    RemoteAnswer(std::sync::mpsc::Sender<String>),
    /// A `%{question}` from a command template: the answer joins
    /// `before` to what expanding `rest` produces.
    MacroPrompt {
        before: String,
        rest: String,
        quiet: bool,
    },
    CopyTo {
        sources: Vec<PathBuf>,
    },
    MoveTo {
        sources: Vec<PathBuf>,
    },
    Mkdir,
    /// C-g: the value is a command run once per marked file.
    Apply,
    /// The value is the checksum file to write.
    Checksum {
        paths: Vec<PathBuf>,
    },
    /// M-F5: the value is the archive to pack the marked files into.
    Pack {
        sources: Vec<PathBuf>,
        /// 0 to 9, or `None` for each format's default.
        level: Option<u32>,
    },
    /// F9 → Command → Remote link: the value is an sftp:// or ftp:// URL.
    SftpConnect,
    /// S-F4: the value is the file to edit (created on first save).
    EditNew,
    /// M-c: the value is a cd target (path or sftp:// URL).
    QuickCd,
    /// M-!: the value is a command whose output the viewer shows.
    FilteredView,
    /// The hotlist asking for a label: for a new entry (`path` set), a
    /// new group (`path` empty and `index` None) or a rename (`index`).
    HotlistLabel {
        group: Vec<usize>,
        index: Option<usize>,
        path: String,
    },
    /// C-x o: the value is `user[:group]` for these paths.
    Chown {
        paths: Vec<PathBuf>,
    },
}

/// An SFTP connection attempt on its worker thread; `ask` is the
/// interactive question currently shown (host key / password).
pub struct ConnectState {
    pub(super) handle: ConnectHandle,
    pub(super) panel: Side,
    pub ask: Option<ConnectAsk>,
    /// A saved connection whose password the keyring keeps: the
    /// keyring's name for it, whether the keyring was already asked,
    /// and the password typed, to keep once the login works.
    pub keyring: Option<String>,
    pub(super) keyring_tried: bool,
    pub(super) typed: Option<String>,
}

pub enum ConnectAsk {
    HostKey {
        fingerprint: String,
        yes: bool,
    },
    /// Password / key passphrase / keyboard-interactive challenge;
    /// `echo` shows the input unmasked (server's wish per prompt).
    Password {
        prompt: String,
        value: String,
        cursor: usize,
        echo: bool,
    },
}

/// A remote file being edited via a local scratch copy (F4 on an SFTP
/// panel): uploaded back if the editor changed it.
pub struct RemoteEdit {
    pub(super) fs: Arc<dyn FsProvider>,
    pub(super) remote_path: PathBuf,
    pub(super) temp: PathBuf,
    pub(super) mtime_before: Option<std::time::SystemTime>,
}

/// Alt+F7 find dialog: mc's Find File, and the questions it never
/// asked - how big, how old, how deep.
#[derive(Clone)]
pub struct FindDialog {
    /// Where the walk starts; the panel's directory unless changed.
    pub start: TextField,
    pub name: TextField,
    pub content: TextField,
    /// mc's "Enable ignore directories": names or paths, `:` between.
    pub ignore: TextField,
    /// As the select dialog takes them: `>1M`, `30d`.
    pub size: TextField,
    pub newer: TextField,
    /// How many levels down; empty is all of them.
    pub depth: TextField,
    /// The filename is a glob; off = a regular expression.
    pub shell: bool,
    pub name_case: bool,
    pub case_sensitive: bool,
    pub whole_words: bool,
    /// The content is a regular expression, matched line by line.
    pub regex: bool,
    pub all_charsets: bool,
    /// One result per file; off, every matching line is one.
    pub first_hit: bool,
    /// Off = the start directory alone.
    pub recursive: bool,
    pub skip_hidden: bool,
    pub follow_links: bool,
    /// Skip gitignored trees when searching inside a work tree.
    pub skip_ignored: bool,
    /// Look inside the archives the walk meets.
    pub archives: bool,
    /// Focused row: the fields, then the switches, then [`FIND_ROWS`]
    /// for the button row.
    pub row: usize,
    pub ok: bool,
}

/// The text fields, in row order: label, and the hint it carries.
pub const FIND_FIELD_LABELS: &[&str] = &[
    "Start at:",
    "File name:",
    "Content:",
    "Ignore dirs:",
    "Size:",
    "Newer than:",
    "Max depth:",
];
pub const FIND_FIELDS: usize = FIND_FIELD_LABELS.len();
/// The switches, in row order after the fields.
pub const FIND_SWITCHES: &[&str] = &[
    "Shell patterns",
    "Case sensitive name",
    "Case sensitive content",
    "Whole words",
    "Regular expression",
    "All charsets",
    "First hit only",
    "Find recursively",
    "Skip hidden",
    "Follow symlinks",
    "Skip gitignored",
    "Inside archives",
];
/// Rows before the button row.
pub const FIND_ROWS: usize = FIND_FIELDS + FIND_SWITCHES.len();

impl FindDialog {
    fn switch_mut(&mut self, index: usize) -> Option<&mut bool> {
        Some(match index {
            0 => &mut self.shell,
            1 => &mut self.name_case,
            2 => &mut self.case_sensitive,
            3 => &mut self.whole_words,
            4 => &mut self.regex,
            5 => &mut self.all_charsets,
            6 => &mut self.first_hit,
            7 => &mut self.recursive,
            8 => &mut self.skip_hidden,
            9 => &mut self.follow_links,
            10 => &mut self.skip_ignored,
            11 => &mut self.archives,
            _ => return None,
        })
    }

    pub fn switch(&self, index: usize) -> bool {
        [
            self.shell,
            self.name_case,
            self.case_sensitive,
            self.whole_words,
            self.regex,
            self.all_charsets,
            self.first_hit,
            self.recursive,
            self.skip_hidden,
            self.follow_links,
            self.skip_ignored,
            self.archives,
        ]
        .get(index)
        .copied()
        .unwrap_or(false)
    }

    pub(super) fn toggle(&mut self) {
        if let Some(on) = self
            .row
            .checked_sub(FIND_FIELDS)
            .and_then(|i| self.switch_mut(i))
        {
            *on = !*on;
        }
    }

    pub(super) fn step(&mut self, step: isize) {
        let last = FIND_ROWS as isize; // the button row
        let mut row = self.row as isize + step;
        if row < 0 {
            row = last;
        } else if row > last {
            row = 0;
        }
        self.row = row as usize;
    }

    /// The field in row `i`.
    pub fn field_at(&self, i: usize) -> Option<&TextField> {
        [
            &self.start,
            &self.name,
            &self.content,
            &self.ignore,
            &self.size,
            &self.newer,
            &self.depth,
        ]
        .get(i)
        .copied()
    }

    /// The field the cursor is in, if it is in one.
    pub fn field(&mut self) -> Option<&mut TextField> {
        Some(match self.row {
            0 => &mut self.start,
            1 => &mut self.name,
            2 => &mut self.content,
            3 => &mut self.ignore,
            4 => &mut self.size,
            5 => &mut self.newer,
            6 => &mut self.depth,
            _ => return None,
        })
    }

    /// The answers worth opening the next find on.
    pub fn memory(&self) -> crate::state::FindMemory {
        crate::state::FindMemory {
            name: self.name.value.clone(),
            content: self.content.value.clone(),
            ignore: self.ignore.value.clone(),
            size: self.size.value.clone(),
            newer: self.newer.value.clone(),
            depth: self.depth.value.clone(),
            shell: self.shell,
            name_case: self.name_case,
            case_sensitive: self.case_sensitive,
            whole_words: self.whole_words,
            regex: self.regex,
            all_charsets: self.all_charsets,
            first_hit: self.first_hit,
            recursive: self.recursive,
            skip_hidden: self.skip_hidden,
            follow_links: self.follow_links,
            skip_ignored: self.skip_ignored,
            archives: self.archives,
        }
    }

    /// A dialog opening on `last`, the walk starting at `start`.
    pub fn from_memory(start: String, last: crate::state::FindMemory) -> FindDialog {
        FindDialog {
            start: TextField::new(start).with_history("find-start"),
            name: TextField::new(last.name).with_history("find-name"),
            content: TextField::new(last.content).with_history("find-content"),
            ignore: TextField::new(last.ignore).with_history("find-ignore"),
            size: TextField::new(last.size).with_history("size"),
            newer: TextField::new(last.newer).with_history("newer"),
            depth: TextField::new(last.depth),
            shell: last.shell,
            name_case: last.name_case,
            case_sensitive: last.case_sensitive,
            whole_words: last.whole_words,
            regex: last.regex,
            all_charsets: last.all_charsets,
            first_hit: last.first_hit,
            recursive: last.recursive,
            skip_hidden: last.skip_hidden,
            follow_links: last.follow_links,
            skip_ignored: last.skip_ignored,
            archives: last.archives,
            row: 1,
            ok: true,
        }
    }
}

/// A running find, streaming matches into the results window - or into
/// `panel`'s panelized listing, where the setting says so.
pub struct FindState {
    pub handle: FindHandle,
    pub panel: Side,
    pub count: usize,
    /// Matches go to [`Dialog::FindResults`] rather than to the panel.
    pub window: bool,
}

/// MC's find results window: the matches as they arrive, and the six
/// things to do with the one under the cursor.
pub struct FindResults {
    /// What was searched for, for the title.
    pub label: String,
    pub root: PathBuf,
    /// In the order they were found.
    pub rows: Vec<FindRow>,
    pub selected: usize,
    pub top: usize,
    /// Some(matches, scanned) once the walk has finished.
    pub done: Option<(u64, u64)>,
    pub button: usize,
    /// The dialog that started it, so "Again" can ask it again.
    pub query: Box<FindDialog>,
}

/// mc's three ways of comparing two directories, in its order.
pub const COMPARE_MODES: &[(&str, rcmd_core::compare::Mode)] = &[
    ("Quick (size and date)", rcmd_core::compare::Mode::Quick),
    ("Size only", rcmd_core::compare::Mode::SizeOnly),
    (
        "Thorough (read the files)",
        rcmd_core::compare::Mode::Thorough,
    ),
];

/// A find's results, walked from the viewer or the editor one hit at a
/// time: mc's results window as a quickfix list.
pub struct HitWalk {
    /// Every row of the window, in its order: the file and the line.
    pub rows: Vec<(PathBuf, Option<u64>)>,
    pub at: usize,
    /// The question that found them, for the search each hit seeds.
    pub query: Box<FindDialog>,
}

/// One row of the results window: a file, and - when the content was
/// searched - the line it was found on.
pub struct FindRow {
    /// Absolute - through the archive for a member of one.
    pub path: PathBuf,
    /// For a member of an archive: the archive, absolute, and where the
    /// member is inside it.
    pub inside: Option<(PathBuf, PathBuf)>,
    pub hit: Option<find::Hit>,
    /// Insert marks it for F5 / F6 / F8, as in a panel.
    pub marked: bool,
}

/// The buttons along the bottom, in mc's order.
pub const FIND_BUTTONS: &[&str] = &["Chdir", "Again", "Panelize", "View", "Edit", "Quit"];

impl FindResults {
    /// The path as the window shows it: relative to where the search
    /// started, which is what makes a long list readable.
    pub fn label_of(&self, at: usize) -> String {
        let path = &self.rows[at].path;
        path.strip_prefix(&self.root)
            .unwrap_or(path)
            .display()
            .to_string()
    }

    /// What F5, F6 and F8 act on: the marked rows' files, each once,
    /// or the file under the cursor when nothing is marked.
    /// A member of an archive is left out: it is not a file F5 can
    /// reach from here, and Chdir goes into the archive to it.
    pub fn targets(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        let marked = self
            .rows
            .iter()
            .filter(|row| row.marked && row.inside.is_none());
        for row in marked {
            if !out.contains(&row.path) {
                out.push(row.path.clone());
            }
        }
        if out.is_empty()
            && let Some(row) = self
                .rows
                .get(self.selected)
                .filter(|row| row.inside.is_none())
        {
            out.push(row.path.clone());
        }
        out
    }

    /// Move the cursor and keep it on screen. `shown` is how many rows
    /// the window has room for, which only the drawing knows.
    pub(super) fn step(&mut self, delta: isize, shown: usize) {
        if self.rows.is_empty() {
            return;
        }
        let last = self.rows.len() as isize - 1;
        self.selected = (self.selected as isize + delta).clamp(0, last) as usize;
        let shown = shown.max(1);
        self.top = self
            .top
            .min(self.selected)
            .max((self.selected + 1).saturating_sub(shown));
    }
}

/// A panelize command running on its own thread, its output becoming
/// panel entries as the lines arrive.
pub(super) struct PanelizeJob {
    pub(super) rx: std::sync::mpsc::Receiver<PanelizeEvent>,
    pub(super) panel: Side,
    pub(super) count: usize,
    pub(super) cancel: Arc<std::sync::atomic::AtomicBool>,
}

pub(super) enum PanelizeEvent {
    Line(String),
    Done(Option<String>),
}

/// A running thorough compare: the pairs the listings could not tell
/// apart, being read on a worker thread.
/// The compare dialog: the row it is on, and what the answer is for.
#[derive(Debug, Clone, Copy)]
pub struct CompareAsk {
    pub row: usize,
    /// Asked by Synchronize, whose plan the comparison opens, rather
    /// than by C-x d, which marks the differences.
    pub to_sync: bool,
}

pub(super) struct CompareState {
    pub(super) handle: rcmd_core::compare::CompareHandle,
    /// How many pairs it was given, for the progress line.
    pub(super) total: usize,
    pub(super) done: usize,
}

/// One row of the synchronize plan: a file the comparison called a
/// difference, and which way copying it would settle that.
pub struct SyncRow {
    /// The path under both directories.
    pub rel: PathBuf,
    /// What happens to it: a copy one way, or a delete on one side.
    pub step: fsops::SyncStep,
    /// Off with Space: the row stays visible and is not run.
    pub on: bool,
    /// Why the row is here, in the words the list shows.
    pub note: &'static str,
    /// Which sides have something here, and whether each is a
    /// directory - what the arrows may choose between, and whether F3
    /// has two files to show.
    pub left: Option<bool>,
    pub right: Option<bool>,
}

impl SyncRow {
    /// The row for a difference, as a plan with no preference, or one
    /// that makes one side a mirror of the other.
    pub fn plan(d: &rcmd_core::sync::Difference, mirror: Mirror) -> SyncRow {
        use fsops::SyncStep::*;
        let (left, right) = (
            d.left.as_ref().map(rcmd_core::entry::Entry::is_dir),
            d.right.as_ref().map(rcmd_core::entry::Entry::is_dir),
        );
        let (step, on, note) = match (&d.left, &d.right, mirror) {
            _ if d.clash() => (
                ToRight,
                false,
                "a file on one side, a directory on the other",
            ),
            // both are directories, and one of them would not list
            (Some(l), Some(_), _) if l.is_dir() => (ToRight, false, "could not be read"),
            (Some(_), None, Mirror::Left) => (DeleteLeft, true, "only on the left - goes"),
            (Some(_), None, _) => (ToRight, true, "only on the left"),
            (None, Some(_), Mirror::Right) => (DeleteRight, true, "only on the right - goes"),
            (None, Some(_), _) => (ToLeft, true, "only on the right"),
            (Some(_), Some(_), Mirror::Right) => (ToRight, true, "differs"),
            (Some(_), Some(_), Mirror::Left) => (ToLeft, true, "differs"),
            // both have it and it differs: the newer one is the one to
            // keep, and a tie is left pointing right rather than
            // guessed at
            (Some(l), Some(r), Mirror::Off) => match (l.mtime, r.mtime) {
                (Some(a), Some(b)) if a > b => (ToRight, true, "newer on the left"),
                (Some(a), Some(b)) if b > a => (ToLeft, true, "newer on the right"),
                _ => (ToRight, true, "differs"),
            },
            (None, None, _) => (ToRight, false, ""),
        };
        SyncRow {
            rel: d.rel.clone(),
            step,
            on,
            note,
            left,
            right,
        }
    }

    /// Both sides have a file here.
    pub fn two_files(&self) -> bool {
        self.left == Some(false) && self.right == Some(false)
    }
}

/// Which way a plan leans: each difference on its own merits, or one
/// side made the other's copy - what is only on the copy goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mirror {
    Off,
    /// The right becomes a copy of the left.
    Right,
    /// The left becomes a copy of the right.
    Left,
}

/// F9 > Command > Synchronize: what the comparison found, as a plan
/// that can be read, flipped row by row and run.
pub struct SyncDialog {
    pub rows: Vec<SyncRow>,
    /// What the comparison found, for planning again when the mirror
    /// changes.
    pub diffs: Vec<rcmd_core::sync::Difference>,
    pub mirror: Mirror,
    pub cursor: usize,
    /// First row drawn, so a long plan scrolls.
    pub top: usize,
    pub left: String,
    pub right: String,
    /// `+` / `-` typed: a mask, and whether the rows it matches go on
    /// or off.
    pub mask: Option<(TextField, bool)>,
}

/// The local branches of the repository a panel is in.
pub struct BranchPick {
    pub dir: PathBuf,
    /// As listed: the one checked out says so.
    pub rows: Vec<String>,
    pub names: Vec<String>,
    pub row: usize,
}

pub struct InputDialog {
    pub title: String,
    /// The line, its cursor, and the ring of earlier answers
    /// `InputAction::history` names.
    pub field: TextField,
    pub action: InputAction,
}

impl InputDialog {
    pub fn new(title: impl Into<String>, value: impl Into<String>, action: InputAction) -> Self {
        let field = TextField::new(value);
        let field = match action.history() {
            Some(name) => field.with_history(name),
            None => field,
        };
        InputDialog {
            title: title.into(),
            field,
            action,
        }
    }

    /// Where the cursor starts, when not at the end.
    pub fn cursor(mut self, at: usize) -> Self {
        self.field = self.field.cursor(at);
        self
    }
}

/// F5/F6: MC's copy/move form - where the files go, the switches that
/// change what "copy" means, and OK / Background / Cancel.
pub struct TransferDialog {
    pub title: String,
    /// MC's source mask: which of the marked files take part, and what
    /// their wildcards capture for the destination to spend.
    pub mask: TextField,
    pub dest: TextField,
    pub carry: Carry,
    pub sources: Vec<PathBuf>,
    pub opts: TransferOpts,
    /// Focused row: 0 is the destination, then one per checkbox, then
    /// [`TRANSFER_ROWS`] for the button row.
    pub row: usize,
    /// 0 = OK, 1 = Background, 2 = Cancel.
    pub button: usize,
}

/// The field one checkbox drives, reached by reference so the same
/// function both reads and flips it.
type OptField = fn(&mut TransferOpts) -> &mut bool;

/// The checkboxes, in the order they are drawn.
pub const TRANSFER_OPTS: &[(&str, OptField)] = &[
    ("Preserve attributes", |o| &mut o.preserve),
    ("Follow links", |o| &mut o.follow_links),
    ("Dive into subdirs", |o| &mut o.dive),
    ("Stable symlinks", |o| &mut o.stable_symlinks),
    ("Verify (read the copy back)", |o| &mut o.verify),
    ("Sync to disk as it goes (fsync)", |o| &mut o.fsync),
];
/// Row index of the button line: after the mask, the destination and
/// the boxes.
pub const TRANSFER_ROWS: usize = TRANSFER_OPTS.len() + 2;
/// The row the destination is drawn on; the mask has row 0.
pub const TRANSFER_DEST_ROW: usize = 1;

impl TransferDialog {
    pub fn checked(&self, i: usize) -> bool {
        let mut opts = self.opts;
        *(TRANSFER_OPTS[i].1)(&mut opts)
    }

    pub(super) fn toggle(&mut self, i: usize) {
        let field = (TRANSFER_OPTS[i].1)(&mut self.opts);
        *field = !*field;
    }
}

/// C-x c: MC's chmod window - the twelve attribute bits as check
/// boxes, the octal beside them, and what is being changed on screen.
pub struct ChmodDialog {
    pub paths: Vec<PathBuf>,
    /// What the boxes currently say, as a mode.
    pub mode: u32,
    /// The octal field, kept as text so a half-typed value survives.
    pub octal: String,
    pub octal_cursor: usize,
    /// The entry the File section describes (the cursor one).
    pub name: String,
    pub owner: String,
    pub group: String,
    /// Focused row: one per bit, then [`CHMOD_OCTAL_ROW`], then the
    /// buttons.
    pub row: usize,
    pub button: usize,
    /// Walk into directories. MC keeps this in its "advanced chown";
    /// rcmd puts it where the change is made.
    pub recurse: bool,
}

/// The bits, top to bottom, as MC lists them.
pub const CHMOD_BITS: &[(&str, u32)] = &[
    ("set-uid", 0o4000),
    ("set-gid", 0o2000),
    ("sticky", 0o1000),
    ("read    owner", 0o400),
    ("write   owner", 0o200),
    ("exec    owner", 0o100),
    ("read    group", 0o040),
    ("write   group", 0o020),
    ("exec    group", 0o010),
    ("read    other", 0o004),
    ("write   other", 0o002),
    ("exec    other", 0o001),
];
pub const CHMOD_OCTAL_ROW: usize = CHMOD_BITS.len();
pub const CHMOD_RECURSE_ROW: usize = CHMOD_BITS.len() + 1;
pub const CHMOD_ROWS: usize = CHMOD_BITS.len() + 2;
/// What the buttons do to each selected entry's own mode.
pub const CHMOD_BUTTONS: &[&str] = &["&Set", "Set &marked", "&Clear marked", "Ca&ncel"];

impl ChmodDialog {
    /// Re-render the octal field from the boxes.
    pub(super) fn sync_octal(&mut self) {
        self.octal = format!("{:o}", self.mode);
        self.octal_cursor = self.octal.chars().count();
    }

    /// ...and the other way, for whatever the octal field now says.
    pub(super) fn sync_mode(&mut self) {
        if let Ok(mode) = u32::from_str_radix(self.octal.trim(), 8)
            && mode <= 0o7777
        {
            self.mode = mode;
        }
    }
}

/// A list a script raised with `menu`, and where the pick goes.
pub struct RemoteMenu {
    pub title: String,
    pub items: Vec<String>,
    pub selected: usize,
    pub reply: std::sync::mpsc::Sender<String>,
}

/// Something `C-x u` can put back.
#[derive(Debug, Clone)]
pub enum UndoStep {
    /// What a move job did, as `(from, to)` pairs in the order it did
    /// them.
    Moved(Vec<(PathBuf, PathBuf)>),
    /// A bulk rename's batch in its directory, as `(old, new)` names.
    /// It is put back the way it was done - in two phases - so a swap
    /// swaps back, where a pair at a time would find both names taken.
    Renamed {
        dir: PathBuf,
        renames: Vec<(OsString, OsString)>,
    },
    /// What F8 sent to the trash, by where it was.
    Trashed(Vec<PathBuf>),
    /// What came back out of the trash, by where it went.
    Restored(Vec<PathBuf>),
}

/// How many undo steps are kept: enough for a session's regrets, few
/// enough that the oldest are still about the disk as it is.
pub const UNDO_DEPTH: usize = 32;

impl UndoStep {
    /// The row C-x u shows: what undoing this would do.
    pub fn describe(&self) -> String {
        fn name(path: &Path) -> String {
            path.file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned()
        }
        match self {
            UndoStep::Moved(pairs) => match pairs.as_slice() {
                [(from, to)] => format!(
                    "Put \"{}\" back from {}",
                    name(from),
                    crate::ui::abbrev_home(to.parent().unwrap_or(to))
                ),
                _ => format!("Put {} moved items back", pairs.len()),
            },
            UndoStep::Renamed { dir, renames } => format!(
                "Put {} renamed name(s) back in {}",
                renames.len(),
                crate::ui::abbrev_home(dir)
            ),
            UndoStep::Trashed(paths) => match paths.as_slice() {
                [path] => format!("Take \"{}\" out of the trash", name(path)),
                _ => format!("Take {} items out of the trash", paths.len()),
            },
            UndoStep::Restored(paths) => match paths.as_slice() {
                [path] => format!("Put \"{}\" back in the trash", name(path)),
                _ => format!("Put {} items back in the trash", paths.len()),
            },
        }
    }
}

/// C-x e: mc's chattr window - the file flags `lsattr` shows, as check
/// boxes, and what the cursor entry has now in `lsattr`'s letters.
pub struct ChattrDialog {
    pub paths: Vec<PathBuf>,
    /// What the boxes say.
    pub flags: u32,
    /// What the cursor entry has, to show beside them.
    pub was: u32,
    pub name: String,
    /// Focused row: one per flag, then the buttons.
    pub row: usize,
    pub button: usize,
}

pub const CHATTR_ROWS: usize = rcmd_core::attrs::FLAGS.len();
/// chmod's three ways to spend the boxes: exactly, added, taken away.
pub const CHATTR_BUTTONS: &[&str] = &["&Set", "Set &marked", "&Clear marked", "Ca&ncel"];

/// C-x o: MC's chown window - the system's users and groups as two
/// pick lists, with what is being changed beside them.
pub struct ChownDialog {
    pub paths: Vec<PathBuf>,
    pub users: Vec<(u32, String)>,
    pub groups: Vec<(u32, String)>,
    pub user_row: usize,
    pub group_row: usize,
    /// 0 = the user list, 1 = the group list, 2 = the recurse box,
    /// 3 = the buttons.
    pub column: usize,
    pub button: usize,
    pub name: String,
    pub owner: String,
    pub group: String,
    /// Walk into directories.
    pub recurse: bool,
}

pub const CHOWN_BUTTONS: &[&str] = &["Set", "Cancel"];
/// F5/F6's buttons. Background is mc's, and it earns the `&` because
/// the two others start with letters it does not.
/// Queue is Total Commander's F2: the job waits until nothing else is
/// writing to the device it writes to, so two copies onto one USB stick
/// run one after the other instead of fighting over its head.
pub const TRANSFER_BUTTONS: &[&str] = &["OK", "&Background", "&Queue", "Cancel"];
pub const YES_NO: &[&str] = &["Yes", "No"];
pub const OK_CANCEL: &[&str] = &["OK", "Cancel"];
/// Focus stops in the chown window: two lists, the box, the buttons.
pub const CHOWN_STOPS: usize = 4;
pub const CHOWN_RECURSE_COL: usize = 2;
pub const CHOWN_BUTTON_COL: usize = 3;
/// Rows of each pick list on screen.
pub const CHOWN_ROWS: usize = 12;

impl ChownDialog {
    /// The list with the focus, and where its cursor sits.
    fn list(&self) -> (&[(u32, String)], usize) {
        if self.column == 0 {
            (&self.users, self.user_row)
        } else {
            (&self.groups, self.group_row)
        }
    }

    pub(super) fn move_by(&mut self, delta: isize) {
        let (list, row) = self.list();
        let last = list.len().saturating_sub(1);
        let next = (row as isize + delta).clamp(0, last as isize) as usize;
        if self.column == 0 {
            self.user_row = next;
        } else {
            self.group_row = next;
        }
    }

    /// What Set would write.
    pub(super) fn picked(&self) -> (Option<u32>, Option<u32>) {
        (
            self.users.get(self.user_row).map(|u| u.0),
            self.groups.get(self.group_row).map(|g| g.0),
        )
    }
}

/// C-x l / s / v / C-s: MC's four link commands in one form - what to
/// point at, and what to call it.
pub struct LinkDialog {
    pub kind: LinkKind,
    pub target: TextField,
    pub name: TextField,
    /// 0 = target, 1 = name, 2 = the buttons. Editing a symlink has no
    /// name row: the link already has one.
    pub row: usize,
    pub ok: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    /// C-x l: a second name for the same file.
    Hard,
    /// C-x s / C-x v: a link holding a path, absolute or relative.
    Symbolic,
    /// C-x C-s: rewrite an existing link's target.
    EditSymlink,
}

impl LinkDialog {
    pub fn title(&self) -> &'static str {
        match self.kind {
            LinkKind::Hard => " Hard link ",
            LinkKind::Symbolic => " Symlink ",
            LinkKind::EditSymlink => " Edit symlink ",
        }
    }

    /// Editing a link only has a target to change.
    pub fn rows(&self) -> usize {
        if self.kind == LinkKind::EditSymlink {
            1
        } else {
            2
        }
    }
}

pub struct ConfirmDialog {
    pub title: String,
    pub message: String,
    pub yes: bool,
    pub paths: Vec<PathBuf>,
    pub permanent: bool,
    pub kind: ConfirmKind,
    /// A command the answer would run, for the kinds that need one.
    pub command: Option<String>,
}

/// What a [`ConfirmDialog`] does when answered Yes.
#[derive(Clone, PartialEq, Eq)]
pub enum ConfirmKind {
    Delete,
    Quit,
    /// Dropping a hotlist entry. There is one dialog slot, so the
    /// confirm replaces the hotlist and puts it back either way.
    HotlistDelete {
        group: Vec<usize>,
        index: usize,
    },
    /// Enter about to run an `[[open]]` command, or an executable file
    /// - that one with the pause after it, as the command line has.
    Execute {
        quiet: bool,
    },
    /// F6 on a `trash://` panel: put these back where they came from.
    Restore,
    /// `M-Del` about to overwrite and delete.
    Wipe,
    /// F8 on a `proc://` panel: this signal to the processes.
    Signal(i32),
}

/// mc's Learn keys: the keys a terminal is supposed to send, and which
/// of them have actually arrived. rcmd cannot reprogram a terminal the
/// way mc's version rewrites its keymap, so this one answers the
/// question a user actually has - *what does rcmd see when I press
/// this?* - and names it the way the config would.
pub struct LearnDialog {
    /// Which of [`LEARN_KEYS`] have been pressed and arrived intact.
    pub seen: Vec<bool>,
    pub row: usize,
    /// The last key that arrived, in config spelling, and whether it
    /// was the one the cursor was on.
    pub last: Option<(String, bool)>,
}

/// The keys worth checking, in mc's order-ish: the function keys, the
/// movement block, and the modified arrows that terminals disagree
/// about most.
pub const LEARN_KEYS: &[&str] = &[
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
    "up",
    "down",
    "left",
    "right",
    "home",
    "end",
    "pgup",
    "pgdn",
    "insert",
    "delete",
    "tab",
    "shift+tab",
    "shift+f3",
    "shift+f4",
    "ctrl+left",
    "ctrl+right",
    "ctrl+up",
    "ctrl+down",
    "alt+enter",
];

/// The F2 user menu: the entries that apply here, the way down into
/// whatever submenu is open, and the row the cursor is on.
pub struct UserMenuDialog {
    /// The whole menu for this directory - `[[commands]]` plus a local
    /// `.mc.menu` if there is one - gathered when the menu opened, so
    /// the conditions are answered once and the list cannot change
    /// under the cursor.
    pub menu: Vec<UserCommand>,
    pub path: Vec<usize>,
    pub row: usize,
    /// Whether a `.mc.menu` in the panel's directory contributed.
    pub local: bool,
}

impl UserMenuDialog {
    /// The submenu being looked at.
    pub fn entries(&self) -> &[UserCommand] {
        let mut here = &self.menu[..];
        for &at in &self.path {
            match here.get(at) {
                Some(entry) => here = &entry.entries,
                None => break,
            }
        }
        here
    }
}

/// mc marks a dialog button's hotkey with `&` in front of a letter; a
/// label with no marker uses its first. Returns the letter (lowercased)
/// and where it sits in the label as drawn.
pub fn button_hotkey(label: &str) -> (String, Option<(usize, char)>) {
    match label.split_once('&') {
        Some((before, after)) => {
            let mut chars = after.chars();
            match chars.next() {
                Some(c) => (
                    format!("{before}{after}"),
                    Some((before.chars().count(), c.to_ascii_lowercase())),
                ),
                None => (before.to_string(), None),
            }
        }
        None => {
            let first = label.chars().next().map(|c| (0, c.to_ascii_lowercase()));
            (label.to_string(), first)
        }
    }
}

/// Which button a letter presses, if any.
pub fn button_for(labels: &[&str], c: char) -> Option<usize> {
    let c = c.to_ascii_lowercase();
    labels
        .iter()
        .position(|label| button_hotkey(label).1.is_some_and(|(_, hot)| hot == c))
}

/// A button label as it reads without its marker - what the code that
/// asks "which button is this?" compares against.
pub fn button_text(label: &str) -> String {
    button_hotkey(label).0
}

/// mc's underlined hotkeys: Alt and the letter a button is marked with
/// presses it, wherever the focus happens to be - which is what makes
/// them useful in a dialog with a text field in it. This moves the
/// focus onto that button; the caller then hands the dialog an Enter,
/// which every one of them already knows what to do with.
pub(super) fn focus_button(dialog: &mut Dialog, c: char) -> bool {
    let pick = |labels: &[&str], at: &mut usize| match button_for(labels, c) {
        Some(found) => {
            *at = found;
            true
        }
        None => false,
    };
    let pick2 = |labels: &[&str], ok: &mut bool| match button_for(labels, c) {
        Some(found) => {
            *ok = found == 0;
            true
        }
        None => false,
    };
    match dialog {
        Dialog::Confirm(d) => pick2(YES_NO, &mut d.yes),
        Dialog::RenamePreview(d) => pick2(YES_NO, &mut d.yes),
        Dialog::Chmod(d) => pick(CHMOD_BUTTONS, &mut d.button),
        Dialog::Chattr(d) => pick(CHATTR_BUTTONS, &mut d.button),
        Dialog::Chown(d) => pick(CHOWN_BUTTONS, &mut d.button),
        Dialog::FindResults(d) => pick(FIND_BUTTONS, &mut d.button),
        // these three only act on their button row, so the focus has to
        // go there as well as onto the button
        Dialog::Transfer(d) => {
            let landed = pick(TRANSFER_BUTTONS, &mut d.button);
            if landed {
                d.row = TRANSFER_ROWS;
            }
            landed
        }
        Dialog::Options(d) => {
            let landed = pick2(OK_CANCEL, &mut d.ok);
            if landed {
                d.cursor = OPTION_ROWS.len();
            }
            landed
        }
        Dialog::Pattern(d) => {
            let landed = pick2(OK_CANCEL, &mut d.ok);
            if landed {
                d.row = PATTERN_ROWS;
            }
            landed
        }
        Dialog::Find(d) => {
            let landed = pick2(OK_CANCEL, &mut d.ok);
            if landed {
                d.row = FIND_ROWS;
            }
            landed
        }
        Dialog::Link(d) => {
            let last = d.rows();
            let landed = pick2(OK_CANCEL, &mut d.ok);
            if landed {
                d.row = last;
            }
            landed
        }
        _ => false,
    }
}

/// How many viewed/edited files are remembered.
pub(super) const FILE_HISTORY: usize = 60;

/// One drawn row of the hotlist: the way back up, a group to walk into,
/// a place to go, or one of rcmd's own recent directories.
pub enum HotRow {
    Up,
    Group(usize),
    Entry(usize),
    Recent(String),
}

/// Where a hotlist entry being moved is: its group's way down, its
/// place in that group, and its label for the hint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotMove {
    pub group: Vec<usize>,
    pub index: usize,
    pub label: String,
}

/// The directory hotlist, which is a tree: `group` is the way down to
/// the one being looked at, `row` the selected row inside it.
pub struct HotlistDialog {
    pub group: Vec<usize>,
    pub row: usize,
    /// An entry picked up with `m`, waiting for a group to be put in.
    /// mc calls this cut-and-insert; it is the only way to move an
    /// entry that is already somewhere else. The entry stays where it
    /// is until `m` puts it down, so a dialog closed half way loses
    /// nothing.
    pub moving: Option<HotMove>,
    /// `C-s`: what has been typed to narrow the list. `None` is not
    /// filtering at all, which is what leaves the letter commands
    /// (a, g, e, m, d) meaning what they mean.
    pub filter: Option<String>,
}

impl HotlistDialog {
    pub fn at(group: Vec<usize>, row: usize) -> Box<Self> {
        Box::new(HotlistDialog {
            group,
            row,
            moving: None,
            filter: None,
        })
    }
}

pub enum Dialog {
    Input(InputDialog),
    Confirm(ConfirmDialog),
    /// Directory hotlist; the payload says where in the tree it is.
    Hotlist(Box<HotlistDialog>),
    Find(Box<FindDialog>),
    /// F2 user menu ([[commands]]); the payload says which submenu it
    /// is in and where the cursor is.
    UserMenu(Box<UserMenuDialog>),
    Options(OptionsDialog),
    /// Bulk rename: what the edited buffer asks for, awaiting Yes/No.
    RenamePreview(RenamePreview),
    /// Background-jobs list; the payload is the selected row.
    Jobs(usize),
    /// M-e: the panel's codepage, with the row it is on.
    Charset(usize),
    /// F9 > Left/Right > Sort order: the row it is on, of the rows
    /// [`App::sort_rows`] gives the active panel.
    SortOrder(usize),
    /// Git: switch branch - the local branches, and the row it is on.
    Branches(Box<BranchPick>),
    /// F9 > Options > Appearance: the theme list, with the row it is on.
    Skin(usize),
    /// F9 > Options > Learn keys.
    Learn(Box<LearnDialog>),
    /// C-x d: how to compare the two listings.
    Compare(CompareAsk),
    /// The viewed/edited file history; the payload is the selected row.
    FileHistory(usize),
    /// F9 > Command > Synchronize: the plan the comparison produced.
    Sync(Box<SyncDialog>),
    /// `C-x f`: the named filter sets and which are on.
    Filters(Box<FiltersDialog>),
    /// F9 > Left/Right > Sort groups: which groups, in what order.
    SortGroups(Box<SortGroupsDialog>),
    /// External panelize: the saved commands and the one being typed.
    Panelize(Box<PanelizeDialog>),
    /// Select / unselect group, and the panel filter.
    Pattern(Box<PatternDialog>),
    /// MC's find results window.
    FindResults(Box<FindResults>),
    /// M-h: the command-line history; the payload is the selected row.
    History(usize),
    /// M-H: the active panel's directory history, newest first; the
    /// payload is the selected row.
    DirHistory(usize),
    /// F9 > Command > Directory tree. Enter here changes the *current*
    /// panel and closes, which is mc's rule for the dialog - the tree
    /// listing mode moves the other panel instead.
    Tree(Box<Tree>),
    /// F5/F6: the copy/move form.
    Transfer(Box<TransferDialog>),
    /// C-x u: what can be undone, newest first; the payload is the
    /// selected row.
    Undo(usize),
    /// Alt+X: every action by name.
    Palette(Box<PaletteDialog>),
    /// `rcmd --remote menu TITLE`: a script's list to pick from.
    RemoteMenu(Box<RemoteMenu>),
    /// F9 > Command > Connections: the saved ones; the payload is the
    /// selected row.
    Connections(usize),
    /// C-x c: the chmod bit matrix.
    Chmod(Box<ChmodDialog>),
    /// C-x e: the chattr flags.
    Chattr(Box<ChattrDialog>),
    /// C-x o: the chown pick lists.
    Chown(Box<ChownDialog>),
    /// C-x l / s / v / C-s: the link form.
    Link(Box<LinkDialog>),
    /// C-x a: what the panels are sitting on that is not the local
    /// filesystem.
    Vfs(VfsDialog),
    /// M-/: the fuzzy finder over the tree under the panel.
    Fuzzy(Box<FuzzyDialog>),
}

/// The fuzzy finder: what is typed, and the tree it is matched against.
pub struct FuzzyDialog {
    pub field: TextField,
    pub root: PathBuf,
    /// Every path the walk has found so far, relative to `root`, and
    /// whether it is a directory.
    pub all: Vec<(String, bool)>,
    /// Indices into `all`, best match first.
    pub shown: Vec<usize>,
    pub selected: usize,
    pub top: usize,
    /// The walk, while it is still going.
    pub walking: Option<FindHandle>,
    /// The pattern `shown` was ranked for.
    pub ranked_for: Option<String>,
}

/// One line of the active VFS list.
pub struct VfsRow {
    /// What the row is: the prefix, the archive, the mount point.
    pub label: String,
    /// What else there is to say, in a column of its own: a disk's
    /// type and room.
    pub detail: String,
    /// Where Enter goes: the `sftp://` prefix, the archive's path, or
    /// the mount point.
    pub target: String,
    /// Which panels are on it right now - 0 left, 1 right.
    pub used_by: Vec<usize>,
    pub kind: VfsKind,
}

/// What a row of the list is. The first two are rcmd's own doing and
/// can be freed; the third is the machine's, and Enter is all it
/// answers to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum VfsKind {
    /// An SFTP or FTP connection, which can outlive the panel that
    /// opened it - the only kind that is ever idle.
    Remote,
    Archive,
    /// A disk, as `disks://` lists them.
    Mount,
}

/// `C-x f`: the named filter sets, and which of them this panel is
/// under. Far's filter menu.
pub struct FiltersDialog {
    /// One per `[[filter]]` entry, in config order.
    pub on: Vec<bool>,
    pub row: usize,
    /// Which panel it applies to - the active one when it opened.
    pub panel: Side,
}

/// F9 > Left/Right > Sort order > Group by kind of file: whether the panel keeps to
/// the groups, then the groups there are, ticked, in their order, and
/// below them the categories not used yet, unticked, then OK and
/// Cancel. OK keeps the ticked ones, in the state file, for both
/// panels.
pub struct SortGroupsDialog {
    pub rows: Vec<GroupRow>,
    /// Where the focus is: 0 is the switch, 1 to `rows.len()` a group,
    /// and one more the buttons.
    pub row: usize,
    /// The switch: this panel sorted by the groups.
    pub use_here: bool,
    /// On the buttons: OK, or Cancel.
    pub ok: bool,
    /// The panel it opened on: the one whose cursor `+` reads, and
    /// whose switch it is.
    pub panel: Side,
}

impl SortGroupsDialog {
    pub fn buttons_row(&self) -> usize {
        self.rows.len() + 1
    }

    /// The group the focus is on, if it is on one.
    pub fn group(&self) -> Option<usize> {
        (1..=self.rows.len())
            .contains(&self.row)
            .then(|| self.row - 1)
    }
}

pub struct GroupRow {
    pub rule: crate::config::SortGroupRule,
    pub on: bool,
}

pub struct VfsDialog {
    pub rows: Vec<VfsRow>,
    pub selected: usize,
    /// Which panel Enter moves. `C-x a` targets the active one; Far's
    /// M-F1 and M-F2 name a side outright.
    pub panel: Side,
}

/// The confirmation step of a bulk rename - nothing has touched the
/// filesystem yet when this is on screen.
pub struct RenamePreview {
    pub dir: PathBuf,
    pub renames: Vec<(std::ffi::OsString, String)>,
    pub deletes: Vec<std::ffi::OsString>,
    pub yes: bool,
}

/// An in-flight bulk rename editor session: the numbered temp buffer
/// and the original names its indices map back to.
pub struct BulkRename {
    pub(super) dir: PathBuf,
    pub(super) names: Vec<std::ffi::OsString>,
    pub(super) temp: PathBuf,
}

/// What closing an editor has to do afterwards. It belongs to the
/// editor rather than to the App: with more than one open at a time,
/// an App-wide slot would run the wrong one's follow-up.
pub enum EditFollowUp {
    /// A scratch copy of a remote file, to upload if it changed.
    Remote(RemoteEdit),
    /// A bulk-rename buffer, to diff into renames.
    Bulk(BulkRename),
}

/// MC's external panelize: the saved commands, and the one being
/// typed. Running one streams its output into the panel as it arrives.
pub struct PanelizeDialog {
    /// The command whose output becomes the listing.
    pub command: TextField,
    /// Which saved preset the cursor is on.
    pub row: usize,
    /// The list has the focus rather than the command field.
    pub on_list: bool,
    /// Ctrl+S: the field is asking for a name to save the command as,
    /// and where its cursor is.
    pub naming: Option<(String, usize)>,
}

/// MC's select / unselect / filter dialog: a pattern and the three
/// answers that change what it means. One form for all three, because
/// in mc they are one dialog with a different title.
pub struct PatternDialog {
    pub title: String,
    pub value: TextField,
    /// DN's other two questions: how big, and how recently touched.
    /// Empty asks nothing, which is what they both start as.
    pub size: TextField,
    pub newer: TextField,
    pub shell: bool,
    pub case_sensitive: bool,
    pub files_only: bool,
    /// Focused row: 0 is the pattern, 1 the size, 2 the age, then one
    /// per switch, then [`PATTERN_ROWS`] for the button row.
    pub row: usize,
    pub ok: bool,
    /// What OK does: mark, unmark, or filter the listing.
    pub kind: PatternKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PatternKind {
    Select { mark: bool },
    Filter,
}

/// The three fields plus the three switches.
pub const PATTERN_ROWS: usize = 6;
/// Rows 0..FIELDS are typed into; the rest are ticked.
pub const PATTERN_FIELDS: usize = 3;

impl PatternDialog {
    /// The core's shape of the same question.
    pub fn to_pattern(&self) -> rcmd_core::pattern::Pattern {
        rcmd_core::pattern::Pattern {
            text: self.value.value.trim().to_string(),
            shell: self.shell,
            case_sensitive: self.case_sensitive,
            files_only: self.files_only,
            size: self.size.value.trim().to_string(),
            newer: self.newer.value.trim().to_string(),
        }
    }

    /// The field the cursor is in, if it is in one.
    pub fn field_mut(&mut self) -> Option<&mut TextField> {
        match self.row {
            0 => Some(&mut self.value),
            1 => Some(&mut self.size),
            2 => Some(&mut self.newer),
            _ => None,
        }
    }

    /// The three fields, as they were answered.
    pub fn fields(&self) -> [&TextField; 3] {
        [&self.value, &self.size, &self.newer]
    }

    /// A pattern field whose history fits the question: what gets
    /// marked is not what a panel is filtered by.
    pub fn pattern_field(kind: PatternKind, value: impl Into<String>) -> TextField {
        TextField::new(value).with_history(match kind {
            PatternKind::Select { .. } => "select",
            PatternKind::Filter => "panel-filter",
        })
    }

    pub(super) fn toggle(&mut self) {
        match self.row {
            3 => self.files_only = !self.files_only,
            4 => self.case_sensitive = !self.case_sensitive,
            5 => self.shell = !self.shell,
            _ => {}
        }
    }

    pub(super) fn step(&mut self, step: isize) {
        let last = PATTERN_ROWS as isize; // the button row
        let mut row = self.row as isize + step;
        if row < 0 {
            row = last;
        } else if row > last {
            row = 0;
        }
        self.row = row as usize;
    }
}

/// F9 > Options > Panel options - MC-style checkbox form over the
/// config toggles. OK applies everything live and writes the config
/// file immediately (exit-time saves only cover panel state, so a
/// second running instance cannot clobber applied options).
pub struct OptionsDialog {
    /// Focused row: an index into [`OPTION_ROWS`], or its length for
    /// the OK/Cancel button row.
    pub cursor: usize,
    /// Current value of every toggle, indexed by [`Opt`].
    pub values: [bool; OPT_COUNT],
    /// Percentage of the window given to the left / top panel.
    pub ratio: u16,
    /// Focused button on the button row: true = OK.
    pub ok: bool,
}

/// One setting in the form. Radio pairs (editor, theme) are stored as a
/// bool too: the label spells out which side `true` means.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Opt {
    HorizontalSplit,
    MenuBar,
    MiniStatus,
    FreeSpace,
    StatusLine,
    CommandLine,
    KeyBar,
    Hidden,
    Lynx,
    QuickSearchAnywhere,
    Mouse,
    Watch,
    RestoreOtherDir,
    RestoreLeftDir,
    Git,
    ConfirmDelete,
    ConfirmOverwrite,
    ConfirmExit,
    ConfirmHotlistDelete,
    ConfirmExecute,
    Subshell,
    ExternalEditor,
    /// Not a setting: how many there are. Adding one above grows the
    /// values array with it, which is the point - [`OPT_COUNT`] used to
    /// be a hand-kept number, and getting it wrong indexed past the end
    /// of the array. Keep this last.
    Count,
}

pub const OPT_COUNT: usize = Opt::Count as usize;

/// A row of the options form: a section heading or a setting.
pub enum OptRow {
    Head(&'static str),
    /// Checkbox: label.
    Check(Opt, &'static str),
    /// Radio pair: (label, text for false, text for true).
    Radio(Opt, &'static str, &'static str, &'static str),
    /// The panel split percentage, adjusted with Left/Right.
    Ratio(&'static str),
}

/// The form, in display order. One dialog covering MC's five (PLAN4 S0):
/// sections keep it readable without five separate screens.
pub const OPTION_ROWS: &[OptRow] = &[
    OptRow::Head("Layout"),
    OptRow::Radio(Opt::HorizontalSplit, "Split ", "vertical", "horizontal"),
    OptRow::Ratio("Panel size"),
    OptRow::Check(Opt::MenuBar, "Menu bar"),
    OptRow::Check(Opt::StatusLine, "Status line (in the active panel)"),
    OptRow::Check(Opt::MiniStatus, "Mini status (per panel)"),
    OptRow::Check(Opt::FreeSpace, "Free space in the panel footer"),
    OptRow::Check(Opt::CommandLine, "Command line"),
    OptRow::Check(Opt::KeyBar, "Key bar"),
    OptRow::Head("Panel"),
    OptRow::Check(Opt::Hidden, "Show hidden files"),
    OptRow::Check(Opt::Lynx, "Lynx-like motion"),
    OptRow::Check(
        Opt::QuickSearchAnywhere,
        "Quick search anywhere in the name",
    ),
    OptRow::Check(Opt::Mouse, "Mouse support"),
    OptRow::Check(Opt::Watch, "Auto-reload panels"),
    OptRow::Check(Opt::RestoreOtherDir, "Right panel starts where it last was"),
    OptRow::Check(Opt::RestoreLeftDir, "Left panel starts where it last was"),
    OptRow::Check(Opt::Git, "Git status"),
    OptRow::Head("Confirmation"),
    OptRow::Check(Opt::ConfirmDelete, "Ask before deleting"),
    OptRow::Check(Opt::ConfirmOverwrite, "Ask before overwriting"),
    OptRow::Check(Opt::ConfirmExit, "Ask before quitting"),
    OptRow::Check(
        Opt::ConfirmHotlistDelete,
        "Ask before dropping a hotlist entry",
    ),
    OptRow::Check(Opt::ConfirmExecute, "Ask before Enter runs a file"),
    OptRow::Head("Shell and editor"),
    OptRow::Check(Opt::Subshell, "Persistent subshell"),
    OptRow::Radio(Opt::ExternalEditor, "Editor", "internal", "external"),
    // Appearance is a list of its own (F9 > Options > Appearance): a
    // skin is one of however many files are installed, which is not a
    // thing a two-way radio can hold.
];

impl OptRow {
    pub fn opt(&self) -> Option<Opt> {
        match self {
            OptRow::Head(_) => None,
            OptRow::Check(opt, _) | OptRow::Radio(opt, ..) => Some(*opt),
            // the ratio is a stop for the cursor but has no bool
            OptRow::Ratio(_) => None,
        }
    }

    /// Rows the cursor may land on: settings and the ratio, not headings.
    pub fn selectable(&self) -> bool {
        !matches!(self, OptRow::Head(_))
    }
}

impl OptionsDialog {
    pub fn get(&self, opt: Opt) -> bool {
        self.values[opt as usize]
    }

    fn set(&mut self, opt: Opt, on: bool) {
        self.values[opt as usize] = on;
    }

    pub(super) fn toggle(&mut self) {
        if let Some(opt) = OPTION_ROWS.get(self.cursor).and_then(OptRow::opt) {
            let now = self.get(opt);
            self.set(opt, !now);
        }
    }

    /// Left/Right on the ratio row nudges the split by 5%.
    pub(super) fn nudge(&mut self, step: i16) -> bool {
        if !matches!(OPTION_ROWS.get(self.cursor), Some(OptRow::Ratio(_))) {
            return false;
        }
        self.ratio = (self.ratio as i16 + step).clamp(20, 80) as u16;
        true
    }

    /// Move the cursor by `step`, skipping section headings and
    /// stopping on the button row (which sits past the last option).
    pub(super) fn step(&mut self, step: isize) {
        let last = OPTION_ROWS.len(); // the button row
        let mut cursor = self.cursor as isize;
        loop {
            cursor += step;
            if cursor < 0 {
                cursor = last as isize;
            } else if cursor > last as isize {
                cursor = 0;
            }
            if cursor as usize == last
                || OPTION_ROWS
                    .get(cursor as usize)
                    .is_some_and(OptRow::selectable)
            {
                self.cursor = cursor as usize;
                return;
            }
        }
    }
}
