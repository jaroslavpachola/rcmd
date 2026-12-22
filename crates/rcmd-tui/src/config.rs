//! `~/.config/rcmd/config.toml` - the user's file, and **read-only**
//! from rcmd's side: comments and hand formatting survive because
//! nothing here ever writes it back. Everything rcmd changes at runtime
//! (panel state, hotlist, options-form toggles) lives in
//! [`crate::state`] and is overlaid on top at load time.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rcmd_core::panel::{ListMode, SortKey};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// "mc" (classic blue), "dark" (truecolor) or "bw" (no colour at
    /// all, mc's `-b`). Applied at startup.
    pub theme: String,
    /// The colours the editor and viewer draw syntax in: "auto" picks
    /// by the theme (a light one for a light background, none for
    /// "bw"), "none" draws none, and anything else names one of
    /// syntect's themes or a `.tmTheme` file.
    pub syntax_theme: String,
    /// "mc" or "modern" (turns lynx-like motion on by default).
    pub keymap: String,
    /// Lynx-like motion: Left = parent directory, Right = enter the
    /// directory under the cursor (files stay untouched). Toggled from
    /// F9 > Options and persisted; unset follows the keymap preset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lynx: Option<bool>,
    /// Quick search (C-s, M-s) matches anywhere in a name, not only at
    /// its start as mc's does. Off by default; F9 > Options.
    pub quick_search_anywhere: bool,
    pub show_hidden: bool,
    pub sort_key: String,
    pub sort_reverse: bool,
    /// Panel listing format: "brief" | "full" | "long" | "tree" |
    /// "user" (the last one draws `listing_format`).
    pub listing: String,
    /// MC's user-defined listing format, drawn when `listing = "user"`:
    /// a panel size, an optional repeat count and then field names.
    /// See [`crate::format`].
    pub listing_format: String,
    /// Auto-reload panels when their directory changes on disk.
    pub watch: bool,
    /// Start the right panel where it was when rcmd last closed. A
    /// directory given on the command line always wins.
    pub restore_other_dir: bool,
    /// The same for the left panel, which otherwise starts where the
    /// shell is.
    pub restore_left_dir: bool,
    /// Mouse support (click, double-click, wheel). Additive only -
    /// hold Shift to select terminal text while it is on.
    pub mouse: bool,
    /// Git status column + branch in the panel title inside work trees
    /// (needs the `git` build feature, on by default).
    pub git: bool,
    /// "internal" (the built-in editor) or "external" ($VISUAL/$EDITOR).
    pub editor: String,
    /// Keep a persistent `$SHELL` on its own pty: Ctrl+O toggles to its
    /// screen, typed commands run inside it, panels follow its cwd.
    /// false = the pre-3.0 one-shot command execution.
    pub subshell: bool,
    /// Columns of names in the brief listing (MC shows two). 1 keeps
    /// the pre-4.0 single full-width column.
    pub brief_columns: u16,
    /// Panel split direction: "vertical" (side by side, the default) or
    /// "horizontal" (one above the other), as in MC's Layout dialog.
    pub split: String,
    /// Percentage of the window given to the left / top panel, 20..80.
    pub split_ratio: u16,
    /// Draw MC's permanent menu bar across the top (F9 opens the menu
    /// either way).
    pub show_menubar: bool,
    /// Draw a status row inside each panel describing that panel's
    /// cursor entry (MC's "mini status"). Off by default: rcmd's single
    /// status line already covers the active panel, so this earns its
    /// row mainly by showing the *other* panel's entry too.
    pub show_mini_status: bool,
    /// Draw the filesystem's free space in a local panel's footer and
    /// the info panel (MC's `free_space`). The marked-files total stays
    /// either way: it is only there while something is marked.
    pub show_free_space: bool,
    /// A scrollbar on a panel's right edge while its listing is longer
    /// than the panel, as mc and Far draw one; clicked or dragged, it
    /// moves the cursor there.
    pub scrollbars: bool,
    /// Draw the status line showing the cursor entry.
    pub show_status: bool,
    /// Draw the command line. With it hidden, plain characters only
    /// trigger key bindings - there is nowhere for them to be typed.
    pub show_cmdline: bool,
    /// Draw the F1..F10 key bar along the bottom.
    pub show_keybar: bool,
    /// Ask before deleting (F8 / Shift+F8).
    pub confirm_delete: bool,
    /// Ask before overwriting an existing file during copy/move; false
    /// answers "overwrite all" for every job.
    pub confirm_overwrite: bool,
    /// Ask before quitting (F10). MC asks by default; rcmd does not.
    pub confirm_exit: bool,
    /// Ask before dropping an entry from the directory hotlist. There
    /// is no undo for that list, so this one starts on.
    pub confirm_hotlist_delete: bool,
    /// Ask before Enter runs an `[[open]]` command or an executable
    /// file. MC's "confirm execute", and off for the same reason.
    pub confirm_execute: bool,
    /// How long a lone Esc waits for its follow-up key before acting as
    /// a plain Escape (MC's meta prefix: Esc 1..0 = F1..F10, Esc x =
    /// Alt+X). Raise it towards MC's 1000 when typing those by hand.
    pub esc_timeout_ms: u64,
    /// Built-in editor, mc's editor options: columns between tab
    /// stops - what a tab is worth on screen and how far one Tab key
    /// gets you when tabs are filled with spaces.
    pub edit_tab_size: u16,
    /// How the listing writes a time, as strftime: mc's `%b %e %H:%M`
    /// for anything from the last six months...
    pub time_format: String,
    /// ...and for anything older, or in the future, where the year says
    /// more than the minute - the rule `ls -l` and mc both follow.
    pub time_format_old: String,
    /// Sizes in powers of 1000 (k, M, G) rather than 1024 - mc's "Use
    /// SI size units".
    pub si_units: bool,
    /// Tab inserts spaces up to the next stop instead of a tab.
    pub edit_fill_tabs: bool,
    /// Enter copies the current line's leading whitespace.
    pub edit_auto_indent: bool,
    /// Inside leading whitespace, Backspace takes the whole tab stop.
    pub edit_backspace_tabs: bool,
    /// Column the editor's soft wrap (Alt+W) folds at; 0 = the window
    /// width, which is mc's "dynamic" wrap.
    pub edit_wrap_column: u16,
    /// Find file shows its matches in mc's results window (Chdir,
    /// Again, Panelize, View, Edit). false = the pre-4.0 behaviour,
    /// where they stream straight into the panel as a panelized
    /// listing - which is one keystroke shorter and loses the list.
    pub find_window: bool,
    /// Enter on a file no `[[open]]` rule claims, and not executable,
    /// hands it to the desktop (`xdg-open`, or `open` on macOS) when
    /// there is a display to open it on. Off: such an Enter does nothing, as before 4.9.
    pub desktop_open: bool,
    /// F3 on a PDF, a man page, an image or a tarball shows what it
    /// says rather than its bytes, through rcmd's own small set of
    /// `[[view]]` rules - each used only when its tool is installed,
    /// and always after the user's. Off: only the user's rules.
    pub builtin_view: bool,
    /// The terminal's title says where the active panel is, as mc's
    /// "Xterm window title" does; the title from before is put back on
    /// the way out.
    pub terminal_title: bool,
    /// A job that ran in the background, or for longer than ten
    /// seconds, says when it is done: the bell, and a desktop notice
    /// where the terminal passes one on (the window build sends one of
    /// its own).
    pub notify_done: bool,
    /// Use the kitty keyboard protocol in the terminals that have it
    /// (kitty, foot, WezTerm, Ghostty, Alacritty): Esc acts at once,
    /// Ctrl+I is not Tab, the Ctrl-digits can be bound.
    pub kitty_keyboard: bool,
    /// Draw the line-number gutter (Alt+N toggles it).
    pub edit_line_numbers: bool,
    /// Keep the previous contents as `file~` on every save.
    pub edit_backups: bool,
    /// Take the blanks off the ends of lines when saving.
    pub edit_trim_trailing: bool,
    /// End every saved file with a newline.
    pub edit_final_newline: bool,
    /// Show tabs as `→` and trailing blanks as `·`.
    pub edit_show_whitespace: bool,
    /// A right margin drawn at this column; 0 = none.
    pub edit_margin: u16,
    /// Copy and cut also reach the desktop clipboard, and paste reads
    /// it - through wl-copy / xclip / xsel / pbcopy, whichever is
    /// there, or with no desktop the terminal's, by OSC 52. Off = the
    /// editor's own clipboard only.
    pub edit_clipboard: bool,
    /// Custom bindings on top of the presets. Bare entries under
    /// `[keys]` bind in the panel, and `[keys.panel|viewer|editor]`
    /// sub-tables bind in that context:
    ///
    /// ```toml
    /// [keys]
    /// "ctrl+y" = "swap-panels"     # panel, as before
    /// [keys.viewer]
    /// "ctrl+w" = "wrap"
    /// ```
    pub keys: BTreeMap<String, toml::Value>,
    pub hotlist: Vec<HotEntry>,
    /// Openers consulted by Enter on a file, in file order - the first
    /// matching glob wins.
    pub open: Vec<OpenRule>,
    /// View filters consulted by F3: the command's stdout is shown in
    /// the internal viewer (`view = "pdftotext %f -"`). Shift+F3 views
    /// the raw bytes. Same shape and matching as `[[open]]`.
    pub view: Vec<OpenRule>,
    /// `[[vfs]]` - mc's extfs: files that open like archives, read
    /// through commands of your own or through mc's helper scripts.
    pub vfs: Vec<VfsRule>,
    /// User commands: the F2 menu, in file order.
    pub commands: Vec<UserCommand>,
    /// Saved panelize commands, in file order.
    pub panelize: Vec<PanelizePreset>,
    /// `[[filter]]` - named mask lists, switched on and off together
    /// from `C-x f`. Far's filter menu, which is the one thing its
    /// panels do that rcmd's single anonymous glob cannot.
    pub filter: Vec<FilterSet>,
    /// Per-name / per-type colour rules, in file order - the first
    /// matching one wins. MC's filehighlight, as TOML.
    pub highlight: Vec<HighlightRule>,
    /// `[[sort_group]]`: Far's sort groups - masks (or a `type`) whose
    /// files come ahead of the rest of a listing, or after it with
    /// `place = "last"`, whatever the sort key.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sort_group: Vec<SortGroupRule>,
}

/// One row of the directory hotlist. mc's hotlist is a tree, so this is
/// one too: an entry with a `path` is a place to go, an entry with
/// `entries` is a group to walk into. An entry with neither is an empty
/// group - which is what a group is before anything is put in it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HotEntry {
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<HotEntry>,
}

impl HotEntry {
    pub fn is_group(&self) -> bool {
        self.path.is_empty()
    }

    /// Whether `path` is anywhere in this subtree - what "already in
    /// the hotlist" means once the hotlist has depth.
    pub fn holds(entries: &[HotEntry], path: &str) -> bool {
        entries
            .iter()
            .any(|e| e.path == path || HotEntry::holds(&e.entries, path))
    }
}

/// `[[filter]]` - a named mask list. Several can be on at once: what
/// the panel shows is then everything any of them shows, minus
/// everything any of them hides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterSet {
    pub name: String,
    /// A mask list: `*.c,*.h|*_test.*`.
    pub mask: String,
}

/// `[[panelize]]` - a named command whose output becomes a listing.
/// MC keeps these in its own dialog and its own file; rcmd keeps them
/// beside every other list you can name, and the ones you save while
/// running go to the state file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelizePreset {
    pub name: String,
    pub run: String,
}

/// `[[vfs]]` - a kind of file Enter goes into, like an archive: `match`
/// says which files (a mask list), and either `script` names one of
/// mc's extfs helpers or `list` and `copyout` are the two commands
/// (`%f` the file, `%p` the member, `%t` where to write it).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VfsRule {
    #[serde(rename = "match")]
    pub pattern: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub script: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub list: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub copyout: String,
}

impl VfsRule {
    pub fn matches(&self, name: &str) -> bool {
        !self.pattern.is_empty()
            && rcmd_core::pattern::Masks::parse(&self.pattern, true).matches(name)
    }

    /// The commands, or `None` for a rule that names neither a script
    /// nor both of them.
    pub fn rule(&self) -> Option<rcmd_core::extfs::ExtRule> {
        let home = |s: &str| match s.strip_prefix("~/") {
            Some(rest) => format!("{}/{rest}", std::env::var("HOME").unwrap_or_default()),
            None => s.to_string(),
        };
        if !self.script.is_empty() {
            return Some(rcmd_core::extfs::ExtRule::script(&home(&self.script)));
        }
        (!self.list.is_empty() && !self.copyout.is_empty()).then(|| rcmd_core::extfs::ExtRule {
            list: self.list.clone(),
            copyout: self.copyout.clone(),
        })
    }
}

/// `[[open]]` / `[[view]]` - mc.ext's four matchers and a command.
/// What the file is called (`match`, a glob, or `regex`), what it is
/// (`type`, a regex over what `file -b` says of it) and where it is
/// (`directory`, a regex over the panel's path); every matcher given
/// must hold, and a rule with none never matches.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OpenRule {
    #[serde(default, rename = "match", skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regex: Option<String>,
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
    pub run: String,
}

impl OpenRule {
    pub fn by_glob(pattern: &str, run: &str) -> Self {
        OpenRule {
            pattern: Some(pattern.to_string()),
            run: run.to_string(),
            ..OpenRule::default()
        }
    }

    /// Whether the rule applies to `name` in `dir`. The glob is a
    /// case-insensitive mask list (`*.jpg,*.png|thumb_*`), the regexes
    /// are what they say (`(?i)` is
    /// there). `file_type` is asked for `file -b`'s line only when a
    /// rule wants it, so the usual rules cost no process.
    pub fn matches(&self, name: &str, dir: &Path, file_type: &mut dyn FnMut() -> String) -> bool {
        if self.pattern.is_none()
            && self.regex.is_none()
            && self.kind.is_none()
            && self.directory.is_none()
        {
            return false;
        }
        if let Some(glob) = &self.pattern
            && !rcmd_core::pattern::Masks::parse(glob, true).matches(name)
        {
            return false;
        }
        if let Some(re) = &self.regex
            && !regex_matches(re, name)
        {
            return false;
        }
        if let Some(re) = &self.directory
            && !regex_matches(re, &dir.to_string_lossy())
        {
            return false;
        }
        if let Some(re) = &self.kind
            && !regex_matches(re, &file_type())
        {
            return false;
        }
        true
    }
}

/// A regex that does not compile matches nothing - a rule is not the
/// place to fail loudly, Enter is pressed a hundred times a day.
fn regex_matches(re: &str, text: &str) -> bool {
    regex::Regex::new(re).is_ok_and(|re| re.is_match(text))
}

/// The desktop's own opener, if this session has a desktop: `open` on
/// macOS, `xdg-open` under X or Wayland. `None` over a bare ssh, where
/// spawning a browser would happen on the wrong machine, if at all.
pub fn desktop_opener() -> Option<&'static str> {
    let candidate = if cfg!(target_os = "macos") {
        "open"
    } else if std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some()
    {
        "xdg-open"
    } else {
        return None;
    };
    on_path(candidate).then_some(candidate)
}

/// Whether `tool` is a file somewhere on `$PATH`.
fn on_path(tool: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(tool).is_file()))
}

/// rcmd's own `[[view]]` rules, for a fresh install whose F3 on a PDF
/// would otherwise show bytes: mc ships `mc.ext` with hundreds, this is
/// the handful that matter, each kept only when its tool is installed.
/// A man page is told by what `file` says rather than by `*.1` alone,
/// or `syslog.1` would be run through `man`.
pub fn builtin_view_rules() -> &'static [OpenRule] {
    static RULES: std::sync::OnceLock<Vec<OpenRule>> = std::sync::OnceLock::new();
    RULES.get_or_init(|| {
        let man = (1..=9)
            .map(|n| format!("*.{n},*.{n}.gz"))
            .collect::<Vec<_>>()
            .join(",");
        let table: Vec<(String, Option<&str>, &str, &str)> = vec![
            ("*.pdf".into(), None, "pdftotext", "pdftotext -layout %f -"),
            ("*.ps,*.eps".into(), None, "ps2ascii", "ps2ascii %f"),
            ("*.djvu".into(), None, "djvutxt", "djvutxt %f"),
            ("*.doc".into(), None, "antiword", "antiword %f"),
            ("*.docx".into(), None, "docx2txt", "docx2txt %f -"),
            ("*.odt".into(), None, "odt2txt", "odt2txt %f"),
            (man, Some("troff"), "man", "man -l %f"),
            (
                "*.tar,*.tar.gz,*.tgz,*.tar.bz2,*.tbz,*.tbz2,*.tar.xz,*.txz,*.tar.zst".into(),
                None,
                "tar",
                "tar -tvf %f",
            ),
            (
                "*.jpg,*.jpeg,*.png,*.gif,*.webp,*.tif,*.tiff,*.heic,*.bmp".into(),
                None,
                "exiftool",
                "exiftool %f",
            ),
            (
                "*.mp3,*.flac,*.ogg,*.opus,*.m4a,*.wav,*.mp4,*.mkv,*.webm,*.avi,*.mov".into(),
                None,
                "mediainfo",
                "mediainfo %f",
            ),
        ];
        table
            .into_iter()
            .filter(|(_, _, tool, _)| on_path(tool))
            .map(|(pattern, kind, _, run)| OpenRule {
                pattern: Some(pattern),
                kind: kind.map(str::to_string),
                run: run.to_string(),
                ..OpenRule::default()
            })
            .collect()
    })
}

/// What `file -b` says about a path, for `type =` rules; empty when
/// there is no `file` to ask.
pub fn file_type_of(path: &Path) -> String {
    std::process::Command::new("file")
        .args(["-b", "--"])
        .arg(path)
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_default()
}

/// `[[highlight]]` - `match = "*.tar.gz"` or `type = "exe"`, plus the
/// colour to draw such entries in (and optionally `bold`). MC keeps the
/// groups in `filehighlight.ini` and their colours in the skin; rcmd
/// puts both in one rule, because splitting them over two files only
/// ever made sense when the skin was shipped separately.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HighlightRule {
    /// Glob on the entry name; mutually exclusive with `type`.
    #[serde(default, rename = "match", skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// One of `dir exe link linkdir broken file` - what the entry *is*,
    /// where `match` says what it is called.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub color: String,
    /// `None` keeps whatever the entry kind draws by default, so a rule
    /// that only sets a colour does not quietly un-bold directories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
}

/// `[[sort_group]]` - `match = "*.rs,*.toml"` or `type = "exe"`, as
/// `[[highlight]]` takes them, and `place = "first"` (the default) or
/// `"last"`. `name` is what the Kind column calls it; a group that is
/// one category alone (`match = "@pictures"`) is named for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SortGroupRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, rename = "match", skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default = "first_place")]
    pub place: String,
}

fn first_place() -> String {
    "first".into()
}

impl SortGroupRule {
    /// The rules, ready for a panel's sort; a warning for each that
    /// could not be understood, which is left out.
    pub fn compile(rules: &[SortGroupRule]) -> (rcmd_core::panel::SortGroups, Vec<String>) {
        let mut groups = rcmd_core::panel::SortGroups::default();
        let mut warnings = Vec::new();
        for rule in rules {
            let last = match rule.place.as_str() {
                "first" => false,
                "last" => true,
                other => {
                    warnings.push(format!("sort_group: place is first or last, not '{other}'"));
                    continue;
                }
            };
            let masks = rule.pattern.as_deref();
            for unknown in masks.map(rcmd_core::category::unknown).unwrap_or_default() {
                warnings.push(format!("sort_group: no category {unknown}"));
            }
            let name = rule
                .name
                .as_deref()
                .or(masks.and_then(rcmd_core::category::label_of));
            if let Err(err) = groups.push(name, masks, rule.kind.as_deref(), last) {
                warnings.push(format!("sort_group: {err}"));
            }
        }
        (groups, warnings)
    }

    /// A group of one category, placed first, as the sort groups
    /// dialog offers the categories nobody has used yet.
    pub fn of_category(category: &rcmd_core::category::Category) -> Self {
        SortGroupRule {
            name: None,
            pattern: Some(format!("@{}", category.key)),
            kind: None,
            place: first_place(),
        }
    }

    /// What the dialog and the Kind column call it: its own name, its
    /// category's, or else what it matches.
    pub fn label(&self) -> String {
        let masks = self.pattern.as_deref();
        self.name
            .as_deref()
            .or(masks.and_then(rcmd_core::category::label_of))
            .or(masks)
            .or(self.kind.as_deref())
            .unwrap_or_default()
            .to_string()
    }

    pub fn is_last(&self) -> bool {
        self.place == "last"
    }
}

/// `[[commands]]` - a named shell template with `%f %d %D %t` macros,
/// shown in the F2 menu; `key` optionally binds it directly.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserCommand {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub run: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// mc's user-menu condition: the entry is only offered when it
    /// holds. See [`rcmd_core::usermenu`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// A submenu. mc's `menu` file is flat; rcmd's TOML is not, because
    /// a menu of thirty entries wants sections and TOML can say so.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<UserCommand>,
}

impl UserCommand {
    pub fn is_submenu(&self) -> bool {
        !self.entries.is_empty()
    }
}

/// `[keys]` split by context, with anything unparsable reported.
#[derive(Debug, Default, Clone)]
pub struct KeyContexts {
    pub panel: BTreeMap<String, String>,
    pub viewer: BTreeMap<String, String>,
    pub editor: BTreeMap<String, String>,
    pub dialog: BTreeMap<String, String>,
}

impl Config {
    /// True when the panels are stacked instead of side by side.
    pub fn horizontal_split(&self) -> bool {
        self.split == "horizontal"
    }

    /// Brief-listing columns, clamped to what fits sensibly.
    pub fn columns(&self) -> u16 {
        self.brief_columns.clamp(1, 6)
    }

    /// The split percentage, clamped to something usable.
    pub fn ratio(&self) -> u16 {
        self.split_ratio.clamp(20, 80)
    }

    /// Sort the raw `[keys]` table into per-context maps. A string value
    /// is a panel binding (the pre-4.0 shape); a sub-table is a context.
    /// Unknown contexts and odd value types become warnings rather than
    /// a refusal to start.
    pub fn key_contexts(&self) -> (KeyContexts, Vec<String>) {
        let mut out = KeyContexts::default();
        let mut warnings = Vec::new();
        for (key, value) in &self.keys {
            match value {
                toml::Value::String(action) => {
                    out.panel.insert(key.clone(), action.clone());
                }
                toml::Value::Table(table) => {
                    let target = match key.as_str() {
                        "panel" => &mut out.panel,
                        "viewer" => &mut out.viewer,
                        "editor" => &mut out.editor,
                        "dialog" => &mut out.dialog,
                        other => {
                            warnings.push(format!(
                                "unknown key context '[keys.{other}]' \
                                 (panel, viewer, editor, dialog)"
                            ));
                            continue;
                        }
                    };
                    for (k, v) in table {
                        match v.as_str() {
                            Some(action) => {
                                target.insert(k.clone(), action.to_string());
                            }
                            None => {
                                warnings.push(format!("[keys.{key}] '{k}' must be an action name"));
                            }
                        }
                    }
                }
                _ => warnings.push(format!("[keys] '{key}' must be an action name or a table")),
            }
        }
        (out, warnings)
    }

    /// Effective lynx-motion state: an explicit `lynx` wins, otherwise
    /// the "modern" preset implies on.
    pub fn lynx_on(&self) -> bool {
        self.lynx.unwrap_or(self.keymap == "modern")
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            theme: "mc".into(),
            syntax_theme: "auto".into(),
            keymap: "mc".into(),
            lynx: None,
            quick_search_anywhere: false,
            show_hidden: true,
            sort_key: "name".into(),
            sort_reverse: false,
            listing: "full".into(),
            listing_format: crate::format::DEFAULT.into(),
            watch: true,
            restore_other_dir: true,
            restore_left_dir: false,
            mouse: true,
            git: false,
            editor: "internal".into(),
            subshell: true,
            brief_columns: 2,
            split: "vertical".into(),
            split_ratio: 50,
            show_menubar: false,
            show_mini_status: false,
            show_free_space: true,
            scrollbars: true,
            show_status: true,
            show_cmdline: true,
            show_keybar: true,
            confirm_delete: true,
            confirm_overwrite: true,
            confirm_exit: false,
            confirm_hotlist_delete: true,
            confirm_execute: false,
            esc_timeout_ms: crate::app::ESC_TIMEOUT_MS,
            edit_tab_size: 8,
            time_format: "%b %e %H:%M".into(),
            time_format_old: "%b %e  %Y".into(),
            si_units: false,
            edit_fill_tabs: false,
            edit_auto_indent: true,
            edit_backspace_tabs: false,
            edit_wrap_column: 0,
            find_window: true,
            desktop_open: true,
            builtin_view: true,
            terminal_title: true,
            notify_done: true,
            kitty_keyboard: true,
            edit_line_numbers: false,
            edit_backups: false,
            edit_trim_trailing: false,
            edit_final_newline: false,
            edit_show_whitespace: false,
            edit_margin: 0,
            edit_clipboard: true,
            keys: BTreeMap::new(),
            hotlist: Vec::new(),
            open: Vec::new(),
            view: Vec::new(),
            vfs: Vec::new(),
            commands: Vec::new(),
            panelize: Vec::new(),
            filter: Vec::new(),
            highlight: Vec::new(),
            sort_group: Vec::new(),
        }
    }
}

impl Config {
    /// The editor options as the editor core takes them.
    pub fn edit_prefs(&self) -> rcmd_edit::Prefs {
        rcmd_edit::Prefs {
            tab_size: (self.edit_tab_size as usize).clamp(1, 16),
            fill_tabs: self.edit_fill_tabs,
            auto_indent: self.edit_auto_indent,
            backspace_tabs: self.edit_backspace_tabs,
            backup: self.edit_backups,
            trim_trailing: self.edit_trim_trailing,
            final_newline: self.edit_final_newline,
        }
    }
}

pub fn config_path() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME") {
        return Some(PathBuf::from(dir).join("rcmd/config.toml"));
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config/rcmd/config.toml"))
}

/// The effective configuration: the user's file with [`crate::state`]
/// overlaid on top. Missing file → defaults; unparsable file → defaults
/// plus a warning (never refuse to start over a config typo).
pub fn load() -> (Config, Option<String>) {
    load_at(
        config_path().as_deref(),
        crate::state::state_path().as_deref(),
    )
}

/// [`load`] from files of the caller's choosing, for an App given its
/// own (`App::new_in`); `None` is no such file.
pub fn load_at(
    config: Option<&std::path::Path>,
    state: Option<&std::path::Path>,
) -> (Config, Option<String>) {
    let mut warnings: Vec<String> = Vec::new();
    let text = config.and_then(|path| std::fs::read_to_string(path).ok());
    let mut config = match &text {
        Some(text) => match toml::from_str(text) {
            Ok(config) => config,
            Err(err) => {
                warnings.push(format!("config: {}", toml_error(&err.to_string())));
                Config::default()
            }
        },
        None => Config::default(),
    };

    let (state, state_warning) = state.map_or_else(Default::default, crate::state::load_at);
    warnings.extend(state_warning);
    crate::state::apply(&state, &mut config);

    (config, (!warnings.is_empty()).then(|| warnings.join(" · ")))
}

/// A TOML error on one line: where it is, and what is wrong there. The
/// parser's own message spreads over five - the position, an excerpt of
/// the file with a caret under the spot, then the reason - and the
/// first line alone, which is all a status line used to show, is the
/// position without the reason.
pub fn toml_error(message: &str) -> String {
    let mut lines = message.lines();
    let at = lines
        .next()
        .unwrap_or_default()
        .trim_start_matches("TOML parse error at ")
        .to_string();
    // the excerpt is the lines that open with a gutter: "  |", "3 |"
    let excerpt = |line: &str| {
        let head = line.trim_start();
        head.starts_with('|')
            || head.split_once('|').is_some_and(|(n, _)| {
                !n.trim().is_empty() && n.trim().chars().all(|c| c.is_ascii_digit())
            })
    };
    let why: Vec<&str> = lines
        .map(str::trim)
        .filter(|line| !line.is_empty() && !excerpt(line))
        .collect();
    match why.is_empty() {
        true => at,
        false => format!("{at}: {}", why.join("; ")),
    }
}

/// `rcmd --print-config`: every setting at its default, each line
/// commented out, for a config file to be started from - uncommenting a
/// line is the whole of changing it.
pub fn print_config() -> String {
    let body = toml::to_string_pretty(&Config::default()).unwrap_or_default();
    let mut out = String::from(
        "# rcmd configuration - every setting at its default.\n\
         # Uncomment a line to change it; the README says what each does.\n\
         # Saved in the editor Edit config file opens, it applies at once.\n\n",
    );
    // the plain settings; the lists and tables are empty by default,
    // which says nothing of what goes in them - the examples below do
    for line in body.lines() {
        if line.starts_with('[') {
            break;
        }
        if line.ends_with("= []") {
            continue;
        }
        out.push_str("# ");
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(EXAMPLES);
    out
}

/// The tables and lists, one example of each, commented out as the
/// settings are: taking an example is uncommenting it. The plain
/// settings come before them in the file, as TOML needs them to.
const EXAMPLES: &str = r#"
# # ---- lists and tables: an example of each ----

# [[sort_group]]            # classes of file kept together, whatever the
# match = "@pictures"       # sort: a mask list, a category (@pictures
#                           # @videos @audio @ebooks @documents @archives
#                           # @sources) or type = "exe"; a category alone
#                           # names the group, as the Kind column shows it
# [[sort_group]]
# name = "Code"
# match = "*.rs,*.toml"
# [[sort_group]]
# match = "*.o,*.tmp"
# place = "last"            # after the rest of the listing, not ahead

# [[highlight]]             # colours by name or kind: first match wins
# match = "*.tar.gz,@archives"
# color = "brightred"       # mc's colour names, #rrggbb or "default"
# [[highlight]]
# type = "exe"              # dir linkdir exe link broken file
# color = "magenta"
# bold = true

# [[filter]]                # named filter sets, C-x f
# name = "sources"
# mask = "*.c,*.h|*_test.*"

# [[open]]                  # Enter on a matching file runs this
# match = "@videos"         # match (masks) / regex (name) / type (file -b)
# run = "mpv %f"            # / directory (path): all given must hold

# [[hotlist]]               # Ctrl+\ - a tree, as in mc
# label = "projects"
# path = "/home/you/git"

# [[panelize]]              # saved panelize commands
# name = "modified"
# run = "git ls-files -m"

# [[commands]]              # the F2 user menu; key binds one directly
# name = "git status"
# run = "git status | less"
# key = "ctrl+g"

# [keys]                    # bindings on top of the preset, by action
# "ctrl+y" = "swap-panels"  # name - the palette (M-x) lists them all
# [keys.viewer]
# "ctrl+w" = "wrap"
# [keys.editor]
# "ctrl+q" = "quit"

# [window]                  # rcmd-egui only
# font = "DejaVu Sans Mono"
# font_size = 14
"#;

pub fn list_mode_from_name(name: &str) -> ListMode {
    match name {
        "brief" => ListMode::Brief,
        "long" => ListMode::Long,
        "tree" => ListMode::Tree,
        "user" => ListMode::User,
        _ => ListMode::Full,
    }
}

pub fn list_mode_name(mode: ListMode) -> &'static str {
    match mode {
        ListMode::Brief => "brief",
        ListMode::Full => "full",
        ListMode::Long => "long",
        ListMode::Tree => "tree",
        ListMode::User => "user",
    }
}

pub fn sort_key_from_name(name: &str) -> SortKey {
    match name {
        "ext" => SortKey::Ext,
        "size" => SortKey::Size,
        "mtime" => SortKey::Mtime,
        "atime" => SortKey::Atime,
        "ctime" => SortKey::Ctime,
        "owner" => SortKey::Owner,
        "group" => SortKey::Group,
        "unsorted" => SortKey::Unsorted,
        "version" => SortKey::Version,
        "cpu" => SortKey::Cpu,
        _ => SortKey::Name,
    }
}

pub fn sort_key_name(key: SortKey) -> &'static str {
    match key {
        SortKey::Name => "name",
        SortKey::Ext => "ext",
        SortKey::Size => "size",
        SortKey::Mtime => "mtime",
        SortKey::Atime => "atime",
        SortKey::Ctime => "ctime",
        SortKey::Owner => "owner",
        SortKey::Group => "group",
        SortKey::Unsorted => "unsorted",
        SortKey::Version => "version",
        SortKey::Cpu => "cpu",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_sort_group_of_one_category_is_named_for_it() {
        let rules: Vec<super::SortGroupRule> = toml::from_str::<super::Config>(
            "[[sort_group]]\nmatch = \"@pictures\"\n\n\
             [[sort_group]]\nname = \"Code\"\nmatch = \"@sources,*.toml\"\n\n\
             [[sort_group]]\nmatch = \"@picturs\"\nplace = \"last\"\n",
        )
        .unwrap()
        .sort_group;
        assert_eq!(rules[0].label(), "Pictures");
        assert_eq!(rules[1].label(), "Code");
        assert_eq!(rules[2].label(), "@picturs");
        assert!(rules[2].is_last());
        let (groups, warnings) = super::SortGroupRule::compile(&rules);
        assert_eq!(warnings, ["sort_group: no category @picturs"]);
        let photo = rcmd_core::entry::Entry {
            name: "IMG_1.JPG".into(),
            kind: rcmd_core::entry::EntryKind::File,
            ..rcmd_core::entry::Entry::parent()
        };
        assert_eq!(groups.name_of(&photo, "IMG_1.JPG"), Some("Pictures"));
        assert_eq!(groups.name_of(&photo, "Cargo.toml"), Some("Code"));
    }

    #[test]
    fn a_toml_error_says_where_and_why_on_one_line() {
        let err = toml::from_str::<Config>("theme = 3\nsplit = \"x")
            .unwrap_err()
            .to_string();
        let one = toml_error(&err);
        assert!(!one.contains('\n'), "{one}");
        assert!(one.starts_with("line "), "{one}");
        assert!(one.contains(": "), "the reason is there too: {one}");
    }

    #[test]
    fn the_printed_config_reads_back_uncommented() {
        let printed = print_config();
        assert!(
            printed
                .lines()
                .filter(|l| !l.is_empty())
                .all(|l| l.starts_with('#'))
        );
        // past the header, which is prose; the rest, every line
        // uncommented at once, is a config
        let (_, body) = printed.split_once("\n\n").unwrap();
        let uncommented: String = body
            .lines()
            .map(|l| l.strip_prefix("# ").unwrap_or(l))
            .collect::<Vec<_>>()
            .join("\n");
        let back: Config = toml::from_str(&uncommented).expect("the template is valid TOML");
        // the settings are the defaults...
        let (settings, _) = uncommented.split_once("[[").unwrap();
        let settings: Config = toml::from_str(settings).unwrap();
        assert_eq!(
            toml::to_string(&settings).unwrap(),
            toml::to_string(&Config::default()).unwrap()
        );
        // ...and each list and table has an example that takes
        assert_eq!(back.sort_group.len(), 3);
        assert_eq!(back.highlight.len(), 2);
        assert!(!back.filter.is_empty() && !back.open.is_empty());
        assert!(!back.hotlist.is_empty() && !back.panelize.is_empty());
        assert!(!back.commands.is_empty() && !back.keys.is_empty());
        let (_, warnings) = SortGroupRule::compile(&back.sort_group);
        assert!(warnings.is_empty(), "{warnings:?}");
        let (_, warnings) = back.key_contexts();
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn the_builtin_view_rules_need_their_tools() {
        let rules = builtin_view_rules();
        // tar is everywhere a test runs; a tool nobody has is nowhere
        let has_tar = std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("tar").is_file()));
        let tarball = rules.iter().any(|r| r.run.starts_with("tar "));
        assert_eq!(tarball, has_tar);
        let mut no_type = String::new;
        if has_tar {
            let rule = rules.iter().find(|r| r.run.starts_with("tar ")).unwrap();
            assert!(rule.matches("backup.tar.gz", Path::new("/tmp"), &mut no_type));
            assert!(!rule.matches("notes.txt", Path::new("/tmp"), &mut no_type));
        }
        // a man page is what file(1) says it is, not a rotated log
        if let Some(man) = rules.iter().find(|r| r.run.starts_with("man ")) {
            let mut log = || "ASCII text".to_string();
            assert!(!man.matches("syslog.1", Path::new("/var/log"), &mut log));
            let mut troff = || "troff or preprocessor input, ASCII text".to_string();
            assert!(man.matches("ls.1", Path::new("/tmp"), &mut troff));
        }
    }

    #[test]
    fn open_rules_match_by_name_type_and_place() {
        use super::OpenRule;
        use std::path::Path;
        let dir = Path::new("/srv/www");
        let asked = std::cell::Cell::new(0);
        let mut probe = || {
            asked.set(asked.get() + 1);
            "ELF 64-bit LSB executable".to_string()
        };
        let glob = OpenRule::by_glob("*.LOG", "");
        assert!(glob.matches("today.log", dir, &mut probe));
        // and the glob is the dialogs' mask list, case folded as it
        // always was here
        let masks = OpenRule::by_glob("*.jpg,*.png|thumb_*", "");
        assert!(masks.matches("cat.PNG", dir, &mut probe));
        assert!(!masks.matches("thumb_cat.png", dir, &mut probe));
        assert!(!masks.matches("cat.gif", dir, &mut probe));
        let re = OpenRule {
            regex: Some("^[a-z]+[0-9]+\\.log$".into()),
            ..OpenRule::default()
        };
        assert!(re.matches("app7.log", dir, &mut probe));
        assert!(!re.matches("APP7.log", dir, &mut probe));
        let place = OpenRule {
            regex: Some("\\.log$".into()),
            directory: Some("^/srv/".into()),
            ..OpenRule::default()
        };
        assert!(place.matches("a.log", dir, &mut probe));
        assert!(!place.matches("a.log", Path::new("/home/x"), &mut probe));
        // nothing so far needed `file`
        assert_eq!(asked.get(), 0);
        let kind = OpenRule {
            kind: Some("^ELF".into()),
            ..OpenRule::default()
        };
        assert!(kind.matches("a.out", dir, &mut probe));
        assert_eq!(asked.get(), 1);
        // a rule that says nothing matches nothing, and a broken regex
        // matches nothing rather than everything
        assert!(!OpenRule::default().matches("x", dir, &mut probe));
        let broken = OpenRule {
            regex: Some("(".into()),
            ..OpenRule::default()
        };
        assert!(!broken.matches("(", dir, &mut probe));
    }

    use super::*;

    #[test]
    fn empty_input_gives_defaults() {
        let config: Config = toml::from_str("").unwrap();
        assert_eq!(config.theme, "mc");
        assert!(config.show_hidden);
        assert!(config.hotlist.is_empty());
    }

    #[test]
    fn round_trip_preserves_keys_and_hotlist() {
        let text = r#"
theme = "dark"
sort_key = "mtime"
sort_reverse = true

[keys]
"ctrl+y" = "swap-panels"
'ctrl+\' = "hotlist"

[[hotlist]]
label = "projects"
path = "/home/user/git"
"#;
        let config: Config = toml::from_str(text).unwrap();
        assert_eq!(config.theme, "dark");
        assert!(config.sort_reverse);
        let (contexts, warnings) = config.key_contexts();
        assert!(warnings.is_empty());
        assert_eq!(contexts.panel["ctrl+y"], "swap-panels");
        assert_eq!(contexts.panel["ctrl+\\"], "hotlist");
        assert_eq!(config.hotlist[0].label, "projects");

        let out = toml::to_string_pretty(&config).unwrap();
        let back: Config = toml::from_str(&out).unwrap();
        assert_eq!(back.keys.len(), 2);
        assert_eq!(back.hotlist.len(), 1);
        assert_eq!(back.sort_key, "mtime");
    }

    #[test]
    fn key_contexts_split_by_table() {
        let text = r#"
[keys]
"ctrl+y" = "swap-panels"

[keys.viewer]
"ctrl+w" = "wrap"

[keys.editor]
"ctrl+q" = "quit"

[keys.bogus]
"x" = "y"
"#;
        let config: Config = toml::from_str(text).unwrap();
        let (contexts, warnings) = config.key_contexts();
        assert_eq!(contexts.panel["ctrl+y"], "swap-panels");
        assert_eq!(contexts.viewer["ctrl+w"], "wrap");
        assert_eq!(contexts.editor["ctrl+q"], "quit");
        assert_eq!(warnings.len(), 1, "the unknown context warns: {warnings:?}");
        assert!(warnings[0].contains("bogus"));
    }

    #[test]
    fn key_contexts_warn_on_odd_values() {
        let config: Config = toml::from_str("[keys]\n'ctrl+y' = 42\n").unwrap();
        let (contexts, warnings) = config.key_contexts();
        assert!(contexts.panel.is_empty());
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn openers_and_commands_round_trip() {
        let text = r#"
[[open]]
match = "*.pdf"
run = "zathura %f &"

[[commands]]
name = "git status"
run = "git status | less"
key = "ctrl+g"

[[commands]]
name = "disk usage"
run = "du -sh %t | less"
"#;
        let config: Config = toml::from_str(text).unwrap();
        assert_eq!(config.open[0].pattern.as_deref(), Some("*.pdf"));
        assert_eq!(config.commands[0].key.as_deref(), Some("ctrl+g"));
        assert_eq!(config.commands[1].key, None);

        let out = toml::to_string_pretty(&config).unwrap();
        let back: Config = toml::from_str(&out).unwrap();
        assert_eq!(back.open.len(), 1);
        assert_eq!(back.commands.len(), 2);
        assert_eq!(back.commands[0].name, "git status");
    }

    #[test]
    fn sort_key_names_round_trip() {
        for key in [
            SortKey::Name,
            SortKey::Ext,
            SortKey::Size,
            SortKey::Mtime,
            SortKey::Atime,
            SortKey::Ctime,
            SortKey::Owner,
            SortKey::Group,
            SortKey::Unsorted,
            SortKey::Version,
            SortKey::Cpu,
        ] {
            assert_eq!(sort_key_from_name(sort_key_name(key)), key);
        }
        assert_eq!(sort_key_from_name("garbage"), SortKey::Name);
    }
}
