use super::*;

/// Ctrl+X Q: one panel becomes a live preview of the file under the
/// other panel's cursor (chunked access via [`FileView`], so huge files
/// preview instantly).
/// What a panel can show instead of its listing.
pub enum Pane {
    /// A live preview of the file under the other panel's cursor.
    Quick(QuickView),
    /// The info pane, about the other panel's cursor; on this side.
    Info { side: usize },
}

impl Pane {
    /// The panel it takes the place of.
    pub fn side(&self) -> usize {
        match self {
            Pane::Quick(qv) => qv.side,
            Pane::Info { side } => *side,
        }
    }
}

impl App {
    /// The info pane's side, when it is the one showing.
    pub fn info_side(&self) -> Option<usize> {
        match self.pane {
            Some(Pane::Info { side }) => Some(side),
            _ => None,
        }
    }

    /// The live preview's side, when it is the one showing.
    pub fn quick_view_side(&self) -> Option<usize> {
        match &self.pane {
            Some(Pane::Quick(qv)) => Some(qv.side),
            _ => None,
        }
    }
}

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

impl App {
    pub(super) fn on_viewer_key(&mut self, key: KeyEvent) {
        // looked up before the borrow below, which is the whole App
        let bound = self
            .viewer_keys
            .get(&(key.code, key.modifiers.difference(KeyModifiers::SHIFT)))
            .copied();
        let Some(v) = self.viewer_mut() else {
            return;
        };
        v.note = None;
        // the codepage picker
        if let Some(row) = v.charset_pick {
            match charset_pick_key(row, key) {
                PickKey::Move(to) => v.charset_pick = Some(to),
                PickKey::Close => v.charset_pick = None,
                PickKey::Chose(to) => {
                    v.charset_pick = None;
                    v.file.charset = charset_at(to);
                    // the text under every line changed
                    if let Some(hl) = v.hl.as_mut() {
                        hl.invalidate_from(0);
                    }
                    v.found = None;
                    v.note = Some(format!(" {} ", CHARSET_ROWS[to]));
                }
                PickKey::Ignored => {}
            }
            return;
        }
        // leaving with bytes unwritten: Save / Discard / Cancel
        if let Some(mut button) = v.confirm_quit {
            match key.code {
                KeyCode::Esc | KeyCode::Char('c') => v.confirm_quit = None,
                KeyCode::Char('s') => {
                    v.confirm_quit = None;
                    hex_save(v);
                    if v.hex_edits.is_empty() {
                        self.close_viewer();
                    }
                }
                KeyCode::Char('d') => self.close_viewer(),
                KeyCode::Enter => match button {
                    0 => {
                        v.confirm_quit = None;
                        hex_save(v);
                        if v.hex_edits.is_empty() {
                            self.close_viewer();
                        }
                    }
                    1 => self.close_viewer(),
                    _ => v.confirm_quit = None,
                },
                KeyCode::Left => {
                    button = button.checked_sub(1).unwrap_or(2);
                    v.confirm_quit = Some(button);
                }
                KeyCode::Right | KeyCode::Tab => v.confirm_quit = Some((button + 1) % 3),
                _ => {}
            }
            return;
        }
        if let Some((value, cursor)) = v.goto.as_mut() {
            match key.code {
                KeyCode::Esc => v.goto = None,
                KeyCode::Enter => {
                    let asked = value.clone();
                    v.goto = None;
                    viewer_goto(v, &asked);
                }
                code => {
                    edit_line(value, cursor, code, key.modifiers);
                }
            }
            return;
        }
        // m / r wait for the digit that names the mark
        if let Some(setting) = v.pending_mark.take() {
            match key.code {
                KeyCode::Char(c) if c.is_ascii_digit() => {
                    let slot = c as usize - '0' as usize;
                    if setting {
                        v.bookmarks[slot] = Some(v.top);
                        v.note = Some(format!(" mark {slot} set here "));
                    } else {
                        match v.bookmarks[slot] {
                            Some(line) => {
                                v.top = line;
                                v.top_seg = 0;
                                v.hex = false;
                            }
                            None => v.note = Some(format!(" mark {slot} is not set ")),
                        }
                    }
                }
                _ => v.note = Some(" a mark is a digit ".into()),
            }
            return;
        }
        if let Some(dialog) = v.prompt.as_mut() {
            match dialog.key(key) {
                None => {}
                Some(false) => v.prompt = None,
                Some(true) => {
                    let asked = dialog.clone();
                    v.prompt = None;
                    if !asked.is_empty() {
                        if let Err(err) = asked.field.remember() {
                            v.note = Some(format!(" could not save state: {err} "));
                        }
                        let from = if asked.backwards {
                            v.top.saturating_sub(1)
                        } else {
                            v.top
                        };
                        v.search = asked;
                        viewer_search(v, from, false);
                    }
                }
            }
            return;
        }
        let rows = v.rows.max(1);
        // in hex edit mode the keyboard is the file's: a letter is a
        // byte, not the action that letter is bound to. The dialogs
        // above have already had their say, so this is only the keys
        // nothing else wanted.
        if v.hex && v.hex_edit && hex_edit_key(v, key, rows) {
            return;
        }
        let page = rows.saturating_sub(1).max(1) as isize;
        // action keys first (rebindable via [keys.viewer]), then the
        // structural movement keys
        if let Some(action) = bound {
            self.viewer_action(action, rows);
            return;
        }
        match key.code {
            KeyCode::Esc => self.viewer_quit(),
            KeyCode::Up => viewer_scroll(v, -1, rows),
            KeyCode::Down => viewer_scroll(v, 1, rows),
            KeyCode::PageUp => viewer_scroll(v, -page, rows),
            KeyCode::PageDown => viewer_scroll(v, page, rows),
            KeyCode::Home => {
                v.top = 0;
                v.top_seg = 0;
                v.left = 0;
                v.hex_top = 0;
            }
            KeyCode::End => viewer_end(v, rows),
            KeyCode::Left if !v.wrap => v.left = v.left.saturating_sub(8),
            KeyCode::Right if !v.wrap => v.left += 8,
            _ => {}
        }
    }

    /// One rebindable viewer action.
    fn viewer_action(&mut self, action: keymap::ViewerAction, rows: usize) {
        use keymap::ViewerAction as VA;
        // the actions that replace what the viewer is showing need the
        // whole App, so they run before the borrow below
        let hex = self.viewer().is_some_and(|v| v.hex);
        match action {
            VA::Quit => return self.viewer_quit(),
            // mc's button bar spends F2 and F6 twice: in hex mode they
            // are the edit toggle and Save
            VA::ToggleRaw if hex => return self.viewer_hex_save(),
            VA::ToggleWrap if hex => return self.viewer_hex_edit(),
            VA::HexSave => return self.viewer_hex_save(),
            VA::HexEdit => return self.viewer_hex_edit(),
            VA::ToggleRaw => return self.viewer_toggle_raw(),
            VA::NextFile => return self.viewer_step_file(1),
            VA::PrevFile => return self.viewer_step_file(-1),
            VA::NextHit => return self.step_hit(1),
            VA::PrevHit => return self.step_hit(-1),
            _ => {}
        }
        let Some(v) = self.viewer_mut() else {
            return;
        };
        match action {
            VA::Quit
            | VA::ToggleRaw
            | VA::NextFile
            | VA::PrevFile
            | VA::NextHit
            | VA::PrevHit
            | VA::HexEdit
            | VA::HexSave => unreachable!("handled above"),
            VA::ToggleWrap => {
                v.wrap = !v.wrap;
                v.top_seg = 0;
                v.left = 0;
            }
            VA::ToggleHex => v.hex = !v.hex,
            VA::Search => {
                let mut dialog = v.search.clone();
                // the last search, with the ones before it behind M-p
                dialog.field = TextField::new(dialog.field.value).with_history("view-search");
                dialog.row = VIEW_SEARCH_FIELD;
                v.prompt = Some(dialog);
            }
            VA::SearchNext | VA::SearchPrev => {
                if !v.search.is_empty() {
                    let flip = action == VA::SearchPrev;
                    // step past the current hit, whichever way we go
                    let from = match (v.found, v.search.backwards ^ flip) {
                        (Some(0), true) => usize::MAX,
                        (Some(found), true) => found - 1,
                        (Some(found), false) => found + 1,
                        (None, _) => v.top,
                    };
                    // from the first line backwards: straight round to
                    // the end, which is where the wrap would land
                    let from = match from {
                        usize::MAX => v.file.total_lines().unwrap_or(1).saturating_sub(1),
                        from => from,
                    };
                    viewer_search_way(v, from, true, flip);
                }
            }
            VA::Goto => {
                let at = (v.top + 1).to_string();
                let cursor = at.chars().count();
                v.goto = Some((at, cursor));
            }
            VA::SetMark => {
                v.pending_mark = Some(true);
                v.note = Some(" mark: press a digit ".into());
            }
            VA::GoMark => {
                v.pending_mark = Some(false);
                v.note = Some(" go to mark: press a digit ".into());
            }
            VA::ToggleRuler => v.ruler = !v.ruler,
            VA::Charset => {
                let now = v.file.charset.map(rcmd_core::charset::label_of);
                v.charset_pick = Some(charset_row(now));
            }
            VA::ToggleNroff => {
                v.nroff = !v.nroff;
                v.note = Some(if v.nroff {
                    " formatted: overstrikes read as bold and underline ".into()
                } else {
                    " unformatted ".into()
                });
            }

            VA::Follow => {
                v.follow = !v.follow;
                if v.follow {
                    let _ = v.file.refresh();
                    viewer_end(v, rows);
                    v.note = Some(" following - f stops ".into());
                }
            }
        }
    }

    /// The viewer on top, if the screen on top is one.
    pub fn viewer(&self) -> Option<&Viewer> {
        match self.screens.get(self.current?) {
            Some(Screen::Viewer(v)) => Some(v),
            _ => None,
        }
    }

    pub fn viewer_mut(&mut self) -> Option<&mut Viewer> {
        match self.screens.get_mut(self.current?) {
            Some(Screen::Viewer(v)) => Some(v),
            _ => None,
        }
    }

    /// Follow mode: re-index on growth and stick to the bottom.
    pub(super) fn follow_tick(&mut self) {
        if let Some(v) = self.viewer_mut()
            && v.follow
        {
            let before = v.file.size;
            if v.file.refresh().unwrap_or(false) {
                if let Some(hl) = v.hl.as_mut()
                    && v.file.size < before
                {
                    // rotation/truncation: earlier lines changed
                    hl.invalidate_from(0);
                }
                viewer_end(v, v.rows.max(1));
            }
        }
    }

    pub(super) fn open_viewer(&mut self, raw: bool) {
        self.open_viewer_keeping(raw, ViewKeep::default());
    }

    /// Open the cursor file in the internal viewer, carrying `keep`
    /// over from the viewer this one replaces (F6, C-f / C-b).
    pub(super) fn open_viewer_keeping(&mut self, raw: bool, keep: ViewKeep) {
        let panel = &self.panels[self.active];
        let Some(entry) = panel.selected() else {
            return;
        };
        if entry.is_dir() {
            self.status = Some(" cannot view a directory ".into());
            return;
        }
        // before the filter too: a command reading a FIFO waits as well
        if let Some(kind) = entry.extra.special.filter(|kind| !kind.viewable()) {
            self.status = Some(format!(" cannot view a {} ", kind.describe()));
            return;
        }
        let name = entry.name.clone();
        if self.panels[self.active].is_local() {
            let path = self.panels[self.active].local_cwd().join(&name);
            self.note_file(&path);
        }
        let Some((source, source_title, mut temps)) = self.fetch_view_source(&name) else {
            return;
        };
        // anything but a local panel handed back a copy, and a copy is
        // not something to write bytes into
        let scratch = !temps.is_empty();
        // the [[view]] filter is a local-panel thing: its command runs
        // on a path, and an archive member has none until it is fetched
        let filter = self.panels[self.active].is_local().then(|| {
            keep.filter.clone().or_else(|| {
                let dir = self.panels[self.active].cwd.clone();
                let path = dir.join(&name);
                let plain = name.to_string_lossy().into_owned();
                let mut probed: Option<String> = None;
                let mut file_type = || {
                    probed
                        .get_or_insert_with(|| crate::config::file_type_of(&path))
                        .clone()
                };
                // the user's rules first; rcmd's own after them, and
                // only while they are not switched off
                let builtin = match self.config.builtin_view {
                    true => crate::config::builtin_view_rules(),
                    false => &[],
                };
                self.config
                    .view
                    .iter()
                    .chain(builtin)
                    .find(|rule| rule.matches(&plain, &dir, &mut file_type))
                    .cloned()
            })
        });
        let filter = filter.flatten();
        // F3 runs the filter, Shift+F3 does not; a filter that cannot
        // run says so and the raw file is shown instead
        let mut filtered = None;
        if !raw && let Some(rule) = filter.as_ref() {
            match self.run_view_filter(rule) {
                Ok(pair) => filtered = Some(pair),
                Err(err) => self.status = Some(format!(" view filter: {err} - showing raw ")),
            }
        }
        // a lone compressed file is read as what it holds, as zless
        // would; Shift+F3 is still the bytes
        if !raw
            && filtered.is_none()
            && let Some(reader) = rcmd_core::archive::decompressing(&source)
        {
            match decompress_to_scratch(reader, &name) {
                Ok(temp) => {
                    let title = PathBuf::from(format!("{} (decompressed)", source_title.display()));
                    filtered = Some((temp, title));
                }
                Err(err) => self.status = Some(format!(" decompress: {err} - showing raw ")),
            }
        }
        let (open_path, title_path, is_filtered) = match filtered {
            Some((temp, title)) => {
                temps.push(temp.clone());
                (temp, title, true)
            }
            None => (source.clone(), source_title.clone(), false),
        };
        match FileView::open(&open_path) {
            Ok(file) => {
                self.open_screen(Screen::Viewer(Box::new(Viewer {
                    // filter output carries the command's syntax, not
                    // the file's, so it is shown plain
                    hl: (!is_filtered)
                        .then(|| rcmd_edit::Highlighter::new(&source, file.size as usize))
                        .flatten(),
                    file,
                    path: title_path,
                    hex: keep.hex,
                    wrap: keep.wrap,
                    follow: false,
                    top: 0,
                    top_seg: 0,
                    left: 0,
                    cols: 1,
                    hex_top: 0,
                    hex_edit: false,
                    hex_cursor: 0,
                    hex_low: false,
                    hex_ascii: false,
                    hex_edits: BTreeMap::new(),
                    hex_undo: Vec::new(),
                    hex_hit: None,
                    confirm_quit: None,
                    scratch,
                    rows: 1,
                    search: keep.search,
                    goto: None,
                    bookmarks: [None; 10],
                    pending_mark: None,
                    ruler: keep.ruler,
                    charset_pick: None,
                    nroff: keep.nroff,
                    found: None,
                    prompt: None,
                    source,
                    source_title,
                    filter,
                    filtered: is_filtered,
                    opened_raw: raw,
                    note: None,
                    temps,
                })));
            }
            Err(err) => {
                for temp in temps {
                    let _ = std::fs::remove_file(temp);
                }
                self.status = Some(format!(" view: {err} "));
            }
        }
    }

    /// The viewer on a file that is not under the panel's cursor - a
    /// report written to a scratch file, which goes when the viewer does.
    pub(super) fn open_viewer_on(&mut self, path: &Path) {
        match FileView::open(path) {
            Ok(file) => self.open_screen(Screen::Viewer(Box::new(Viewer {
                hl: None,
                file,
                path: path.to_path_buf(),
                hex: false,
                wrap: false,
                follow: false,
                top: 0,
                top_seg: 0,
                left: 0,
                cols: 1,
                hex_top: 0,
                hex_edit: false,
                hex_cursor: 0,
                hex_low: false,
                hex_ascii: false,
                hex_edits: BTreeMap::new(),
                hex_undo: Vec::new(),
                hex_hit: None,
                confirm_quit: None,
                scratch: true,
                rows: 1,
                search: ViewSearch::default(),
                goto: None,
                bookmarks: [None; 10],
                pending_mark: None,
                ruler: false,
                charset_pick: None,
                nroff: false,
                found: None,
                prompt: None,
                source: path.to_path_buf(),
                source_title: path.to_path_buf(),
                filter: None,
                filtered: false,
                opened_raw: true,
                note: None,
                temps: vec![path.to_path_buf()],
            }))),
            Err(err) => self.status = Some(format!(" view: {err} ")),
        }
    }

    /// The cursor file as something on disk: itself on a local panel, a
    /// scratch copy anywhere else. Returns the path, the title to show
    /// for it, and any scratch file the viewer must clean up.
    fn fetch_view_source(
        &mut self,
        name: &std::ffi::OsStr,
    ) -> Option<(PathBuf, PathBuf, Vec<PathBuf>)> {
        let panel = &self.panels[self.active];
        if panel.is_local() {
            let path = panel.cwd.join(name);
            return Some((path.clone(), path, Vec::new()));
        }
        let vpath = panel.cwd.join(name);
        let fetched =
            crate::scratch::create(&name.to_string_lossy()).and_then(|(mut out, temp)| {
                let copied = panel
                    .fs
                    .open_read(&vpath)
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
                self.status = Some(format!(" view: {err} "));
                return None;
            }
        };
        let title = if let Some(prefix) = &panel.remote {
            PathBuf::from(format!("{prefix}{}", vpath.display()))
        } else {
            let archive = panel.archive.clone().unwrap_or_default();
            PathBuf::from(format!("{}://{}", archive.display(), vpath.display()))
        };
        Some((temp.clone(), title, vec![temp]))
    }

    /// Run a `[[view]]` filter into a scratch file. Ok = (that file,
    /// the command to title the view with); Err = why it is unusable,
    /// for the caller to put wherever it has room.
    fn run_view_filter(
        &mut self,
        rule: &crate::config::OpenRule,
    ) -> Result<(PathBuf, PathBuf), String> {
        let cwd = self.panels[self.active].local_cwd();
        let cmd = self.expand_macros(&rule.run);
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
        let output = std::process::Command::new(&shell)
            .arg("-c")
            .arg(&cmd)
            .current_dir(&cwd)
            .output()
            .map_err(|err| err.to_string())?;
        if output.stdout.is_empty() && !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(err.lines().next().unwrap_or("failed").trim().to_string());
        }
        let (mut out, temp) = crate::scratch::create("filtered").map_err(|err| err.to_string())?;
        std::io::Write::write_all(&mut out, &output.stdout).map_err(|err| err.to_string())?;
        Ok((temp, PathBuf::from(cmd)))
    }

    /// F6: swap the `[[view]]` filter in and out under the same file.
    fn viewer_toggle_raw(&mut self) {
        let Some(v) = self.viewer() else {
            return;
        };
        let (source, filter, filtered) = (v.source.clone(), v.filter.clone(), v.filtered);
        let swapped = if filtered {
            let size = std::fs::metadata(&source).map(|m| m.len()).unwrap_or(0);
            FileView::open(&source)
                .map(|file| {
                    let hl = rcmd_edit::Highlighter::new(&source, size as usize);
                    (file, source.clone(), hl, false, None)
                })
                .map_err(|err| err.to_string())
        } else {
            match filter.as_ref() {
                Some(rule) => self.run_view_filter(rule).and_then(|(temp, title)| {
                    FileView::open(&temp)
                        .map(|file| (file, title, None, true, Some(temp)))
                        .map_err(|err| err.to_string())
                }),
                None => Err("no [[view]] filter for this file".to_string()),
            }
        };
        let Some(v) = self.viewer_mut() else {
            return;
        };
        match swapped {
            Ok((file, title, hl, now_filtered, temp)) => {
                let title = if now_filtered {
                    title
                } else {
                    v.source_title.clone()
                };
                v.file = file;
                v.hl = hl;
                v.path = title;
                v.filtered = now_filtered;
                v.opened_raw = !now_filtered;
                if let Some(temp) = temp
                    && !v.temps.contains(&temp)
                {
                    v.temps.push(temp);
                }
                // the text underneath changed: line numbers, the hit and
                // the marks all pointed into the other one
                v.top = 0;
                v.top_seg = 0;
                v.left = 0;
                v.hex_top = 0;
                v.found = None;
                v.bookmarks = [None; 10];
                v.note = Some(if now_filtered {
                    " parsed ".into()
                } else {
                    " raw ".into()
                });
            }
            Err(err) => v.note = Some(format!(" {err} ")),
        }
    }

    /// C-f / C-b: the next or previous file of the panel, in the same
    /// viewer with the same wrap, hex, ruler, nroff and search.
    fn viewer_step_file(&mut self, delta: isize) {
        let Some(v) = self.viewer() else {
            return;
        };
        let keep = ViewKeep {
            wrap: v.wrap,
            hex: v.hex,
            ruler: v.ruler,
            nroff: v.nroff,
            search: v.search.clone(),
            // an M-! command was asked about this file; the next one
            // gets whatever [[view]] rule its own name matches
            filter: None,
        };
        let raw = v.opened_raw;
        if !v.hex_edits.is_empty() {
            if let Some(v) = self.viewer_mut() {
                v.note = Some(" bytes are still unwritten - F6 writes them ".into());
            }
            return;
        }
        let panel = &self.panels[self.active];
        let mut idx = panel.cursor as isize;
        let target = loop {
            idx += delta;
            if idx < 0 || idx as usize >= panel.entries.len() {
                break None;
            }
            // directories are not files to read, and neither is ".."
            if !panel.entries[idx as usize].is_dir() {
                break Some(idx as usize);
            }
        };
        let Some(target) = target else {
            if let Some(v) = self.viewer_mut() {
                v.note = Some(match delta {
                    d if d > 0 => " no next file in the panel ".into(),
                    _ => " no previous file in the panel ".into(),
                });
            }
            return;
        };
        self.close_viewer();
        self.panels[self.active].cursor = target;
        self.open_viewer_keeping(raw, keep);
    }

    /// F2 in hex mode: the cursor that lets bytes be typed over. Only
    /// where the viewer is on the file itself - editing a scratch copy
    /// would write to something about to be deleted.
    fn viewer_hex_edit(&mut self) {
        let Some(v) = self.viewer_mut() else {
            return;
        };
        if v.hex_edit {
            v.hex_edit = false;
            v.note = Some(" viewing ".into());
            return;
        }
        if let Some(why) = v.editable() {
            v.note = Some(why.into());
            return;
        }
        v.hex_edit = true;
        v.hex_low = false;
        // start where the screen is rather than where the file is
        v.hex_cursor = (v.hex_top * 16).min(v.file.size.saturating_sub(1));
        v.note = Some(" editing: hex digits or Tab for the text column, F6 writes ".into());
    }

    /// F6 in hex mode: write the changed bytes into the file.
    fn viewer_hex_save(&mut self) {
        if let Some(v) = self.viewer_mut() {
            hex_save(v);
        }
    }

    /// Quit, unless there are bytes the file has not been told about.
    fn viewer_quit(&mut self) {
        match self.viewer_mut() {
            Some(v) if !v.hex_edits.is_empty() => v.confirm_quit = Some(0),
            _ => self.close_viewer(),
        }
    }

    /// Close the viewer, taking its scratch files with it.
    pub(super) fn close_viewer(&mut self) {
        if let Some(Screen::Viewer(viewer)) = self.take_current_screen() {
            for temp in viewer.temps {
                let _ = std::fs::remove_file(temp);
            }
        }
    }
}

/// The most a view decompresses into its scratch copy: past this the
/// file is not something to read on a screen, and the disk is worth
/// more than the rest of it.
const DECOMPRESS_CAP: u64 = 1 << 30;

fn decompress_to_scratch(
    reader: std::io::Result<Box<dyn std::io::Read + Send>>,
    name: &std::ffi::OsStr,
) -> std::io::Result<PathBuf> {
    use std::io::Read as _;
    let reader = reader?;
    let stem = Path::new(name)
        .file_stem()
        .unwrap_or(name)
        .to_string_lossy()
        .into_owned();
    let (mut out, temp) = crate::scratch::create(&stem)?;
    if let Err(err) = std::io::copy(&mut reader.take(DECOMPRESS_CAP), &mut out) {
        let _ = std::fs::remove_file(&temp);
        return Err(err);
    }
    Ok(temp)
}

fn line_segs(v: &mut Viewer, idx: usize, cols: usize) -> usize {
    match v.file.line(idx) {
        Ok(Some(line)) => ui::expand_line(&line).chars().count().div_ceil(cols).max(1),
        _ => 1,
    }
}

fn line_exists(v: &mut Viewer, idx: usize) -> bool {
    matches!(v.file.line(idx), Ok(Some(_)))
}

fn viewer_scroll_wrapped(v: &mut Viewer, delta: isize) {
    let cols = v.cols.max(1);
    if delta >= 0 {
        for _ in 0..delta {
            if v.top_seg + 1 < line_segs(v, v.top, cols) {
                v.top_seg += 1;
            } else if line_exists(v, v.top + 1) {
                v.top += 1;
                v.top_seg = 0;
            } else {
                break;
            }
        }
    } else {
        for _ in 0..delta.unsigned_abs() {
            if v.top_seg > 0 {
                v.top_seg -= 1;
            } else if v.top > 0 {
                v.top -= 1;
                v.top_seg = line_segs(v, v.top, cols).saturating_sub(1);
            } else {
                break;
            }
        }
    }
}

/// Write the pending bytes out. The file keeps its length - a hex
/// editor replaces bytes and never moves them - so this is a handful of
/// writes into the file that is already there, not a rewrite.
fn hex_save(v: &mut Viewer) {
    if v.hex_edits.is_empty() {
        v.note = Some(" nothing changed ".into());
        return;
    }
    if let Some(why) = v.editable() {
        v.note = Some(why.into());
        return;
    }
    let edits: Vec<(u64, u8)> = v.hex_edits.iter().map(|(&at, &b)| (at, b)).collect();
    match rcmd_core::view::patch_bytes(&v.source, &edits) {
        Ok(()) => {
            v.note = Some(format!(" {} bytes written ", edits.len()));
            v.hex_edits.clear();
            v.hex_undo.clear();
            // the text under the hex changed too
            if let Some(hl) = v.hl.as_mut() {
                hl.invalidate_from(0);
            }
        }
        Err(err) => v.note = Some(format!(" save: {err} ")),
    }
}

/// Keep the hex cursor on screen after it moves.
fn hex_follow(v: &mut Viewer, rows: usize) {
    let row = v.hex_cursor / 16;
    if row < v.hex_top {
        v.hex_top = row;
    } else if row >= v.hex_top + rows as u64 {
        v.hex_top = row - rows as u64 + 1;
    }
}

/// One key while the hex cursor is on. True = the key was the file's
/// rather than the viewer's, so nothing else may look at it - "q" is a
/// byte here, not the command to quit.
fn hex_edit_key(v: &mut Viewer, key: KeyEvent, rows: usize) -> bool {
    let last = v.file.size.saturating_sub(1);
    let step = |v: &mut Viewer, delta: i64| {
        v.hex_cursor = v.hex_cursor.saturating_add_signed(delta).min(last);
        v.hex_low = false;
        hex_follow(v, rows);
    };
    match key.code {
        KeyCode::Esc => {
            v.hex_edit = false;
            v.note = Some(" viewing ".into());
        }
        KeyCode::Tab | KeyCode::BackTab => {
            v.hex_ascii = !v.hex_ascii;
            v.hex_low = false;
        }
        // Ctrl+Z: the last byte change taken back, and the cursor on it
        KeyCode::Char('z') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            match v.hex_undo.pop() {
                Some((at, before)) => {
                    match before {
                        Some(byte) => v.hex_edits.insert(at, byte),
                        None => v.hex_edits.remove(&at),
                    };
                    v.hex_cursor = at;
                    v.hex_low = false;
                    hex_follow(v, rows);
                }
                None => v.note = Some(" nothing to undo ".into()),
            }
        }
        KeyCode::Left | KeyCode::Backspace => step(v, -1),
        KeyCode::Right => step(v, 1),
        KeyCode::Up => step(v, -16),
        KeyCode::Down => step(v, 16),
        KeyCode::PageUp => step(v, -16 * rows as i64),
        KeyCode::PageDown => step(v, 16 * rows as i64),
        KeyCode::Home => {
            v.hex_cursor -= v.hex_cursor % 16;
            v.hex_low = false;
        }
        KeyCode::End => {
            v.hex_cursor = (v.hex_cursor - v.hex_cursor % 16 + 15).min(last);
            v.hex_low = false;
        }
        KeyCode::Char(c)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            if v.file.size == 0 {
                v.note = Some(" the file is empty ".into());
                return true;
            }
            let at = v.hex_cursor;
            let old = v.byte_at(at).unwrap_or(0);
            if v.hex_ascii {
                // the text column takes the character itself
                if !c.is_ascii() {
                    v.note = Some(" one byte per character here: type it in hex ".into());
                    return true;
                }
                let before = v.hex_edits.insert(at, c as u8);
                v.hex_undo.push((at, before));
                step(v, 1);
            } else if let Some(digit) = c.to_digit(16) {
                // the hex column takes the two halves in turn
                let byte = if v.hex_low {
                    (old & 0xf0) | digit as u8
                } else {
                    (old & 0x0f) | (digit as u8) << 4
                };
                let before = v.hex_edits.insert(at, byte);
                // a byte is one step back, whichever half was typed last
                if !v.hex_low {
                    v.hex_undo.push((at, before));
                }
                if v.hex_low {
                    step(v, 1);
                } else {
                    v.hex_low = true;
                }
            } else {
                v.note = Some(" hex digits here; Tab switches to the text column ".into());
            }
        }
        _ => return false,
    }
    true
}

pub(super) fn viewer_scroll(v: &mut Viewer, delta: isize, rows: usize) {
    if v.wrap && !v.hex {
        viewer_scroll_wrapped(v, delta);
        return;
    }
    if v.hex {
        let total_rows = v.file.size.div_ceil(16);
        let cap = total_rows.saturating_sub(rows as u64);
        v.hex_top = if delta < 0 {
            v.hex_top.saturating_sub(delta.unsigned_abs() as u64)
        } else {
            (v.hex_top + delta as u64).min(cap)
        };
    } else if delta < 0 {
        v.top = v.top.saturating_sub(delta.unsigned_abs());
    } else {
        let want = v.top + delta as usize;
        let _ = v.file.ensure_lines(want + rows + 1);
        let cap = v.file.known_lines().saturating_sub(rows);
        v.top = want.min(cap);
    }
}

fn viewer_end(v: &mut Viewer, rows: usize) {
    if v.hex {
        v.hex_top = v.file.size.div_ceil(16).saturating_sub(rows as u64);
    } else if let Ok(total) = v.file.total_lines() {
        if v.wrap {
            let cols = v.cols.max(1);
            v.top = total.saturating_sub(1);
            v.top_seg = line_segs(v, v.top, cols).saturating_sub(1);
        } else {
            v.top = total.saturating_sub(rows);
        }
    }
}

/// Take the viewer where a goto input says. The three forms - a line,
/// a byte offset, a share of the file - are told apart by how the
/// number is written, so there is one field rather than a radio.
fn viewer_goto(v: &mut Viewer, input: &str) {
    let Some(goto) = rcmd_core::view::parse_goto(input) else {
        v.note = Some(" not a line, offset (0x1f or 31b) or percent ".into());
        return;
    };
    match v.file.goto_line(goto) {
        Ok(line) => {
            v.top = line;
            v.top_seg = 0;
            v.found = None;
            // the hex view goes to the byte itself: an offset names it,
            // a line or a percentage names where that line starts.
            // `hex_top` counts rows of sixteen, not bytes.
            let offset = match goto {
                rcmd_core::view::Goto::Offset(offset) => offset.min(v.file.size),
                _ => v.file.offset_of_line(line).unwrap_or(0),
            };
            let cap = v.file.size.div_ceil(16).saturating_sub(v.rows as u64);
            v.hex_top = (offset / 16).min(cap);
            if v.hex_edit {
                v.hex_cursor = offset.min(v.file.size.saturating_sub(1));
                v.hex_low = false;
            }
        }
        Err(err) => v.note = Some(format!(" {err} ")),
    }
}

pub(super) fn viewer_search(v: &mut Viewer, from: usize, is_next: bool) {
    viewer_search_way(v, from, is_next, false);
}

/// ...the other way from the one the dialog asked: `N` after `n`.
fn viewer_search_way(v: &mut Viewer, from: usize, is_next: bool, flip: bool) {
    if v.hex {
        return viewer_search_hex(v, is_next, flip);
    }
    // in nroff mode the search runs over what the overstrikes spell,
    // which is what is on the screen to be looked for
    let mut search = Search {
        nroff: v.nroff,
        ..v.search.to_search()
    };
    search.backwards ^= flip;
    let mut found = v.file.find(from, &search);
    // past the last hit, round to the other end once, as less does
    let mut wrapped = false;
    if is_next && matches!(found, Ok(None)) {
        let restart = if search.backwards {
            v.file.total_lines().unwrap_or(0).saturating_sub(1)
        } else {
            0
        };
        found = v.file.find(restart, &search);
        wrapped = true;
    }
    match found {
        Ok(Some(idx)) => {
            v.found = Some(idx);
            v.hex_hit = None;
            v.top = idx.saturating_sub(2);
            v.top_seg = 0;
            if wrapped {
                v.note = Some(" search wrapped around ".into());
            } else if !is_next {
                v.note = match_count(v, &search);
            }
        }
        Ok(None) => not_found(v, is_next),
        Err(err) => v.note = Some(format!(" {err} ")),
    }
}

/// How many lines the search matches, said once when it first finds
/// one - for a file small enough to read through without making the
/// search itself wait.
fn match_count(v: &mut Viewer, search: &Search) -> Option<String> {
    const COUNTABLE: u64 = 32 * 1024 * 1024;
    if v.file.size > COUNTABLE {
        return None;
    }
    let count = v.file.count_matching(search).ok()?;
    Some(match count {
        1 => " 1 line matches ".into(),
        n => format!(" {n} lines match - n next, N previous "),
    })
}

/// A search from the hex view stays in it: the hit is a byte range,
/// shown where it is, rather than a line in a text view the search
/// used to switch to. It starts at the cursor, or the top of the view,
/// and "next" steps past the last hit whichever way it goes.
fn viewer_search_hex(v: &mut Viewer, is_next: bool, flip: bool) {
    let mut search = v.search.to_search();
    search.backwards ^= flip;
    let from = match v.hex_hit {
        Some((at, _)) if is_next && !search.backwards => at + 1,
        Some((at, _)) if is_next => at,
        _ if v.hex_edit => v.hex_cursor,
        _ => v.hex_top * 16,
    };
    match v.file.find_offset(from, &search) {
        Ok(Some((at, len))) => {
            v.hex_hit = Some((at, len));
            v.found = v.file.line_at_offset(at).ok();
            if let Some(line) = v.found {
                v.top = line.saturating_sub(2);
                v.top_seg = 0;
            }
            if v.hex_edit {
                v.hex_cursor = at;
                v.hex_low = false;
            }
            // a couple of rows of context above, as the text view has
            let row = at / 16;
            let rows = v.rows.max(1) as u64;
            if row < v.hex_top || row >= v.hex_top + rows {
                v.hex_top = row.saturating_sub(2.min(rows - 1));
            }
        }
        Ok(None) => not_found(v, is_next),
        Err(err) => v.note = Some(format!(" {err} ")),
    }
}

fn not_found(v: &mut Viewer, is_next: bool) {
    v.found = None;
    v.hex_hit = None;
    v.note = Some(
        if is_next {
            " no more matches "
        } else {
            " not found "
        }
        .into(),
    );
}
