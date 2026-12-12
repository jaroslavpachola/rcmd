//! The menu bars: the panels' and the editor's, each entry shaped to
//! the panel it is opened on, and the stepping through them.

use super::*;

/// What an entry of the editor's menu bar does: mostly the actions its
/// keys already run, plus the one the menu owns.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EditMenuAction {
    Key(keymap::EditorAction),
    Options,
    /// The syntax picker.
    Syntax,
    /// The screen list, which is the App's rather than the editor's.
    ScreenList,
}

pub type EditMenuEntry = Option<(&'static str, &'static str, EditMenuAction)>;

/// The editor's menu bar (F9), in mc's four groups. Every entry is
/// something a key already does - the menu is how you find the key.
pub const EDIT_MENUS: &[(&str, &[EditMenuEntry])] = &[
    ("&File", EDIT_FILE_MENU),
    ("&Edit", EDIT_EDIT_MENU),
    ("&Search", EDIT_SEARCH_MENU),
    ("&Options", EDIT_OPTIONS_MENU),
];

const EDIT_FILE_MENU: &[EditMenuEntry] = &[
    Some(("&Save", "F2", EditMenuAction::Key(EA::Save))),
    Some(("Save &as...", "F12", EditMenuAction::Key(EA::SaveAs))),
    None,
    Some(("Screen &list...", "M-`", EditMenuAction::ScreenList)),
    Some(("&Quit", "F10", EditMenuAction::Key(EA::Quit))),
];

const EDIT_EDIT_MENU: &[EditMenuEntry] = &[
    Some(("&Undo", "C-z", EditMenuAction::Key(EA::Undo))),
    Some(("&Redo", "C-y", EditMenuAction::Key(EA::Redo))),
    None,
    Some(("&Copy", "C-c", EditMenuAction::Key(EA::Copy))),
    Some(("Cu&t", "C-x", EditMenuAction::Key(EA::Cut))),
    Some(("&Paste", "C-v", EditMenuAction::Key(EA::Paste))),
    None,
    Some(("&Mark", "F3", EditMenuAction::Key(EA::Mark))),
    Some(("Select &all", "C-a", EditMenuAction::Key(EA::SelectAll))),
    Some(("&Delete line", "F8", EditMenuAction::Key(EA::DeleteLine))),
    Some(("Copy &block", "F5", EditMenuAction::Key(EA::BlockCopy))),
    Some(("Mo&ve block", "F6", EditMenuAction::Key(EA::BlockMove))),
];

const EDIT_SEARCH_MENU: &[EditMenuEntry] = &[
    Some(("&Search", "F7", EditMenuAction::Key(EA::Search))),
    Some(("Search &next", "S-F7", EditMenuAction::Key(EA::SearchNext))),
    Some(("&Replace", "F4", EditMenuAction::Key(EA::Replace))),
    None,
    Some(("&Go to line", "M-l", EditMenuAction::Key(EA::Goto))),
    Some((
        "Matching &bracket",
        "M-b",
        EditMenuAction::Key(EA::MatchBracket),
    )),
    Some(("Complete &word", "M-Tab", EditMenuAction::Key(EA::Complete))),
    Some((
        "&Toggle bookmark",
        "M-k",
        EditMenuAction::Key(EA::BookmarkToggle),
    )),
    Some((
        "Next book&mark",
        "M-j",
        EditMenuAction::Key(EA::BookmarkNext),
    )),
    Some((
        "Pre&vious bookmark",
        "M-i",
        EditMenuAction::Key(EA::BookmarkPrev),
    )),
    Some((
        "&Clear bookmarks",
        "M-o",
        EditMenuAction::Key(EA::BookmarkClear),
    )),
];

const EDIT_OPTIONS_MENU: &[EditMenuEntry] = &[
    Some(("&General...", "", EditMenuAction::Options)),
    Some(("Soft &wrap", "M-w", EditMenuAction::Key(EA::ToggleWrap))),
    Some((
        "Line &numbers",
        "M-n",
        EditMenuAction::Key(EA::ToggleLineNumbers),
    )),
    Some(("S&yntax...", "", EditMenuAction::Syntax)),
    Some(("Cod&epage...", "M-e", EditMenuAction::Key(EA::Charset))),
];

/// None = separator line. `&` in a label marks its hotkey letter,
/// MC-style: highlighted in the dropdown, pressing it runs the entry.
pub type MenuEntry = Option<(&'static str, &'static str, Action)>;

/// One menu bar: titles and their entries, whatever the entries do.
pub type MenuBar<'a, A> = &'a [(&'a str, &'a [Option<(&'static str, &'static str, A)>])];

/// Which bar a front end drawing its own menu bar should show - see
/// [`App::menu_bar_for`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuBarFor {
    /// [`MENUS`], the panels' bar.
    Panels,
    /// [`EDIT_MENUS`], the editor's own bar, while an editor is on top.
    Editor,
}

/// MC's menu bar: the two panel menus bracket the global ones. Left and
/// Right act on their own panel whichever one has the focus, which is
/// why their entries carry no side - [`App::menu_side`] reads it off
/// the menu that is open. (With a horizontal split they are still Left
/// and Right, as in mc, and mean top and bottom.)
pub const MENUS: &[(&str, &[MenuEntry])] = &[
    ("&Left", PANEL_MENU),
    (
        "&File",
        &[
            Some(("&View", "F3", Action::View)),
            Some(("Filtered vie&w...", "M-!", Action::FilteredView)),
            Some(("&Edit", "F4", Action::Edit)),
            Some(("&Copy...", "F5", Action::Copy)),
            Some(("&Move/rename...", "F6", Action::Move)),
            Some(("&Bulk rename (editor)...", "", Action::BulkRename)),
            Some(("&Pack into archive...", "M-F5", Action::Pack)),
            Some(("Extract to the other panel", "M-F6", Action::Extract)),
            Some(("Undo &last move", "C-x u", Action::Undo)),
            Some(("Ma&ke directory...", "F7", Action::Mkdir)),
            Some(("&Delete (trash)", "F8", Action::Delete)),
            Some(("Delete perma&nently", "S-F8", Action::DeletePerm)),
            // no letters left in either label that some entry above or
            // a menu title has not already taken
            Some(("Wipe (overwrite, then delete)", "M-Del", Action::Wipe)),
            Some(("Appl&y a command to each...", "C-g", Action::Apply)),
            Some(("Checksum file (sha256)...", "", Action::Checksum)),
            Some(("Check the checksum file", "", Action::VerifyChecksum)),
            None,
            Some(("Recent files (viewed, edited)", "", Action::FileHistory)),
            None,
            Some(("&Select group...", "+", Action::SelectGroup)),
            Some(("&Unselect group...", "-", Action::UnselectGroup)),
            Some(("&Invert selection", "*", Action::InvertSelection)),
            None,
            Some(("Directory si&ze", "C-spc", Action::DirSize)),
            Some(("Size every directory", "C-x spc", Action::DirSizeAll)),
            Some(("Disk usage mode", "", Action::DiskUsage)),
            None,
            Some(("&Quit", "F10", Action::Quit)),
        ],
    ),
    (
        "&Command",
        &[
            Some(("&Help", "F1", Action::Help)),
            Some(("&User menu...", "F2", Action::UserMenu)),
            Some(("&Quick search", "C-s", Action::QuickSearch)),
            Some(("Directory ho&tlist...", "C-\\", Action::Hotlist)),
            Some(("Directory tr&ee...", "", Action::DirTree)),
            Some(("&Find file...", "M-F7", Action::FindFile)),
            Some(("Find duplicates", "", Action::FindDuplicates)),
            Some(("Fuzzy find by &path...", "M-/", Action::FuzzyFind)),
            Some(("&Compare directories", "C-x d", Action::CompareDirs)),
            Some(("Synchroni&ze directories...", "", Action::Sync)),
            Some(("Compare fi&les", "", Action::CompareFiles)),
            Some(("Diff against HEAD", "", Action::DiffHead)),
            Some(("Git: stage", "", Action::GitStage)),
            Some(("Git: unstage", "", Action::GitUnstage)),
            Some(("Git: switch branch...", "", Action::GitBranch)),
            Some(("Command palette...", "M-x", Action::Palette)),
            Some(("Connections...", "", Action::Connections)),
            Some(("&Open shell", "C-o", Action::Shell)),
            Some(("S&wap panels", "C-u", Action::SwapPanels)),
            Some(("Toggle hidde&n files", "M-.", Action::ToggleHidden)),
            None,
            Some(("Other panel: &same dir", "M-i", Action::OtherSameDir)),
            Some(("Other panel: this &dir", "M-o", Action::OtherOpenDir)),
            None,
            Some(("&Jobs...", "C-x j", Action::Jobs)),
            Some(("Acti&ve VFS list...", "C-x a", Action::VfsList)),
            Some(("Tr&ash (trash://)", "", Action::Trash)),
            Some(("Processes (proc://)", "", Action::Processes)),
            Some(("Disks (disks://)", "", Action::Disks)),
            Some(("Command histor&y...", "M-h", Action::HistoryList)),
            Some(("Directory histo&ry...", "M-H", Action::DirHistory)),
            // mc has three of these - extension file, menu file,
            // highlighting file. rcmd has one file, so it has one entry.
            // The `g`: `f` is spent on Find file, and a second entry
            // with the same letter is one nobody can reach.
            Some(("Edit confi&g file", "", Action::EditConfig)),
            // not "&list": Compare fi&les already spends the l, and a
            // second entry with the same letter is one nobody can reach
            Some(("Screen l&ist...", "M-`", Action::ScreenList)),
        ],
    ),
    (
        "&Options",
        &[
            Some(("&Panel options...", "", Action::Options)),
            Some(("&Appearance...", "", Action::Appearance)),
            Some(("&Learn keys...", "", Action::LearnKeys)),
        ],
    ),
    ("&Right", PANEL_MENU),
];

/// Index of the panel menus in [`MENUS`] - the two that act on a named
/// side rather than on the focused panel.
pub const LEFT_MENU: usize = 0;

pub const RIGHT_MENU: usize = 4;

/// The menus as they are now: an entry that means nothing on the panel
/// it would act on is left out - Sort by CPU where there are no
/// processes, the file sorts and Group by kind of file on the disks - and
/// the separators it leaves doubled go with it. The palette keeps the
/// whole list; the menus are what is worth choosing here.
pub type Menus = Vec<(&'static str, Vec<MenuEntry>)>;

/// A borrowed view of [`Menus`], for what takes a [`MenuBar`].
pub fn menu_bar(menus: &Menus) -> Vec<(&'static str, &[MenuEntry])> {
    menus
        .iter()
        .map(|(title, e)| (*title, e.as_slice()))
        .collect()
}

/// Whether `action` means anything on `panel`; `repo` is whether the
/// panel is in a git work tree.
fn applies(action: &Action, panel: &Panel, repo: bool) -> bool {
    let (processes, disks) = (panel.is_processes(), panel.is_disks());
    let trash = panel.remote.as_deref() == Some(rcmd_core::trashcan::PREFIX);
    // rcmd's own lists do what they do and no more: a disk is looked
    // at, a process looked at and ended, the trash looked at, copied
    // out, put back and emptied. The rest of the File menu would only
    // answer "not here"
    let own_list = processes || disks || trash;
    if own_list {
        let kept = match action {
            Action::View | Action::FileHistory | Action::Quit => true,
            // the trash's F8 deletes for good already: one entry
            Action::DeletePerm => processes,
            Action::Delete
            | Action::SelectGroup
            | Action::UnselectGroup
            | Action::InvertSelection => !disks,
            Action::Copy | Action::Move => trash,
            Action::FilteredView
            | Action::Edit
            | Action::BulkRename
            | Action::Pack
            | Action::Extract
            | Action::Undo
            | Action::Mkdir
            | Action::Wipe
            | Action::Apply
            | Action::Checksum
            | Action::VerifyChecksum
            | Action::DirSize
            | Action::DirSizeAll
            | Action::DiskUsage => false,
            _ => true,
        };
        if !kept {
            return false;
        }
    }
    match action {
        // git works on a work tree, and says so everywhere else
        Action::DiffHead | Action::GitStage | Action::GitUnstage | Action::GitBranch => repo,
        // only a process has a share of a CPU
        Action::Sort(SortKey::Cpu) => processes,
        // a process has a name, a user, a size and a start; a disk a
        // name and a size. Nothing else there sorts
        Action::Sort(
            SortKey::Ext | SortKey::Atime | SortKey::Ctime | SortKey::Group | SortKey::Version,
        ) => !processes && !disks,
        Action::Sort(SortKey::Mtime | SortKey::Owner) => !disks,
        // no directories to mix in, no kinds of file, no tree
        Action::SortMix | Action::EditSortGroups | Action::Listing(ListMode::Tree) => {
            !processes && !disks
        }
        _ => true,
    }
}

/// What an entry is called on `panel`: F8 on a process ends it, and
/// F6 in the trash puts a thing back - "Delete (trash)" and
/// "Move/rename" would say something else. Hotkeys are left off: the
/// letters are the file entries'.
fn relabel(entry: MenuEntry, panel: &Panel) -> MenuEntry {
    let (label, key, action) = entry?;
    let trash = panel.remote.as_deref() == Some(rcmd_core::trashcan::PREFIX);
    let label = match (action, panel.is_processes(), trash) {
        (Action::Delete, true, _) => "End process (SIGTERM)",
        (Action::DeletePerm, true, _) => "Kill process (SIGKILL)",
        (Action::Delete, _, true) => "Delete for good",
        (Action::Move, _, true) => "Put back where it came from",
        (Action::Copy, _, true) => "Copy out...",
        _ => label,
    };
    Some((label, key, action))
}

fn contextual(entries: &[MenuEntry], panel: &Panel, repo: bool) -> Vec<MenuEntry> {
    let mut out: Vec<MenuEntry> = Vec::with_capacity(entries.len());
    for entry in entries.iter().map(|e| relabel(*e, panel)) {
        match entry {
            Some((_, _, action)) if !applies(&action, panel, repo) => {}
            // a separator only between two entries
            None if out.last().is_none_or(Option::is_none) => {}
            _ => out.push(entry),
        }
    }
    if out.last().is_some_and(Option::is_none) {
        out.pop();
    }
    out
}

impl App {
    /// The menu F9 drops on the panels' bar: the focused panel's own,
    /// as mc's does - Right after a Tab, so `F9 z` sorts the panel you
    /// are in, where it used to drop Left whichever had the focus.
    pub fn f9_menu(&self) -> usize {
        match self.active {
            Side::Left => LEFT_MENU,
            Side::Right => RIGHT_MENU,
        }
    }

    /// [`MENUS`] shaped to the panels: Left and Right to their own,
    /// the rest to the one with the focus.
    pub fn menus(&self) -> Menus {
        let repo: [bool; 2] = self
            .panels
            .each_ref()
            .map(|p| p.is_local() && p.archive.is_none() && git::in_work_tree(&p.local_cwd()));
        MENUS
            .iter()
            .enumerate()
            .map(|(i, (title, entries))| {
                let side = match i {
                    LEFT_MENU => Side::Left,
                    RIGHT_MENU => Side::Right,
                    _ => self.active,
                };
                (*title, contextual(entries, &self.panels[side], repo[side]))
            })
            .collect()
    }
}

/// The Left and Right menus have identical entries: mc's per-panel
/// commands, in mc's order. Which panel they land on comes from which
/// menu is open. No entry here may take `f`, `c`, `o` or `r`: an entry
/// letter beats a menu title, so those would strand File, Command,
/// Options and Right - and `F9 o p` for the options form is documented.
const PANEL_MENU: &[MenuEntry] = &[
    Some(("&Brief listing", "", Action::Listing(ListMode::Brief))),
    Some(("F&ull listing", "", Action::Listing(ListMode::Full))),
    Some(("&Long listing", "", Action::Listing(ListMode::Long))),
    Some(("User &defined", "", Action::Listing(ListMode::User))),
    Some(("&Tree", "", Action::Listing(ListMode::Tree))),
    None,
    Some(("&Quick view", "C-x q", Action::QuickView)),
    Some(("&Info panel", "C-x i", Action::InfoView)),
    None,
    Some(("Sort by &name", "M-n", Action::Sort(SortKey::Name))),
    Some(("Sort by &extension", "", Action::Sort(SortKey::Ext))),
    Some(("Sort by si&ze", "", Action::Sort(SortKey::Size))),
    Some(("Sort by &modify time", "", Action::Sort(SortKey::Mtime))),
    Some(("Sort by &access time", "", Action::Sort(SortKey::Atime))),
    Some(("Sort by c&hange time", "", Action::Sort(SortKey::Ctime))),
    Some(("Sort by o&wner", "", Action::Sort(SortKey::Owner))),
    // no letter for group: the ones in the word are the menu titles' or
    // already spoken for above, and shadowing Right to save an arrow
    // key would be a bad trade
    Some(("Sort by Unix group", "", Action::Sort(SortKey::Group))),
    // no letter either: every one in "version" is spoken for
    Some((
        "Sort by version (2 < 10)",
        "",
        Action::Sort(SortKey::Version),
    )),
    // no letter: u is the full listing's, and every other letter in
    // the label is spoken for by an entry above or a menu title
    Some(("Unsorted (as listed)", "", Action::Sort(SortKey::Unsorted))),
    // a process's share of a CPU: only proc:// has one
    Some(("Sort by CPU", "", Action::Sort(SortKey::Cpu))),
    Some(("Re&verse sort", "", Action::SortReverse)),
    Some(("Mi&x directories and files", "", Action::SortMix)),
    Some(("Case sensitive sort", "", Action::SortCase)),
    // no letter: every one in the label is spoken for above
    // the switch is in the dialog: one entry, not two that open it
    Some(("Group by kind of file...", "", Action::EditSortGroups)),
    None,
    // "Filter" cannot take a letter of its own here: f, i, l, t, e and
    // r are all spoken for by an entry above or by a menu title, and a
    // panel-menu entry that shadows File, Command, Options or Right
    // would make that menu unreachable by letter
    Some(("&Glob filter...", "C-f", Action::Filter)),
    Some(("Filter sets...", "C-x f", Action::Filters)),
    Some(("&Panelize command...", "", Action::Panelize)),
    Some(("Re&scan", "C-r", Action::Reload)),
    Some(("Remote lin&k...", "", Action::SftpLink)),
];

/// The character after `&` in a menu label - its hotkey, lowercased.
pub fn menu_hotkey(label: &str) -> Option<char> {
    let mut chars = label.chars();
    while let Some(c) = chars.next() {
        if c == '&' {
            return chars.next().map(|c| c.to_ascii_lowercase());
        }
    }
    None
}

/// Label split at the `&` marker: (before, hotkey letter, after).
pub fn menu_label(label: &str) -> (&str, Option<char>, &str) {
    match label.split_once('&') {
        Some((pre, rest)) => {
            let mut chars = rest.chars();
            let hot = chars.next();
            (pre, hot, chars.as_str())
        }
        None => (label, None, ""),
    }
}

pub struct MenuState {
    pub menu: usize,
    pub item: usize,
}

pub(super) fn first_edit_item(entries: &[EditMenuEntry]) -> usize {
    entries.iter().position(Option::is_some).unwrap_or(0)
}

pub(super) fn edit_menu_step(entries: &[EditMenuEntry], current: usize, delta: isize) -> usize {
    let len = entries.len() as isize;
    let mut i = current as isize;
    loop {
        i += delta;
        if i < 0 {
            i = len - 1;
        } else if i >= len {
            i = 0;
        }
        if entries[i as usize].is_some() || i == current as isize {
            return i as usize;
        }
    }
}

pub(super) fn first_menu_item(entries: &[MenuEntry]) -> usize {
    entries.iter().position(Option::is_some).unwrap_or(0)
}

pub(super) fn menu_step(entries: &[MenuEntry], current: usize, delta: isize) -> usize {
    let len = entries.len() as isize;
    let mut i = current as isize;
    loop {
        i += delta;
        if i < 0 {
            i = len - 1;
        } else if i >= len {
            i = 0;
        }
        if entries[i as usize].is_some() {
            return i as usize;
        }
        if i as usize == current {
            return current;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Left and Right menus hold what means something on their own
    /// panel, and no separator is left doubled or at an end.
    #[test]
    fn a_panel_menu_is_shaped_to_its_panel() {
        let mut panel = Panel::new(std::env::temp_dir()).unwrap();
        let has = |entries: &[MenuEntry], key: SortKey| {
            entries
                .iter()
                .flatten()
                .any(|(_, _, a)| matches!(a, Action::Sort(k) if *k == key))
        };
        let tidy = |entries: &[MenuEntry]| {
            entries.first().is_some_and(Option::is_some)
                && entries.last().is_some_and(Option::is_some)
                && !entries.windows(2).any(|w| w[0].is_none() && w[1].is_none())
        };
        let files = contextual(PANEL_MENU, &panel, false);
        assert!(!has(&files, SortKey::Cpu), "no processes, no CPU");
        assert!(has(&files, SortKey::Ext) && has(&files, SortKey::Group));
        assert!(tidy(&files));
        panel.remote = Some(rcmd_core::procs::PREFIX.into());
        let processes = contextual(PANEL_MENU, &panel, false);
        assert!(has(&processes, SortKey::Cpu) && has(&processes, SortKey::Owner));
        assert!(!has(&processes, SortKey::Ext));
        assert!(tidy(&processes));
        panel.remote = Some(rcmd_core::disks::PREFIX.into());
        let disks = contextual(PANEL_MENU, &panel, false);
        assert!(has(&disks, SortKey::Size) && has(&disks, SortKey::Name));
        assert!(!has(&disks, SortKey::Cpu) && !has(&disks, SortKey::Mtime));
        assert!(
            !disks
                .iter()
                .flatten()
                .any(|(_, _, a)| matches!(a, Action::EditSortGroups))
        );
        assert!(tidy(&disks));

        // the File menu: a disk is only looked at, a process looked at
        // and ended, the trash looked at, copied out and emptied
        let file_menu = MENUS[1].1;
        let offers = |entries: &[MenuEntry], wanted: fn(&Action) -> bool| {
            entries.iter().flatten().any(|(_, _, a)| wanted(a))
        };
        let on_disks = contextual(file_menu, &panel, false);
        assert!(offers(&on_disks, |a| matches!(a, Action::View)));
        assert!(!offers(&on_disks, |a| matches!(
            a,
            Action::Copy | Action::Delete | Action::Mkdir
        )));
        assert!(tidy(&on_disks));
        panel.remote = Some(rcmd_core::procs::PREFIX.into());
        let on_processes = contextual(file_menu, &panel, false);
        assert!(offers(&on_processes, |a| matches!(a, Action::Delete)));
        assert!(!offers(&on_processes, |a| matches!(
            a,
            Action::Copy | Action::Edit
        )));
        panel.remote = Some(rcmd_core::trashcan::PREFIX.into());
        let in_trash = contextual(file_menu, &panel, false);
        assert!(offers(&in_trash, |a| matches!(
            a,
            Action::Copy | Action::Move
        )));
        assert!(!offers(&in_trash, |a| matches!(
            a,
            Action::Mkdir | Action::Pack
        )));
        panel.remote = None;
        assert!(offers(&contextual(file_menu, &panel, false), |a| matches!(
            a,
            Action::Mkdir
        )));

        // git's entries only in a work tree
        let command_menu = MENUS[2].1;
        let git = |a: &Action| matches!(a, Action::GitStage | Action::DiffHead);
        assert!(!offers(&contextual(command_menu, &panel, false), git));
        assert!(offers(&contextual(command_menu, &panel, true), git));
    }
}
