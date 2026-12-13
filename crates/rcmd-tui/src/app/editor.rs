use super::*;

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

/// The editor's note for a file whose bytes did not all decode: what the
/// U+FFFD marks are, that F2 will not write them over the file, and how
/// to read it right.
const NOT_DECODED: &str =
    " \u{FFFD} = bytes that did not decode; F2 will not save over them - M-e picks the codepage ";

impl App {
    /// The editor on top, if the screen on top is one.
    pub fn editor(&self) -> Option<&EditorState> {
        match self.screens.get(self.current?) {
            Some(Screen::Editor(st)) => Some(st),
            _ => None,
        }
    }

    pub fn editor_mut(&mut self) -> Option<&mut EditorState> {
        match self.screens.get_mut(self.current?) {
            Some(Screen::Editor(st)) => Some(st),
            _ => None,
        }
    }

    pub(super) fn open_editor(&mut self) {
        let panel = &self.panels[self.active];
        let Some(entry) = panel.selected() else {
            return;
        };
        if entry.is_dir() {
            self.status = Some(" cannot edit a directory ".into());
            return;
        }
        // mc's rule: only a regular file is text to edit; a FIFO would
        // hold the editor until a writer came, a device is not text
        if let Some(kind) = entry.extra.special {
            self.status = Some(format!(" cannot edit a {} ", kind.describe()));
            return;
        }
        let external = self.config.editor == "external";
        let editor = std::env::var("VISUAL")
            .or_else(|_| std::env::var("EDITOR"))
            .unwrap_or_else(|_| "vi".to_string());
        if panel.is_local() {
            let path = panel.local_cwd().join(&entry.name);
            self.note_file(&path);
        }
        let panel = &self.panels[self.active];
        let Some(entry) = panel.selected() else {
            return;
        };
        if panel.is_remote() {
            // edit a scratch copy; upload it back if the editor saved
            let name = entry.name.clone();
            let remote_path = panel.cwd.join(&name);
            let title = format!(
                "{}{}",
                panel.remote.clone().unwrap_or_default(),
                remote_path.display()
            );
            let fetched =
                crate::scratch::create(&name.to_string_lossy()).and_then(|(mut out, temp)| {
                    let copied = panel
                        .fs
                        .open_read(&remote_path)
                        .and_then(|mut reader| std::io::copy(&mut reader, &mut out));
                    match copied {
                        Ok(_) => Ok(temp),
                        Err(err) => {
                            let _ = std::fs::remove_file(&temp);
                            Err(err)
                        }
                    }
                });
            let temp = match fetched {
                Ok(temp) => temp,
                Err(err) => {
                    self.status = Some(format!(" edit: {err} "));
                    return;
                }
            };
            let hook = RemoteEdit {
                fs: panel.fs.clone(),
                remote_path,
                mtime_before: std::fs::metadata(&temp).and_then(|m| m.modified()).ok(),
                temp: temp.clone(),
            };
            if external {
                // an editor outside rcmd has no screen to hang the
                // upload on, so the App holds it until the child exits
                self.remote_edit = Some(hook);
                self.pending_exec = Some(Exec::Quiet(format!(
                    "{editor} {}",
                    shell_quote(&temp.to_string_lossy())
                )));
            } else if !self.open_internal_editor_with(
                &temp,
                title,
                Some(EditFollowUp::Remote(hook)),
            ) {
                let _ = std::fs::remove_file(&temp);
            }
            return;
        }
        if !panel.is_local() {
            self.status = Some(" cannot edit inside an archive ".into());
            return;
        }
        let path = panel.cwd.join(&entry.name);
        if external {
            self.pending_exec = Some(Exec::Quiet(format!(
                "{editor} {}",
                shell_quote(&path.to_string_lossy())
            )));
        } else {
            let title = path.display().to_string();
            self.open_internal_editor(&path, title);
        }
    }

    pub(super) fn open_internal_editor(&mut self, path: &Path, title: String) -> bool {
        self.open_internal_editor_with(path, title, None)
    }

    /// ...and with whatever closing it has to trigger: an upload back
    /// to a server, or a bulk rename to diff.
    pub(super) fn open_internal_editor_with(
        &mut self,
        path: &Path,
        title: String,
        follow_up: Option<EditFollowUp>,
    ) -> bool {
        match rcmd_edit::Editor::open(path) {
            Ok(mut ed) => {
                let len = std::fs::metadata(path)
                    .map(|m| m.len() as usize)
                    .unwrap_or(0);
                ed.prefs = crate::editorconfig::for_file(&ed, self.config.edit_prefs());
                // back where it was left, for a file of the user's own
                // (a scratch copy or a rename buffer has no past)
                if follow_up.is_none()
                    && let Some((line, col)) = state::position_of(path)
                {
                    let line = line.min(ed.line_count().saturating_sub(1));
                    let col = col.min(ed.line_len(line));
                    ed.goto(rcmd_edit::Pos { line, col }, false);
                }
                let hl = rcmd_edit::Highlighter::new(path, len);
                // the syntax set is built on first use, so a broken
                // user syntax file is only knowable once something has
                // asked to be highlighted
                let note = match ed.lossy {
                    true => Some(NOT_DECODED.to_string()),
                    false => rcmd_edit::user_syntax_warning().map(|w| format!(" {w} ")),
                };
                self.open_screen(Screen::Editor(Box::new(EditorState {
                    marks: Default::default(),
                    hl,
                    ed,
                    title,
                    top: 0,
                    top_seg: 0,
                    left: 0,
                    wrap: false,
                    rows: 1,
                    cols: 1,
                    search: ViewSearch::default(),
                    prompt: None,
                    note,
                    wrap_column: self.config.edit_wrap_column as usize,
                    menu: None,
                    follow_up,
                    bookmarks: Vec::new(),
                    line_numbers: self.config.edit_line_numbers,
                    gutter: 0,
                })));
                true
            }
            Err(err) => {
                self.status = Some(format!(" edit: {err} "));
                false
            }
        }
    }

    /// The editors whose work is not where it belongs yet: buffers with
    /// unsaved changes, and remote files saved to their scratch copy
    /// that only go up when the editor closes.
    pub(super) fn unfinished_edits(&self) -> (usize, usize) {
        let mut unsaved = 0;
        let mut not_uploaded = 0;
        for screen in &self.screens {
            if let Screen::Editor(st) = screen {
                if st.ed.modified() {
                    unsaved += 1;
                } else if let Some(EditFollowUp::Remote(edit)) = &st.follow_up
                    && edit.changed()
                {
                    not_uploaded += 1;
                }
            }
        }
        (unsaved, not_uploaded)
    }

    pub(super) fn close_editor(&mut self) {
        let follow_up = match self.take_current_screen() {
            Some(Screen::Editor(st)) => {
                if st.follow_up.is_none() && st.ed.path.exists() {
                    let at = st.ed.cursor;
                    let _ = state::remember_position(&st.ed.path, at.line, at.col);
                }
                st.follow_up
            }
            _ => None,
        };
        match follow_up {
            Some(EditFollowUp::Remote(edit)) => self.upload_remote_edit(edit),
            Some(EditFollowUp::Bulk(bulk)) => self.finish_bulk_rename(bulk),
            None => {}
        }
        for panel in &mut self.panels {
            let _ = panel.refresh();
        }
        self.git_refresh();
    }

    /// Bulk rename: marked names (or the cursor entry) become a
    /// numbered buffer in the built-in editor; closing it turns the
    /// diff into a previewed batch of renames and deletes.
    pub(super) fn open_bulk_rename(&mut self) {
        if !self.require_local() {
            return;
        }
        let panel = &self.panels[self.active];
        let names = panel.target_names();
        if names.is_empty() {
            self.status = Some(" nothing selected ".into());
            return;
        }
        let dir = panel.cwd.clone();
        let buffer = rcmd_core::rename::buffer_for(&names);
        let written = crate::scratch::create("rename").and_then(|(mut out, temp)| {
            std::io::Write::write_all(&mut out, buffer.as_bytes()).map(|()| temp)
        });
        let temp = match written {
            Ok(temp) => temp,
            Err(err) => {
                self.status = Some(format!(" bulk rename: {err} "));
                return;
            }
        };
        // always the built-in editor - the diff must be processed when
        // the session ends inside rcmd, $EDITOR can't signal that
        let title = format!(
            "bulk rename: {} name(s) - edit, save, close (keep the numbers)",
            names.len()
        );
        let bulk = BulkRename {
            dir,
            names,
            temp: temp.clone(),
        };
        if !self.open_internal_editor_with(&temp, title, Some(EditFollowUp::Bulk(bulk))) {
            let _ = std::fs::remove_file(&temp);
        }
    }

    /// After the bulk-rename editor closes: diff the saved buffer and
    /// hand the outcome to the preview dialog. An unsaved session left
    /// the temp file untouched, which diffs to "no changes".
    fn finish_bulk_rename(&mut self, bulk: BulkRename) {
        let text = std::fs::read_to_string(&bulk.temp).unwrap_or_default();
        let _ = std::fs::remove_file(&bulk.temp);
        match rcmd_core::rename::parse(&text, &bulk.names) {
            Err(err) => self.status = Some(format!(" bulk rename: {err} - nothing done ")),
            Ok(plan) if plan.is_empty() => self.status = Some(" bulk rename: no changes ".into()),
            Ok(plan) => {
                self.dialog = Some(Dialog::RenamePreview(RenamePreview {
                    dir: bulk.dir,
                    renames: plan.renames,
                    deletes: plan.deletes,
                    yes: false,
                }));
            }
        }
    }

    /// Yes on the preview: two-phase renames now, deletes (to trash)
    /// through the ordinary job engine.
    pub(super) fn apply_bulk_rename(&mut self, preview: RenamePreview) {
        if !preview.renames.is_empty() {
            match rcmd_core::rename::apply(&preview.dir, &preview.renames) {
                Ok(()) => {
                    self.status = Some(format!(" renamed {} item(s) ", preview.renames.len()));
                    // a batch that succeeded was final before; C-x u
                    // puts it back as a batch, swaps and all
                    self.push_undo(UndoStep::Renamed {
                        dir: preview.dir.clone(),
                        renames: preview
                            .renames
                            .iter()
                            .map(|(old, new)| (old.clone(), OsString::from(new)))
                            .collect(),
                    });
                }
                Err(err) => self.status = Some(format!(" bulk rename: {err} ")),
            }
        }
        for panel in &mut self.panels {
            let _ = panel.refresh();
        }
        self.git_refresh();
        if !preview.deletes.is_empty() {
            let paths = preview
                .deletes
                .iter()
                .map(|name| preview.dir.join(name))
                .collect();
            self.start_delete(paths, false);
        }
    }

    /// Save (used by F2 and the quit confirm); returns success.
    fn editor_save(&mut self) -> bool {
        let Some(st) = self.editor_mut() else {
            return false;
        };
        // someone else wrote the file since it was read: ask before this
        // save throws their change away
        if st.ed.changed_on_disk() {
            st.prompt = Some(EditPrompt::Clobber { button: 1 });
            return false;
        }
        match st.ed.save() {
            Ok(()) => {
                st.note = Some(" saved ".into());
                true
            }
            Err(err) => {
                st.note = Some(format!(" save failed: {err} "));
                false
            }
        }
    }

    fn editor_quit(&mut self) {
        let Some(st) = self.editor_mut() else {
            return;
        };
        if st.ed.modified() {
            st.prompt = Some(EditPrompt::ConfirmQuit { button: 0 });
        } else {
            self.close_editor();
        }
    }

    /// Search from just after `from`; select the match so it is visible.
    /// Search with the dialog's answers: forward from just past the
    /// cursor, or backwards from the start of what is selected - which
    /// is the last hit, so "next" never finds the same one twice.
    pub(super) fn editor_search(&mut self, is_next: bool) {
        let Some(st) = self.editor_mut() else {
            return;
        };
        let re = match st.search.to_regex() {
            Ok(re) => re,
            Err(err) => {
                st.note = Some(format!(" {} ", err.lines().last().unwrap_or("bad pattern")));
                return;
            }
        };
        let found = if st.search.backwards {
            let from = st
                .ed
                .sel_range()
                .map_or(st.ed.cursor, |(a, _)| st.ed.pos_at(a));
            st.ed.find_back(from, &re)
        } else {
            let from = if is_next {
                next_pos(&st.ed)
            } else {
                st.ed.cursor
            };
            st.ed.find_from(from, &re)
        };
        match found {
            Some(m) => select_match(&mut st.ed, m),
            None => st.note = Some(" not found ".into()),
        }
        self.ensure_editor_visible();
    }

    /// A key in the editor, with the bookmarks kept pointing at the
    /// lines they were put on: text inserted or removed above one moves
    /// it, and nothing else does.
    pub(super) fn on_editor_key(&mut self, key: KeyEvent) {
        let before = self
            .editor()
            .map(|st| (st.ed.line_count(), st.ed.cursor.line));
        // on config.toml: when it was last written, to see a save
        let config = self.files.config.clone();
        let on_config = self
            .editor()
            .is_some_and(|st| Some(&st.ed.path) == config.as_ref());
        let written = || config.as_ref()?.metadata().ok()?.modified().ok();
        let before_key = on_config.then(written).flatten();
        self.on_editor_key_inner(key);
        if on_config && written() != before_key {
            self.reload_after_save();
        }
        if let (Some((lines, at)), Some(st)) = (before, self.editor_mut())
            && st.ed.line_count() != lines
        {
            let now = st.ed.line_count();
            let delta = now as isize - lines as isize;
            let edit_at = at.min(st.ed.cursor.line);
            for mark in st.bookmarks.iter_mut() {
                if *mark > edit_at {
                    *mark = mark.saturating_add_signed(delta).min(now.saturating_sub(1));
                }
            }
            st.bookmarks.dedup();
        }
    }

    fn on_editor_key_inner(&mut self, key: KeyEvent) {
        // looked up before the borrow below, which is the whole App
        let bound = self.editor_keys.get(&(key.code, key.modifiers)).copied();
        if self.editor().is_some_and(|st| st.menu.is_some()) {
            self.editor_menu_key(key);
            return;
        }
        if self.editor().is_some_and(|st| st.prompt.is_some()) {
            self.on_editor_prompt_key(key);
            self.ensure_editor_visible();
            return;
        }
        let Some(st) = self.editor_mut() else {
            return;
        };
        st.note = None;
        let mods = key.modifiers;
        let ctrl = mods.contains(KeyModifiers::CONTROL);
        let alt = mods.contains(KeyModifiers::ALT);
        let select = mods.contains(KeyModifiers::SHIFT);
        let page = st.rows.saturating_sub(1).max(1) as isize;
        // for highlight invalidation: lowest line this key might touch
        let lo = st
            .ed
            .sel_line_range()
            .map(|(a, _)| a)
            .unwrap_or(usize::MAX)
            .min(st.ed.cursor.line);
        let mut edited = true; // most arms below edit; movement resets it
        // action keys first (rebindable via [keys.editor]); Shift is
        // part of the lookup so Shift+F7 can differ from F7
        if let Some(action) = bound {
            self.editor_action(action);
            return;
        }
        match key.code {
            KeyCode::Left if ctrl => {
                st.ed.move_word(false, select);
                edited = false;
            }
            KeyCode::Right if ctrl => {
                st.ed.move_word(true, select);
                edited = false;
            }
            KeyCode::Left => {
                st.ed.move_left(select);
                edited = false;
            }
            KeyCode::Right => {
                st.ed.move_right(select);
                edited = false;
            }
            KeyCode::Up => {
                st.ed.move_vert(-1, select);
                edited = false;
            }
            KeyCode::Down => {
                st.ed.move_vert(1, select);
                edited = false;
            }
            KeyCode::PageUp => {
                st.ed.move_vert(-page, select);
                edited = false;
            }
            KeyCode::PageDown => {
                st.ed.move_vert(page, select);
                edited = false;
            }
            KeyCode::Home if ctrl => {
                st.ed.move_top(select);
                edited = false;
            }
            KeyCode::End if ctrl => {
                st.ed.move_bottom(select);
                edited = false;
            }
            KeyCode::Home => {
                st.ed.move_home(select);
                edited = false;
            }
            KeyCode::End => {
                st.ed.move_end(select);
                edited = false;
            }
            KeyCode::Enter => st.ed.newline(),
            KeyCode::Tab => st.ed.insert_tab(),
            KeyCode::BackTab => st.ed.unindent(),
            KeyCode::Backspace => st.ed.backspace(),
            KeyCode::Delete => st.ed.delete_forward(),
            KeyCode::Esc => {
                edited = false;
                if st.ed.has_selection() {
                    st.ed.clear_selection();
                } else {
                    self.editor_quit();
                    return;
                }
            }
            KeyCode::Char(c) if !alt => st.ed.insert(&c.to_string()),
            _ => edited = false,
        }
        if edited && let Some(hl) = st.hl.as_mut() {
            hl.invalidate_from(lo.min(st.ed.cursor.line));
        }
        self.ensure_editor_visible();
    }

    /// One rebindable editor action.
    fn editor_action(&mut self, action: keymap::EditorAction) {
        use keymap::EditorAction as EA;
        match action {
            EA::Save => {
                self.editor_save();
                return;
            }
            EA::Quit => {
                self.editor_quit();
                return;
            }
            EA::NextHit | EA::PrevHit => {
                self.step_hit(if action == EA::NextHit { 1 } else { -1 });
                return;
            }
            EA::SaveAs => {
                if let Some(st) = self.editor_mut() {
                    let path = st.ed.path.display().to_string();
                    st.prompt = Some(EditPrompt::SaveAs(
                        TextField::new(path).with_history("save-as"),
                    ));
                }
                return;
            }
            EA::MatchBracket => {
                if let Some(st) = self.editor_mut() {
                    match st.ed.matching_bracket() {
                        Some(pos) => st.ed.goto(pos, false),
                        None => st.note = Some(" no bracket here to match ".into()),
                    }
                }
                return;
            }
            EA::Complete => {
                self.editor_complete();
                return;
            }
            EA::Goto => {
                if let Some(st) = self.editor_mut() {
                    let at = (st.ed.cursor.line + 1).to_string();
                    st.prompt = Some(EditPrompt::Goto {
                        cursor: at.chars().count(),
                        value: at,
                    });
                }
                return;
            }
            EA::Menu => {
                if self.external_menubar {
                    self.menu_requested = true;
                } else if let Some(st) = self.editor_mut() {
                    st.menu = Some(MenuState {
                        menu: 0,
                        item: first_edit_item(EDIT_MENUS[0].1),
                    });
                }
                return;
            }
            EA::SearchNext => {
                let Some(st) = self.editor_mut() else {
                    return;
                };
                if st.search.is_empty() {
                    st.prompt = Some(EditPrompt::Search(Box::new(search_dialog(&st.search))));
                } else {
                    self.editor_search(true);
                }
                return;
            }
            _ => {}
        }
        let share_clipboard = self.config.edit_clipboard;
        let Some(st) = self.editor_mut() else {
            return;
        };
        // lowest line this action might touch, for highlight invalidation
        let lo = st
            .ed
            .sel_line_range()
            .map(|(a, _)| a)
            .unwrap_or(usize::MAX)
            .min(st.ed.cursor.line);
        let mut edited = true;
        match action {
            EA::Save
            | EA::Quit
            | EA::SearchNext
            | EA::Menu
            | EA::Goto
            | EA::NextHit
            | EA::PrevHit
            | EA::SaveAs
            | EA::MatchBracket
            | EA::Complete => {
                unreachable!("handled above")
            }
            EA::Mark => {
                st.ed.toggle_mark();
                edited = false;
            }
            EA::Replace => {
                st.prompt = Some(EditPrompt::ReplaceFind(search_field(&st.ed.search)));
                return;
            }
            EA::Search => {
                st.prompt = Some(EditPrompt::Search(Box::new(search_dialog(&st.search))));
                return;
            }
            EA::BlockCopy | EA::BlockMove => {
                // the block ops fill the same clipboard copy and cut
                // do, so they reach the desktop's the same way - or
                // paste would prefer whatever the desktop last held
                if action == EA::BlockCopy {
                    st.ed.block_copy();
                } else {
                    st.ed.block_move();
                }
                if share_clipboard {
                    clipboard_set(st.ed.clipboard());
                }
            }
            EA::DeleteLine => st.ed.delete_selection_or_line(),
            EA::Undo => {
                if !st.ed.undo() {
                    st.note = Some(" nothing to undo ".into());
                }
            }
            EA::Redo => {
                if !st.ed.redo() {
                    st.note = Some(" nothing to redo ".into());
                }
            }
            EA::Copy => {
                st.ed.copy();
                if share_clipboard {
                    clipboard_set(st.ed.clipboard());
                }
                edited = false;
            }
            EA::Cut => {
                st.ed.cut();
                if share_clipboard {
                    clipboard_set(st.ed.clipboard());
                }
            }
            EA::Paste => {
                // what the desktop holds wins, so a copy from anywhere
                // else pastes here; with no tool installed, or nothing
                // in it, the editor's own clipboard stands
                if share_clipboard
                    && let Some(text) = clipboard_get()
                    && !text.is_empty()
                {
                    st.ed.set_clipboard(text);
                }
                st.ed.paste();
            }
            EA::SelectAll => {
                st.ed.select_all();
                edited = false;
            }
            EA::ToggleWrap => {
                st.wrap = !st.wrap;
                st.top_seg = 0;
                st.left = 0;
                edited = false;
            }
            EA::Charset => {
                st.prompt = Some(EditPrompt::Charset(charset_row(
                    st.ed.charset.map(rcmd_core::charset::label_of),
                )));
                return;
            }
            EA::ToggleLineNumbers => {
                st.line_numbers = !st.line_numbers;
                edited = false;
            }
            EA::BookmarkToggle => {
                let line = st.ed.cursor.line;
                match st.bookmarks.binary_search(&line) {
                    Ok(at) => {
                        st.bookmarks.remove(at);
                        st.note = Some(format!(" bookmark off line {} ", line + 1));
                    }
                    Err(at) => {
                        st.bookmarks.insert(at, line);
                        st.note = Some(format!(" bookmark on line {} ", line + 1));
                    }
                }
                edited = false;
            }
            EA::BookmarkNext | EA::BookmarkPrev => {
                let line = st.ed.cursor.line;
                let target = if action == EA::BookmarkNext {
                    st.bookmarks.iter().find(|&&b| b > line).copied()
                } else {
                    st.bookmarks.iter().rev().find(|&&b| b < line).copied()
                };
                match target {
                    Some(line) => st.ed.goto(rcmd_edit::Pos { line, col: 0 }, false),
                    None if st.bookmarks.is_empty() => {
                        st.note = Some(" no bookmarks - M-k sets one ".into());
                    }
                    // one is the whole list, or the ends of it: say so
                    // rather than wrapping around silently
                    None => st.note = Some(" no bookmark that way ".into()),
                }
                edited = false;
            }
            EA::BookmarkClear => {
                let had = st.bookmarks.len();
                st.bookmarks.clear();
                st.note = Some(format!(" {had} bookmark(s) cleared "));
                edited = false;
            }
        }
        if edited && let Some(hl) = st.hl.as_mut() {
            hl.invalidate_from(lo.min(st.ed.cursor.line));
        }
        self.ensure_editor_visible();
    }

    fn on_editor_prompt_key(&mut self, key: KeyEvent) {
        let Some(st) = self.editor_mut() else {
            return;
        };
        let Some(prompt) = st.prompt.take() else {
            return;
        };
        match prompt {
            EditPrompt::Search(mut dialog) => match dialog.key(key) {
                None => st.prompt = Some(EditPrompt::Search(dialog)),
                Some(false) => {}
                Some(true) => {
                    if !dialog.is_empty() {
                        remember_in(st, &dialog.field);
                        st.ed.search = dialog.field.value.trim().to_string();
                        st.search = *dialog;
                        self.editor_search(false);
                    }
                }
            },
            EditPrompt::ReplaceFind(mut field) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    let pattern = field.value.trim().to_string();
                    if !pattern.is_empty() {
                        remember_in(st, &field);
                        st.ed.search = pattern.clone();
                        st.prompt = Some(EditPrompt::ReplaceWith {
                            pattern,
                            field: TextField::new("").with_history("edit-replace"),
                        });
                    }
                }
                _ => {
                    field.key(key);
                    st.prompt = Some(EditPrompt::ReplaceFind(field));
                }
            },
            EditPrompt::ReplaceWith { pattern, mut field } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    remember_in(st, &field);
                    let value = field.value;
                    let re = match rcmd_edit::Editor::compile(&pattern) {
                        Ok(re) => re,
                        Err(_) => {
                            st.note = Some(" bad pattern ".into());
                            return;
                        }
                    };
                    match st.ed.find_from(st.ed.cursor, &re) {
                        Some(m) => {
                            select_match(&mut st.ed, m);
                            st.prompt = Some(EditPrompt::ConfirmReplace {
                                pattern,
                                replacement: value,
                                m,
                                count: 0,
                                button: 0,
                            });
                        }
                        None => st.note = Some(" not found ".into()),
                    }
                }
                _ => {
                    field.key(key);
                    st.prompt = Some(EditPrompt::ReplaceWith { pattern, field });
                }
            },
            EditPrompt::ConfirmReplace {
                pattern,
                replacement,
                m,
                mut count,
                mut button,
            } => {
                enum Act {
                    Replace,
                    Skip,
                    All,
                    Quit,
                    None,
                }
                let act = match key.code {
                    KeyCode::Left => {
                        button = button.checked_sub(1).unwrap_or(3);
                        Act::None
                    }
                    KeyCode::Right | KeyCode::Tab => {
                        button = (button + 1) % 4;
                        Act::None
                    }
                    KeyCode::Enter => [Act::Replace, Act::Skip, Act::All, Act::Quit]
                        .into_iter()
                        .nth(button)
                        .unwrap_or(Act::None),
                    KeyCode::Char('y' | 'r') => Act::Replace,
                    KeyCode::Char('n' | 's') => Act::Skip,
                    KeyCode::Char('a') => Act::All,
                    KeyCode::Char('q') | KeyCode::Esc => Act::Quit,
                    _ => Act::None,
                };
                let re = match rcmd_edit::Editor::compile(&pattern) {
                    Ok(re) => re,
                    Err(_) => return,
                };
                let finish = |st: &mut EditorState, count: usize| {
                    st.ed.clear_selection();
                    st.note = Some(format!(" {count} replaced "));
                };
                match act {
                    Act::None => {
                        st.prompt = Some(EditPrompt::ConfirmReplace {
                            pattern,
                            replacement,
                            m,
                            count,
                            button,
                        });
                    }
                    Act::Quit => finish(st, count),
                    Act::Replace | Act::Skip => {
                        let from = match act {
                            Act::Replace => {
                                if let Some(hl) = st.hl.as_mut() {
                                    hl.invalidate_from(m.pos.line);
                                }
                                st.ed.replace_match_with_groups(m, &re, &replacement);
                                count += 1;
                                st.ed.cursor
                            }
                            _ => st.ed.after_match(m),
                        };
                        match st.ed.find_from(from, &re) {
                            // stop when the search wraps back around
                            Some(next) if next.pos >= from => {
                                select_match(&mut st.ed, next);
                                st.prompt = Some(EditPrompt::ConfirmReplace {
                                    pattern,
                                    replacement,
                                    m: next,
                                    count,
                                    button,
                                });
                            }
                            _ => finish(st, count),
                        }
                    }
                    Act::All => {
                        // every later match is below this one
                        if let Some(hl) = st.hl.as_mut() {
                            hl.invalidate_from(m.pos.line);
                        }
                        // one undo step for the lot, not one per match
                        count += st.ed.replace_all(m, &re, &replacement);
                        finish(st, count);
                    }
                }
            }
            EditPrompt::SaveAs(mut field) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    let path = PathBuf::from(field.value.trim());
                    if path.as_os_str().is_empty() {
                        return;
                    }
                    let _ = field.remember();
                    match st.ed.save_as(&path) {
                        Ok(()) => {
                            st.title = path.display().to_string();
                            st.note = Some(" saved ".into());
                        }
                        Err(err) => st.note = Some(format!(" save failed: {err} ")),
                    }
                }
                _ => {
                    field.key(key);
                    st.prompt = Some(EditPrompt::SaveAs(field));
                }
            },
            EditPrompt::Clobber { mut button } => match key.code {
                KeyCode::Esc | KeyCode::Char('c' | 'C') => {}
                KeyCode::Char('o' | 'O') => clobber(st),
                KeyCode::Enter => {
                    if button == 0 {
                        clobber(st);
                    }
                }
                KeyCode::Left | KeyCode::Right | KeyCode::Tab => {
                    button ^= 1;
                    st.prompt = Some(EditPrompt::Clobber { button });
                }
                _ => st.prompt = Some(EditPrompt::Clobber { button }),
            },
            EditPrompt::Complete {
                words,
                mut selected,
                typed,
            } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter | KeyCode::Tab => {
                    if let Some(word) = words.get(selected) {
                        let rest: String = word.chars().skip(typed).collect();
                        st.ed.insert(&rest);
                    }
                }
                KeyCode::Up => {
                    selected = selected.saturating_sub(1);
                    st.prompt = Some(EditPrompt::Complete {
                        words,
                        selected,
                        typed,
                    });
                }
                KeyCode::Down => {
                    selected = (selected + 1).min(words.len().saturating_sub(1));
                    st.prompt = Some(EditPrompt::Complete {
                        words,
                        selected,
                        typed,
                    });
                }
                _ => {
                    st.prompt = Some(EditPrompt::Complete {
                        words,
                        selected,
                        typed,
                    });
                }
            },
            EditPrompt::ConfirmQuit { mut button } => match key.code {
                KeyCode::Esc | KeyCode::Char('c') => {}
                KeyCode::Char('s') => {
                    if self.editor_save() {
                        self.close_editor();
                    }
                }
                KeyCode::Char('d') => self.close_editor(),
                KeyCode::Enter => match button {
                    0 => {
                        if self.editor_save() {
                            self.close_editor();
                        }
                    }
                    1 => self.close_editor(),
                    _ => {}
                },
                KeyCode::Left => {
                    button = button.checked_sub(1).unwrap_or(2);
                    st.prompt = Some(EditPrompt::ConfirmQuit { button });
                }
                KeyCode::Right | KeyCode::Tab => {
                    button = (button + 1) % 3;
                    st.prompt = Some(EditPrompt::ConfirmQuit { button });
                }
                _ => st.prompt = Some(EditPrompt::ConfirmQuit { button }),
            },
            EditPrompt::Goto {
                mut value,
                mut cursor,
            } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => match value.trim().parse::<usize>() {
                    Ok(line) if line >= 1 => {
                        let line = (line - 1).min(st.ed.line_count().saturating_sub(1));
                        st.ed.goto(rcmd_edit::Pos { line, col: 0 }, false);
                    }
                    _ => st.note = Some(format!(" {} is not a line ", value.trim())),
                },
                code => {
                    edit_line(&mut value, &mut cursor, code, key.modifiers);
                    st.prompt = Some(EditPrompt::Goto { value, cursor });
                }
            },
            EditPrompt::Charset(row) => {
                match charset_pick_key(row, key) {
                    PickKey::Move(to) => st.prompt = Some(EditPrompt::Charset(to)),
                    PickKey::Close => {}
                    PickKey::Chose(to) => {
                        // re-reading is the only way to change what the
                        // bytes mean, so anything unsaved would go with
                        // it - mc re-reads too, and says so first
                        if st.ed.modified() {
                            st.note = Some(
                                " save first: changing the codepage re-reads the file ".into(),
                            );
                            return;
                        }
                        let (path, charset) = (st.ed.path.clone(), charset_at(to));
                        match rcmd_edit::Editor::open_in(&path, charset) {
                            Ok(mut ed) => {
                                ed.prefs =
                                    crate::editorconfig::for_file(&ed, self.config.edit_prefs());
                                if let Some(st) = self.editor_mut() {
                                    st.ed = ed;
                                    st.top = 0;
                                    st.top_seg = 0;
                                    st.left = 0;
                                    if let Some(hl) = st.hl.as_mut() {
                                        hl.invalidate_from(0);
                                    }
                                    st.note = Some(match st.ed.lossy {
                                        true => NOT_DECODED.to_string(),
                                        false => format!(" {} ", CHARSET_ROWS[to]),
                                    });
                                }
                            }
                            Err(err) => st.note = Some(format!(" {err} ")),
                        }
                    }
                    PickKey::Ignored => st.prompt = Some(EditPrompt::Charset(row)),
                }
            }
            EditPrompt::Syntax { mut row, mut top } => {
                let rows = syntax_rows();
                let page = SYNTAX_ROWS;
                let mut keep = true;
                match key.code {
                    KeyCode::Esc => keep = false,
                    KeyCode::Enter => {
                        keep = false;
                        // row 0 is plain text: no highlighter at all,
                        // which is also the fast path
                        st.hl = match row {
                            0 => None,
                            at => rcmd_edit::Highlighter::by_name(rows[at]),
                        };
                        st.note = Some(format!(" {} ", rows[row]));
                    }
                    KeyCode::Up => row = row.saturating_sub(1),
                    KeyCode::Down => row = (row + 1).min(rows.len() - 1),
                    KeyCode::PageUp => row = row.saturating_sub(page),
                    KeyCode::PageDown => row = (row + page).min(rows.len() - 1),
                    KeyCode::Home => row = 0,
                    KeyCode::End => row = rows.len() - 1,
                    // a letter jumps to the first syntax starting with
                    // it, which is the only way to walk 200 of them
                    KeyCode::Char(c) => {
                        let c = c.to_ascii_lowercase();
                        if let Some(at) = rows.iter().position(|name| {
                            name.chars()
                                .next()
                                .is_some_and(|f| f.to_ascii_lowercase() == c)
                        }) {
                            row = at;
                        }
                    }
                    _ => {}
                }
                if keep {
                    top = top.min(row).max((row + 1).saturating_sub(page));
                    st.prompt = Some(EditPrompt::Syntax { row, top });
                }
            }
            EditPrompt::Options(mut d) => {
                let rows = EDIT_OPTION_ROWS.len();
                match key.code {
                    KeyCode::Esc => {}
                    KeyCode::Enter => {
                        if d.cursor != rows || d.ok {
                            self.apply_edit_options(&d);
                        }
                    }
                    KeyCode::Char(' ') if d.cursor == rows => {
                        if d.ok {
                            self.apply_edit_options(&d);
                        } else {
                            st.prompt = Some(EditPrompt::Options(d));
                        }
                    }
                    KeyCode::Up | KeyCode::BackTab => {
                        d.step(-1);
                        st.prompt = Some(EditPrompt::Options(d));
                    }
                    KeyCode::Down | KeyCode::Tab => {
                        d.step(1);
                        st.prompt = Some(EditPrompt::Options(d));
                    }
                    KeyCode::Left | KeyCode::Right
                        if d.nudge(if key.code == KeyCode::Left { -1 } else { 1 }) =>
                    {
                        st.prompt = Some(EditPrompt::Options(d));
                    }
                    KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right => {
                        if d.cursor == rows {
                            d.ok = !d.ok;
                        } else {
                            d.toggle();
                        }
                        st.prompt = Some(EditPrompt::Options(d));
                    }
                    _ => st.prompt = Some(EditPrompt::Options(d)),
                }
            }
        }
    }

    /// OK on the editor options: the settings take effect in the open
    /// editor at once and are written through to the state file, the
    /// way the panel's options form does it.
    fn apply_edit_options(&mut self, d: &EditOptions) {
        let cfg = &mut self.config;
        cfg.edit_tab_size = d.tab_size;
        cfg.edit_fill_tabs = d.fill_tabs;
        cfg.edit_auto_indent = d.auto_indent;
        cfg.edit_backspace_tabs = d.backspace_tabs;
        cfg.edit_wrap_column = d.wrap_column;
        cfg.edit_line_numbers = d.line_numbers;
        cfg.edit_backups = d.backups;
        cfg.edit_clipboard = d.clipboard;
        cfg.edit_trim_trailing = d.trim_trailing;
        cfg.edit_final_newline = d.final_newline;
        cfg.edit_show_whitespace = d.show_whitespace;
        cfg.edit_margin = d.margin;
        ui::set_editor_look(&self.config);
        let prefs = self.config.edit_prefs();
        if let Some(st) = self.editor_mut() {
            st.ed.prefs = crate::editorconfig::for_file(&st.ed, prefs);
            st.wrap_column = d.wrap_column as usize;
            st.line_numbers = d.line_numbers;
            st.note = Some(" options saved ".into());
        }
        let (tab, fill, indent) = (d.tab_size, d.fill_tabs, d.auto_indent);
        let (bstab, wrap) = (d.backspace_tabs, d.wrap_column);
        let (numbers, backups, clip) = (d.line_numbers, d.backups, d.clipboard);
        let (trim, final_nl, ws, margin) = (
            d.trim_trailing,
            d.final_newline,
            d.show_whitespace,
            d.margin,
        );
        if let Err(err) = self.update_state(move |s| {
            s.edit_trim_trailing = Some(trim);
            s.edit_final_newline = Some(final_nl);
            s.edit_show_whitespace = Some(ws);
            s.edit_margin = Some(margin);
            s.edit_tab_size = Some(tab);
            s.edit_fill_tabs = Some(fill);
            s.edit_auto_indent = Some(indent);
            s.edit_backspace_tabs = Some(bstab);
            s.edit_wrap_column = Some(wrap);
            s.edit_line_numbers = Some(numbers);
            s.edit_backups = Some(backups);
            s.edit_clipboard = Some(clip);
        }) && let Some(st) = self.editor_mut()
        {
            st.note = Some(format!(" could not save state: {err} "));
        }
    }

    /// F9 in the editor: mc's menu bar over the text.
    fn editor_menu_key(&mut self, key: KeyEvent) {
        let Some(st) = self.editor_mut() else {
            return;
        };
        let Some(ms) = st.menu.as_mut() else { return };
        let mut run = None;
        match key.code {
            KeyCode::Esc | KeyCode::F(9) => st.menu = None,
            KeyCode::Left | KeyCode::Right | KeyCode::Tab => {
                let len = EDIT_MENUS.len();
                ms.menu = if key.code == KeyCode::Left {
                    (ms.menu + len - 1) % len
                } else {
                    (ms.menu + 1) % len
                };
                ms.item = first_edit_item(EDIT_MENUS[ms.menu].1);
            }
            KeyCode::Up => ms.item = edit_menu_step(EDIT_MENUS[ms.menu].1, ms.item, -1),
            KeyCode::Down => ms.item = edit_menu_step(EDIT_MENUS[ms.menu].1, ms.item, 1),
            KeyCode::Enter => {
                if let Some((_, _, action)) = EDIT_MENUS[ms.menu].1[ms.item] {
                    st.menu = None;
                    run = Some(action);
                }
            }
            KeyCode::Char(c) => {
                // the open menu's entry letters first, then the titles
                let c = c.to_ascii_lowercase();
                let entry = EDIT_MENUS[ms.menu]
                    .1
                    .iter()
                    .flatten()
                    .find(|(label, ..)| menu_hotkey(label) == Some(c));
                if let Some(&(_, _, action)) = entry {
                    st.menu = None;
                    run = Some(action);
                } else if let Some(menu) = EDIT_MENUS
                    .iter()
                    .position(|(title, _)| menu_hotkey(title) == Some(c))
                {
                    ms.menu = menu;
                    ms.item = first_edit_item(EDIT_MENUS[menu].1);
                }
            }
            _ => {}
        }
        if let Some(action) = run {
            self.run_edit_menu_action(action);
        }
    }

    pub(super) fn run_edit_menu_action(&mut self, action: EditMenuAction) {
        match action {
            EditMenuAction::Key(action) => self.editor_action(action),
            EditMenuAction::Options => self.open_edit_options(),
            EditMenuAction::ScreenList => self.open_screen_list(),
            EditMenuAction::Syntax => self.open_syntax_picker(),
        }
    }

    /// Options > Syntax: the list, opened on what is in force now.
    fn open_syntax_picker(&mut self) {
        let rows = syntax_rows();
        let Some(st) = self.editor_mut() else {
            return;
        };
        let now = st
            .hl
            .as_ref()
            .map(rcmd_edit::Highlighter::syntax_name)
            .unwrap_or("");
        let row = rows.iter().position(|name| *name == now).unwrap_or(0);
        st.prompt = Some(EditPrompt::Syntax {
            row,
            top: row.saturating_sub(5),
        });
    }

    /// The editor options form, filled from what is in force now.
    fn open_edit_options(&mut self) {
        let cfg = &self.config;
        let dialog = EditOptions {
            tab_size: cfg.edit_tab_size.clamp(1, 16),
            fill_tabs: cfg.edit_fill_tabs,
            auto_indent: cfg.edit_auto_indent,
            backspace_tabs: cfg.edit_backspace_tabs,
            wrap_column: cfg.edit_wrap_column,
            line_numbers: cfg.edit_line_numbers,
            backups: cfg.edit_backups,
            clipboard: cfg.edit_clipboard,
            trim_trailing: cfg.edit_trim_trailing,
            final_newline: cfg.edit_final_newline,
            show_whitespace: cfg.edit_show_whitespace,
            margin: cfg.edit_margin,
            cursor: 0,
            ok: true,
        };
        if let Some(st) = self.editor_mut() {
            st.prompt = Some(EditPrompt::Options(dialog));
        }
    }

    /// Scroll the editor viewport so the cursor stays on screen.
    pub(super) fn ensure_editor_visible(&mut self) {
        let Some(st) = self.editor_mut() else {
            return;
        };
        let rows = st.rows.max(1);
        let cols = st.wrap_width();
        if st.wrap {
            st.left = 0;
            let segs_of = |ed: &rcmd_edit::Editor, line: usize| ui::ed_line_segs(ed, line, cols);
            if st.top >= st.ed.line_count() {
                st.top = st.ed.line_count().saturating_sub(1);
                st.top_seg = 0;
            }
            if st.top_seg >= segs_of(&st.ed, st.top) {
                st.top_seg = 0;
            }
            let cline = st.ed.cursor.line;
            let cseg = ui::screen_col(&st.ed.line(cline), st.ed.cursor.col) / cols;
            if (cline, cseg) < (st.top, st.top_seg) {
                st.top = cline;
                st.top_seg = cseg;
                return;
            }
            // cursor at or below the top: done if it fits in the window
            let (mut line, mut seg) = (st.top, st.top_seg);
            for _ in 0..rows {
                if (line, seg) == (cline, cseg) {
                    return;
                }
                seg += 1;
                if seg >= segs_of(&st.ed, line) {
                    line += 1;
                    seg = 0;
                }
            }
            // below: walk rows-1 visual rows back from the cursor
            let (mut line, mut seg) = (cline, cseg);
            for _ in 0..rows.saturating_sub(1) {
                if seg > 0 {
                    seg -= 1;
                } else if line > 0 {
                    line -= 1;
                    seg = segs_of(&st.ed, line) - 1;
                } else {
                    break;
                }
            }
            st.top = line;
            st.top_seg = seg;
            return;
        }
        st.top_seg = 0;
        if st.ed.cursor.line < st.top {
            st.top = st.ed.cursor.line;
        }
        if st.ed.cursor.line >= st.top + rows {
            st.top = st.ed.cursor.line + 1 - rows;
        }
        let scol = ui::screen_col(&st.ed.line(st.ed.cursor.line), st.ed.cursor.col);
        if scol < st.left {
            st.left = scol;
        }
        if scol >= st.left + cols {
            st.left = scol + 1 - cols;
        }
    }
}

/// The editor's search field: the last search, with the ring of the
/// ones before it behind M-p.
fn search_field(last: &str) -> TextField {
    TextField::new(last).with_history("edit-search")
}

/// F7's dialog, opening on the last search's answers.
fn search_dialog(last: &ViewSearch) -> ViewSearch {
    ViewSearch {
        field: search_field(&last.field.value),
        row: VIEW_SEARCH_FIELD,
        ..last.clone()
    }
}

/// Keep what was asked, saying so on the editor's own note line when
/// the state file cannot be written.
fn remember_in(st: &mut EditorState, field: &TextField) {
    if let Err(err) = field.remember() {
        st.note = Some(format!(" could not save state: {err} "));
    }
}

/// Overwrite, the change on disk notwithstanding: the user said so.
fn clobber(st: &mut EditorState) {
    match st.ed.save() {
        Ok(()) => st.note = Some(" saved over the change on disk ".into()),
        Err(err) => st.note = Some(format!(" save failed: {err} ")),
    }
}

impl App {
    /// M-Tab: the word before the cursor, completed from the buffer's
    /// own words - at once when one fits, from a list when several do.
    fn editor_complete(&mut self) {
        let Some(st) = self.editor_mut() else {
            return;
        };
        let prefix = st.ed.word_before_cursor();
        let words = st.ed.completions(&prefix);
        let typed = prefix.chars().count();
        match words.len() {
            0 => st.note = Some(" no word to complete it with ".into()),
            1 => {
                let rest: String = words[0].chars().skip(typed).collect();
                st.ed.insert(&rest);
            }
            _ => {
                st.prompt = Some(EditPrompt::Complete {
                    words,
                    selected: 0,
                    typed,
                });
            }
        }
    }
}

/// One position past the cursor, so "search next" skips the current hit.
fn next_pos(ed: &rcmd_edit::Editor) -> rcmd_edit::Pos {
    let c = ed.cursor;
    if c.col < ed.line_len(c.line) {
        rcmd_edit::Pos {
            line: c.line,
            col: c.col + 1,
        }
    } else if c.line + 1 < ed.line_count() {
        rcmd_edit::Pos {
            line: c.line + 1,
            col: 0,
        }
    } else {
        rcmd_edit::Pos { line: 0, col: 0 }
    }
}

/// Jump to a match and select it so the hit is visible.
fn select_match(ed: &mut rcmd_edit::Editor, m: rcmd_edit::Match) {
    let end = ed.after_match(m);
    ed.goto(m.pos, false);
    if m.len > 0 {
        ed.goto(end, true);
    }
}
