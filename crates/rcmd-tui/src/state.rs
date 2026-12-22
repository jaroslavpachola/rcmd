//! Runtime state rcmd owns and writes: panel state, the hotlist, and
//! whatever the options form toggles. Split out of `config.toml`
//! (PLAN4 S0) so the user's own file is never rewritten - comments and
//! hand formatting survive because rcmd only ever *reads* it.
//!
//! Layering: defaults < `config.toml` < `state.toml`. State is sparse -
//! only keys rcmd actually changed are stored, so a config edit keeps
//! working for everything the user never touched in the UI.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use std::path::Path;

use crate::app::Side;
use crate::config::{Config, HotEntry};

/// Every field optional: `None` = "rcmd never changed this", so the
/// config file (or the built-in default) still decides.
/// A connection under a name: where (a URL, start directory and all),
/// the key to try first, and whether the keyring keeps its password.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedConnection {
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default)]
    pub keyring: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_hidden: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort_reverse: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub listing: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lynx: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mouse: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watch: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subshell: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brief_columns: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split_ratio: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_menubar: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_mini_status: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_free_space: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_status: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_cmdline: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_keybar: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm_delete: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm_overwrite: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm_exit: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm_hotlist_delete: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm_execute: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit_tab_size: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit_fill_tabs: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit_auto_indent: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit_backspace_tabs: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit_wrap_column: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit_line_numbers: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit_backups: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit_trim_trailing: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit_final_newline: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit_show_whitespace: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit_margin: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit_clipboard: Option<bool>,
    /// `None` = never edited in rcmd, so `config.toml`'s list stands.
    /// Once `a`/`d` touches it, this owns the list outright.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hotlist: Option<Vec<HotEntry>>,
    /// Sort groups, as the sort groups dialog left them. `None` = never
    /// touched there, so `config.toml`'s `[[sort_group]]` list stands;
    /// once OK is pressed in it, this owns the list outright.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort_group: Option<Vec<crate::config::SortGroupRule>>,
    /// Panelize presets. `None` = never touched here, so the config
    /// file's list stands; once one is saved or dropped, this owns it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panelize: Option<Vec<crate::config::PanelizePreset>>,
    /// Command lines from previous sessions, oldest first (M-h lists
    /// them, C-p/M-p walk them).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cmd_history: Vec<String>,
    /// What was typed into each dialog field before, newest last, kept
    /// per field (`mkdir`, `cd`, `chown`…). mc keeps these too; M-p and
    /// M-n walk them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub field_history: BTreeMap<String, Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restore_other_dir: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quick_search_anywhere: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restore_left_dir: Option<bool>,
    /// Where the panel that was not active was when rcmd last closed.
    /// Read only when there is no `panel_dirs`, and still written, for
    /// an older rcmd reading the same file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other_dir: Option<String>,
    /// Where each panel was when rcmd last closed, left then right;
    /// empty = nowhere known. See [`State::panel_dir`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panel_dirs: Vec<String>,
    /// Files opened in the viewer or the editor, newest last. Far
    /// keeps this on Alt+F11 and it is the one history you want right
    /// after closing a screen.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_history: Vec<String>,
    /// Where rcmd has been, and how often and how recently. The
    /// hotlist's recent half is ranked by this instead of by arrival
    /// order, so the directory you actually work in rises to the top
    /// and is still there next session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub visits: Vec<Visit>,
    /// Saved connections - F9 > Command > Connections. A password is
    /// never among them: that is the keyring's, or nobody's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connections: Vec<SavedConnection>,
    /// The last find, which the next Alt+F7 opens on - mc keeps its
    /// answers for the session, this keeps them for the next one too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub find: Option<FindMemory>,
    /// How each panel looked, left then right: mc keeps one set per
    /// panel in panels.ini. The top-level `show_hidden`, `sort_key`,
    /// `sort_reverse` and `listing` are still written, from the active
    /// panel, for an older rcmd reading the same file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panels: Vec<PanelLook>,
    /// Where the editor was in each recently edited file, newest last:
    /// mc's "save file position".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edit_positions: Vec<EditPosition>,
}

impl State {
    /// Where the panel on `side` was left, if that is still a directory.
    pub fn panel_dir(&self, side: Side) -> Option<PathBuf> {
        let dir = match (self.panel_dirs.get(side.index()), side) {
            (Some(dir), _) => Some(dir),
            (None, Side::Right) => self.other_dir.as_ref(),
            (None, Side::Left) => None,
        };
        dir.map(PathBuf::from).filter(|dir| dir.is_dir())
    }
}

/// One file's place in the editor.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EditPosition {
    pub path: String,
    pub line: usize,
    pub col: usize,
}

/// How many files' positions are kept.
const EDIT_POSITIONS: usize = 200;

/// Remember where the editor was in `path`.
pub fn remember_position(path: &Path, line: usize, col: usize) -> Result<()> {
    let path = path.display().to_string();
    update(move |s| {
        s.edit_positions.retain(|p| p.path != path);
        s.edit_positions.push(EditPosition { path, line, col });
        let over = s.edit_positions.len().saturating_sub(EDIT_POSITIONS);
        s.edit_positions.drain(..over);
    })
}

/// Where the editor was in `path` last time, if it was.
pub fn position_of(path: &Path) -> Option<(usize, usize)> {
    let path = path.display().to_string();
    load()
        .0
        .edit_positions
        .into_iter()
        .rev()
        .find(|p| p.path == path)
        .map(|p| (p.line, p.col))
}

/// One panel's own settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelLook {
    pub show_hidden: bool,
    pub sort_key: String,
    pub sort_reverse: bool,
    pub mix_dirs: bool,
    pub sort_case: bool,
    /// The sort groups switched off here: said this way round so that
    /// a state file from before them leaves them on.
    pub groups_off: bool,
    pub listing: String,
}

impl PanelLook {
    pub fn of(panel: &rcmd_core::panel::Panel) -> PanelLook {
        PanelLook {
            show_hidden: panel.show_hidden,
            sort_key: crate::config::sort_key_name(panel.sort_key).to_string(),
            sort_reverse: panel.sort_reverse,
            mix_dirs: panel.mix_dirs,
            sort_case: panel.sort_case,
            groups_off: !panel.use_groups,
            listing: crate::config::list_mode_name(panel.list_mode).to_string(),
        }
    }

    pub fn put_on(&self, panel: &mut rcmd_core::panel::Panel) {
        panel.show_hidden = self.show_hidden;
        panel.sort_key = crate::config::sort_key_from_name(&self.sort_key);
        panel.sort_reverse = self.sort_reverse;
        panel.mix_dirs = self.mix_dirs;
        panel.sort_case = self.sort_case;
        panel.use_groups = !self.groups_off;
        panel.list_mode = crate::config::list_mode_from_name(&self.listing);
    }
}

/// The find dialog's answers, less the start directory: that is where
/// the panel is, every time.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FindMemory {
    pub name: String,
    pub content: String,
    pub ignore: String,
    pub size: String,
    pub newer: String,
    pub depth: String,
    pub shell: bool,
    pub name_case: bool,
    pub case_sensitive: bool,
    pub whole_words: bool,
    pub regex: bool,
    pub all_charsets: bool,
    pub first_hit: bool,
    pub recursive: bool,
    pub skip_hidden: bool,
    pub follow_links: bool,
    pub skip_ignored: bool,
    pub archives: bool,
}

/// mc's defaults: any name, shell patterns, down the whole tree, one
/// result per file.
impl Default for FindMemory {
    fn default() -> Self {
        FindMemory {
            name: "*".into(),
            content: String::new(),
            ignore: String::new(),
            size: String::new(),
            newer: String::new(),
            depth: String::new(),
            shell: true,
            name_case: false,
            case_sensitive: false,
            whole_words: false,
            regex: false,
            all_charsets: false,
            first_hit: true,
            recursive: true,
            skip_hidden: false,
            follow_links: false,
            skip_ignored: true,
            archives: false,
        }
    }
}

/// One directory in the visit log.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Visit {
    pub path: String,
    pub count: u32,
    /// Unix seconds of the last visit.
    pub last: i64,
}

/// How many directories the log keeps. Beyond this the lowest-scoring
/// go, which is the point of scoring them.
pub const VISITS: usize = 200;

/// zoxide's frecency, on the same four steps: a visit is worth more the
/// more recently it happened, so ten visits last year lose to three
/// this morning without either being forgotten.
pub fn frecency(visit: &Visit, now: i64) -> f64 {
    let age = (now - visit.last).max(0);
    let weight = if age < 3_600 {
        4.0
    } else if age < 86_400 {
        2.0
    } else if age < 604_800 {
        0.5
    } else {
        0.25
    };
    f64::from(visit.count) * weight
}

/// Fold one visit into a log: same path, one more visit; new path, a
/// new row. Used both while running and when merging this session's
/// log into whatever is on disk, which is why it takes a count.
pub fn merge_visit(log: &mut Vec<Visit>, path: &str, count: u32, last: i64) {
    match log.iter_mut().find(|v| v.path == path) {
        Some(visit) => {
            visit.count = visit.count.saturating_add(count);
            visit.last = visit.last.max(last);
        }
        None => log.push(Visit {
            path: path.to_string(),
            count,
            last,
        }),
    }
}

/// Drop the lowest-scoring rows once the log is over its cap.
pub fn trim_visits(log: &mut Vec<Visit>, now: i64) {
    if log.len() <= VISITS {
        return;
    }
    log.sort_by(|a, b| {
        frecency(b, now)
            .partial_cmp(&frecency(a, now))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    log.truncate(VISITS);
}

/// `$XDG_STATE_HOME/rcmd/state.toml`, falling back to
/// `~/.local/state/rcmd/state.toml` per the XDG spec.
pub fn state_path() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_STATE_HOME") {
        return Some(PathBuf::from(dir).join("rcmd/state.toml"));
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state/rcmd/state.toml"))
}

/// Missing file → empty state; unparsable → empty state plus a warning
/// (a broken state file must never stop rcmd from starting).
pub fn load() -> (State, Option<String>) {
    match state_path() {
        Some(path) => load_at(&path),
        None => (State::default(), None),
    }
}

/// [`load`] from a file of the caller's choosing. Only a file that is
/// not there is an empty state without a word: one that cannot be read
/// or parsed is the user's still, and [`update_at`] leaves it alone.
pub fn load_at(path: &Path) -> (State, Option<String>) {
    match std::fs::read_to_string(path) {
        Ok(text) => match toml::from_str(&text) {
            Ok(state) => (state, None),
            Err(err) => {
                let first = err.to_string().lines().next().unwrap_or("").to_string();
                (State::default(), Some(format!("state: {first}")))
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (State::default(), None),
        Err(err) => (State::default(), Some(format!("state: {err}"))),
    }
}

pub fn save(state: &State) -> Result<()> {
    match state_path() {
        Some(path) => save_at(&path, state),
        None => Ok(()),
    }
}

/// [`save`] to a file of the caller's choosing.
pub fn save_at(path: &Path, state: &State) -> Result<()> {
    write_whole(path, &toml::to_string_pretty(state)?)
}

/// Write `text` to `path` so that a reader sees the old file or the new
/// one, never half of either: a temporary file beside it, renamed over
/// it. Written in place, a crash or a second instance reading at the
/// wrong moment finds a file cut short - which does not parse, which
/// is how a state file used to be lost.
pub fn write_whole(path: &Path, text: &str) -> Result<()> {
    use std::io::Write as _;
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(text.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

/// Read-modify-write against the *on-disk* state, so a long-lived
/// instance never clobbers what another one saved meanwhile.
pub fn update(f: impl FnOnce(&mut State)) -> Result<()> {
    match state_path() {
        Some(path) => update_at(&path, f),
        None => Ok(()),
    }
}

/// [`update`] on a file of the caller's choosing. A file that cannot be
/// read or parsed is not written over: [`load_at`] stood in the
/// defaults for it, and saving those would wipe the history, the
/// hotlist and the connections in it. The caller says why it did not
/// save, and the file waits for the user to mend it.
pub fn update_at(path: &Path, f: impl FnOnce(&mut State)) -> Result<()> {
    let (mut state, warning) = load_at(path);
    if let Some(warning) = warning {
        let why = warning.trim_start_matches("state: ");
        anyhow::bail!("{} left as it is: {why}", path.display());
    }
    f(&mut state);
    save_at(path, &state)
}

/// Persist what the panels ended up showing, on the way out.
///
/// Written onto the *on-disk* state rather than this instance's copy:
/// options-form and hotlist changes are written through when they
/// happen, and another instance may have saved its own since we
/// started. Shared by both front ends - a window's last directory is
/// worth as much as a terminal's.
pub fn save_session(app: &crate::app::App) -> Result<()> {
    let panel = &app.panels[app.active];
    let (show_hidden, sort_reverse) = (panel.show_hidden, panel.sort_reverse);
    let sort_key = crate::config::sort_key_name(panel.sort_key).to_string();
    let listing = crate::config::list_mode_name(panel.list_mode).to_string();
    let looks: Vec<PanelLook> = app.panels.iter().map(PanelLook::of).collect();
    let history: Vec<String> = app.cmdline.history().to_vec();
    // the visit log is merged rather than written: another instance has
    // been going places too, and its counts are as real as ours
    let visits: Vec<Visit> = app.visit_log().to_vec();
    // where the panels ended up, for the next start. Only a local
    // directory: reconnecting an sftp:// panel unasked, at startup, is
    // not a favour. An editor on its own has no panels to speak for
    let dir_of = |side: Side| {
        let panel = &app.panels[side];
        (!app.is_standalone() && panel.is_local() && panel.archive.is_none())
            .then(|| panel.local_cwd().display().to_string())
    };
    let dirs = Side::BOTH.map(dir_of);
    let other_dir = dir_of(app.active.other());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // the App's own state file: a test's App writes to its own
    app.update_state(|s| {
        s.show_hidden = Some(show_hidden);
        s.sort_key = Some(sort_key);
        s.sort_reverse = Some(sort_reverse);
        s.listing = Some(listing);
        s.panels = looks;
        s.cmd_history = history;
        if let Some(dir) = other_dir {
            s.other_dir = Some(dir);
        }
        // a side with nothing to say keeps what it said before
        for (side, dir) in dirs.into_iter().enumerate() {
            if let Some(dir) = dir {
                if s.panel_dirs.len() <= side {
                    s.panel_dirs.resize(side + 1, String::new());
                }
                s.panel_dirs[side] = dir;
            }
        }
        for visit in &visits {
            match s.visits.iter().any(|v| v.path == visit.path) {
                // ours already includes what was on disk when we
                // started, so a path we know is ours to state outright
                true => {
                    if let Some(theirs) = s.visits.iter_mut().find(|v| v.path == visit.path) {
                        theirs.count = theirs.count.max(visit.count);
                        theirs.last = theirs.last.max(visit.last);
                    }
                }
                false => merge_visit(&mut s.visits, &visit.path, visit.count, visit.last),
            }
        }
        trim_visits(&mut s.visits, now);
    })
}

/// Overlay the state onto an effective config. Only `Some` fields win.
pub fn apply(state: &State, config: &mut Config) {
    macro_rules! set {
        ($($field:ident),+ $(,)?) => {$(
            if let Some(value) = state.$field.clone() {
                config.$field = value;
            }
        )+};
    }
    set!(
        show_hidden,
        sort_key,
        sort_reverse,
        listing,
        mouse,
        watch,
        restore_other_dir,
        restore_left_dir,
        quick_search_anywhere,
        git,
        subshell,
        editor,
        theme,
        confirm_delete,
        confirm_overwrite,
        confirm_exit,
        confirm_hotlist_delete,
        confirm_execute,
        brief_columns,
        split,
        split_ratio,
        show_menubar,
        show_mini_status,
        show_free_space,
        show_status,
        show_cmdline,
        show_keybar,
        edit_tab_size,
        edit_fill_tabs,
        edit_auto_indent,
        edit_backspace_tabs,
        edit_wrap_column,
        edit_line_numbers,
        edit_backups,
        edit_clipboard,
        edit_trim_trailing,
        edit_final_newline,
        edit_show_whitespace,
        edit_margin
    );
    // `lynx` is Option in the config too: unset means "follow the preset".
    if state.lynx.is_some() {
        config.lynx = state.lynx;
    }
    if let Some(hotlist) = state.hotlist.clone() {
        config.hotlist = hotlist;
    }
    if let Some(panelize) = state.panelize.clone() {
        config.panelize = panelize;
    }
    if let Some(groups) = state.sort_group.clone() {
        config.sort_group = groups;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A state file that does not parse is the user's (a hand edit, a
    /// newer rcmd's key, a half-written file): an update must leave it
    /// as it is, not save the defaults over it.
    #[test]
    fn an_update_leaves_a_state_file_that_does_not_parse_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.toml");
        let broken = "theme = \"dark\"\nhotlist = [ { name = \"home\", path = \"/home\" \n";
        std::fs::write(&path, broken).unwrap();
        let saved = update_at(&path, |s| s.split_ratio = Some(40));
        assert!(saved.is_err(), "the update said it saved");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
    }

    /// Bytes that are not UTF-8 are no more an empty state than bad TOML.
    #[test]
    fn an_update_leaves_a_state_file_that_is_not_text_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.toml");
        let broken = b"theme = \"\xff\xfe\"\n";
        std::fs::write(&path, broken).unwrap();
        assert!(
            load_at(&path).1.is_some(),
            "no warning for unreadable bytes"
        );
        assert!(update_at(&path, |s| s.split_ratio = Some(40)).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), broken);
    }

    /// A missing file is an empty state, and an update creates it - and
    /// leaves no temporary file of its own beside it.
    #[test]
    fn an_update_creates_the_file_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rcmd/state.toml");
        assert_eq!(load_at(&path).1, None);
        update_at(&path, |s| s.theme = Some("dark".into())).unwrap();
        update_at(&path, |s| s.split_ratio = Some(40)).unwrap();
        let (state, warning) = load_at(&path);
        assert_eq!(warning, None);
        assert_eq!(state.theme.as_deref(), Some("dark"));
        assert_eq!(state.split_ratio, Some(40));
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["state.toml"]);
    }

    #[test]
    fn empty_state_changes_nothing() {
        let mut config = Config::default();
        let before = format!("{config:?}");
        apply(&State::default(), &mut config);
        assert_eq!(before, format!("{config:?}"));
    }

    #[test]
    fn state_overrides_config() {
        let mut config = Config {
            theme: "mc".into(),
            show_hidden: true,
            ..Config::default()
        };
        let state = State {
            theme: Some("dark".into()),
            show_hidden: Some(false),
            ..State::default()
        };
        apply(&state, &mut config);
        assert_eq!(config.theme, "dark");
        assert!(!config.show_hidden);
        // untouched keys still come from the config
        assert_eq!(config.editor, "internal");
    }

    #[test]
    fn frecency_prefers_the_recent_over_the_merely_frequent() {
        let now = 1_000_000i64;
        let today = Visit {
            path: "/today".into(),
            count: 3,
            last: now - 60,
        };
        let last_year = Visit {
            path: "/old".into(),
            count: 40,
            last: now - 400 * 86_400,
        };
        assert!(frecency(&today, now) > frecency(&last_year, now));
        // and neither is forgotten: forty visits still outrank one
        let once_last_year = Visit {
            path: "/once".into(),
            count: 1,
            last: now - 400 * 86_400,
        };
        assert!(frecency(&last_year, now) > frecency(&once_last_year, now));
        // a clock that went backwards is not a negative age
        let future = Visit {
            path: "/future".into(),
            count: 1,
            last: now + 10_000,
        };
        assert_eq!(frecency(&future, now), 4.0);
    }

    #[test]
    fn a_visit_folds_into_the_log_and_the_log_is_capped() {
        let now = 1_000_000i64;
        let mut log = Vec::new();
        merge_visit(&mut log, "/a", 1, now - 10);
        merge_visit(&mut log, "/a", 1, now);
        merge_visit(&mut log, "/b", 1, now);
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].count, 2);
        assert_eq!(log[0].last, now, "the newer visit wins the timestamp");

        // over the cap, the lowest-scoring rows go
        for i in 0..VISITS {
            merge_visit(&mut log, &format!("/filler{i}"), 1, now - 400 * 86_400);
        }
        trim_visits(&mut log, now);
        assert_eq!(log.len(), VISITS);
        assert!(log.iter().any(|v| v.path == "/a"), "the busy one stayed");
    }

    #[test]
    fn sparse_state_round_trips_without_none_keys() {
        let state = State {
            listing: Some("long".into()),
            ..State::default()
        };
        let text = toml::to_string_pretty(&state).unwrap();
        assert!(text.contains("listing"));
        assert!(!text.contains("theme"));
        let back: State = toml::from_str(&text).unwrap();
        assert_eq!(back.listing.as_deref(), Some("long"));
        assert_eq!(back.theme, None);
    }
}
