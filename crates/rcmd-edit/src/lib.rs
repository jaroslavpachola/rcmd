//! The internal editor core: a ropey text buffer with cursor, selection,
//! unlimited undo/redo, regex search and atomic save. TUI-free - the
//! frontend renders lines and maps keys; everything stateful lives here.
//!
//! Scope (per PLAN2 P4): no multi-cursor, no LSP, no splits. Files are
//! UTF-8 or a codepage the user picks, with CRLF detected on load and
//! restored on save. Bytes that do not decode show as U+FFFD, and a
//! save over the file they came from is refused, as is one that would
//! need a character the codepage does not have.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use ropey::Rope;

#[cfg(feature = "syntax")]
mod highlight;
#[cfg(feature = "syntax")]
pub use highlight::Highlighter;

/// Stub so the frontend compiles identically without the feature.
#[cfg(not(feature = "syntax"))]
pub struct Highlighter;

/// Without the feature there are no syntaxes to pick from.
#[cfg(not(feature = "syntax"))]
pub fn syntax_names() -> Vec<&'static str> {
    Vec::new()
}

#[cfg(feature = "syntax")]
pub use highlight::{
    set_syntax_theme, set_user_syntax_dir, syntax_names, syntax_theme_names, user_syntax_warning,
};

/// Without the feature nothing is coloured, so any theme will do.
#[cfg(not(feature = "syntax"))]
pub fn set_syntax_theme(_name: Option<&str>) -> Result<(), String> {
    Ok(())
}

#[cfg(not(feature = "syntax"))]
pub fn syntax_theme_names() -> Vec<&'static str> {
    Vec::new()
}

/// Without the feature there is nowhere to put user syntax files.
#[cfg(not(feature = "syntax"))]
pub fn set_user_syntax_dir(_dir: std::path::PathBuf) {}

#[cfg(not(feature = "syntax"))]
pub fn user_syntax_warning() -> Option<String> {
    None
}

#[cfg(not(feature = "syntax"))]
impl Highlighter {
    pub fn new(_path: &Path, _len_bytes: usize) -> Option<Highlighter> {
        None
    }

    pub fn by_name(_name: &str) -> Option<Highlighter> {
        None
    }

    pub fn syntax_name(&self) -> &'static str {
        ""
    }

    pub fn invalidate_from(&mut self, _line: usize) {}

    pub fn range_spans<S: LineSource>(
        &mut self,
        _src: &mut S,
        _start: usize,
        count: usize,
    ) -> Vec<Vec<(usize, usize, [u8; 3])>> {
        vec![Vec::new(); count]
    }
}

/// The editing preferences mc keeps in its editor options dialog. They
/// change what a key does rather than what the buffer holds, so they
/// live beside the buffer rather than in the frontend that draws it.
#[derive(Debug, Clone, Copy)]
pub struct Prefs {
    /// Columns between tab stops - what a tab is worth on screen, and
    /// how far one Tab key gets you when it is filled with spaces.
    pub tab_size: usize,
    /// Tab inserts spaces up to the next stop instead of a tab.
    pub fill_tabs: bool,
    /// Enter copies the current line's leading whitespace.
    pub auto_indent: bool,
    /// Inside leading whitespace, Backspace takes the whole tab stop
    /// rather than one space of it.
    pub backspace_tabs: bool,
    /// Keep the previous contents as `file~` on every save - mc's
    /// "Do backups", with mc's `~` suffix.
    pub backup: bool,
    /// Take the blanks off the ends of lines when saving.
    pub trim_trailing: bool,
    /// End the file with a newline when saving, if it has text and
    /// does not.
    pub final_newline: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        // mc's defaults: eight-wide tabs, real tabs, autoindent on,
        // backspace one column at a time
        Prefs {
            tab_size: 8,
            fill_tabs: false,
            auto_indent: true,
            backspace_tabs: false,
            backup: false,
            trim_trailing: false,
            final_newline: false,
        }
    }
}

/// Screen column of character `col` of `text`, with tabs running to
/// `tab`-wide stops. The one place that decides what a tab is worth.
pub fn screen_col(text: &str, col: usize, tab: usize) -> usize {
    let tab = tab.max(1);
    let mut scol = 0usize;
    for c in text.chars().take(col) {
        scol += cell_width(c, scol, tab);
    }
    scol
}

/// How many cells a character takes at screen column `scol`: a tab to
/// the next stop, a control character one (it is drawn as a dot), a
/// wide CJK or emoji character two, a combining mark none.
pub fn cell_width(c: char, scol: usize, tab: usize) -> usize {
    match c {
        '\t' => tab - scol % tab,
        c if (c as u32) < 0x20 => 1,
        c => unicode_width::UnicodeWidthChar::width(c).unwrap_or(1),
    }
}

/// The inverse: which character's cell covers screen column `target`.
pub fn col_at_screen(text: &str, target: usize, tab: usize) -> usize {
    let tab = tab.max(1);
    let mut scol = 0usize;
    for (i, c) in text.chars().enumerate() {
        let width = cell_width(c, scol, tab);
        if width > 0 && scol + width > target {
            return i;
        }
        scol += width;
    }
    text.chars().count()
}

/// Cursor / selection position: line and column in characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pos {
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct Match {
    pub pos: Pos,
    /// Length in characters (may be 0 for an empty regex match).
    pub len: usize,
}

/// One atomic buffer change: at `at`, `removed` was replaced by
/// `inserted`. Reverting swaps the two.
struct Edit {
    at: usize,
    removed: String,
    inserted: String,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Kind {
    Type,
    Backspace,
    Delete,
    Other,
}

struct EditGroup {
    id: u64,
    kind: Kind,
    edits: Vec<Edit>,
    before: Pos,
    after: Pos,
}

pub struct Editor {
    rope: Rope,
    /// The text as it was opened or last saved - what the gutter marks
    /// changed lines against. A rope clone shares its chunks, so this
    /// costs nothing until the text moves away from it.
    saved: Rope,
    /// Bumped by every change to the text or to `saved`: how a caller
    /// tells that what it worked out from them is stale.
    revision: u64,
    pub path: PathBuf,
    /// The codepage the file was read in and will be written back in;
    /// None = UTF-8, which is what everything is unless it is old.
    pub charset: Option<&'static encoding_rs::Encoding>,
    /// The bytes on disk did not all decode in [`charset`](Self::charset)
    /// (UTF-8 when it is `None`): the buffer shows U+FFFD where they
    /// were, and a save over the file would write that instead of them.
    pub lossy: bool,
    crlf: bool,
    pub cursor: Pos,
    desired_col: usize,
    /// Selection anchor; `sticky` keeps it through plain movement (F3
    /// marking), otherwise unshifted movement drops it.
    anchor: Option<Pos>,
    sticky: bool,
    undo: Vec<EditGroup>,
    redo: Vec<EditGroup>,
    next_id: u64,
    /// Undo-group id the file was last saved at (0 = pristine).
    saved_id: u64,
    /// While a batch runs, the group its edits all go into: `Some(None)`
    /// until the first edit makes one.
    batch: Option<Option<u64>>,
    /// The file's modification time as it was read or last written, to
    /// tell a change made by someone else before it is saved over.
    disk_mtime: Option<std::time::SystemTime>,
    clipboard: String,
    pub search: String,
    pub prefs: Prefs,
}

impl Editor {
    pub fn open(path: &Path) -> io::Result<Editor> {
        Editor::open_in(path, None)
    }

    /// ...in a given codepage, which is what mc's "Select codepage"
    /// asks for: the bytes on disk do not say what they mean.
    pub fn open_in(
        path: &Path,
        charset: Option<&'static encoding_rs::Encoding>,
    ) -> io::Result<Editor> {
        let bytes = std::fs::read(path)?;
        // a NUL in the first 8 KiB, the test diff and git make
        // (rcmd_core::diff::BINARY_SNIFF, which this crate does not see)
        const BINARY_SNIFF: usize = 8192;
        if bytes[..bytes.len().min(BINARY_SNIFF)].contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "binary file - use the F3 viewer",
            ));
        }
        let (text, lossy) = match charset {
            None => match String::from_utf8(bytes) {
                Ok(text) => (text, false),
                Err(err) => (String::from_utf8_lossy(err.as_bytes()).into_owned(), true),
            },
            Some(enc) => {
                let (text, _, malformed) = enc.decode(&bytes);
                (text.into_owned(), malformed)
            }
        };
        // CRLF only when every line break is one: a file with both kinds
        // keeps its bytes as they are, rather than every LF line coming
        // back as CRLF on the first save
        let breaks = text.matches('\n').count();
        let crlf = breaks > 0 && text.matches("\r\n").count() == breaks;
        let rope = if crlf {
            Rope::from_str(&text.replace("\r\n", "\n"))
        } else {
            Rope::from_str(&text)
        };
        let mut ed = Editor::with_rope(rope, path.to_path_buf(), crlf);
        ed.charset = charset;
        ed.lossy = lossy;
        ed.disk_mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        Ok(ed)
    }

    /// New empty buffer for a file that does not exist yet.
    pub fn create(path: &Path) -> Editor {
        Editor::with_rope(Rope::new(), path.to_path_buf(), false)
    }

    fn with_rope(rope: Rope, path: PathBuf, crlf: bool) -> Editor {
        Editor {
            saved: rope.clone(),
            revision: 0,
            rope,
            path,
            charset: None,
            lossy: false,
            crlf,
            cursor: Pos { line: 0, col: 0 },
            desired_col: 0,
            anchor: None,
            sticky: false,
            undo: Vec::new(),
            redo: Vec::new(),
            next_id: 1,
            saved_id: 0,
            batch: None,
            disk_mtime: None,
            clipboard: String::new(),
            search: String::new(),
            prefs: Prefs::default(),
        }
    }

    /// Atomic save: write to a temp file next to the target, keep the
    /// original permissions and owner, rename over. Symlinks are
    /// followed. A file a rename would change the identity of - one with
    /// other hard links, or whose owner the temp file cannot be given -
    /// is written in place instead, from a buffer encoded whole first,
    /// so a codepage error still leaves it untouched.
    pub fn save(&mut self) -> io::Result<()> {
        if self.lossy {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "its bytes did not all decode, and would be saved as U+FFFD",
            ));
        }
        if self.prefs.trim_trailing || self.prefs.final_newline {
            self.tidy();
        }
        let target = std::fs::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone());
        let dir = target.parent().unwrap_or_else(|| Path::new("."));
        let name = target.file_name().unwrap_or_default().to_string_lossy();
        // the backup is of what is on disk now, so it is taken before
        // anything is written - and a missing target has nothing to
        // back up, which is not a failure to save
        if self.prefs.backup && target.exists() {
            write_backup(dir, &name, &target)?;
        }
        let meta = std::fs::metadata(&target).ok();
        let (tmp, file) = temp_beside(dir, &name, &target)?;
        let in_place = meta
            .as_ref()
            .is_some_and(|meta| !renaming_keeps(&file, meta));
        let result = match in_place {
            true => {
                drop(file);
                let _ = std::fs::remove_file(&tmp);
                self.write_in_place(&target)
            }
            false => (|| -> io::Result<()> {
                let mut out = io::BufWriter::new(file);
                self.render(&mut out)?;
                out.flush()?;
                if let Some(meta) = &meta {
                    let _ = std::fs::set_permissions(&tmp, meta.permissions());
                }
                // on disk before the rename, or a crash can leave the name
                // pointing at a file the data never reached
                out.get_ref().sync_all()?;
                std::fs::rename(&tmp, &target)
            })(),
        };
        if result.is_err() {
            if !in_place {
                let _ = std::fs::remove_file(&tmp);
            }
        } else {
            self.saved_id = self.top_id();
            self.saved = self.rope.clone();
            self.revision += 1;
            self.disk_mtime = std::fs::metadata(&target).and_then(|m| m.modified()).ok();
        }
        result
    }

    /// The buffer as it goes to disk: line breaks as the file had them,
    /// in its codepage.
    fn render(&self, out: &mut dyn io::Write) -> io::Result<()> {
        // a chunk boundary can fall inside a character sequence the
        // codepage encodes as a unit, so the encoder is handed whole
        // chunks and never half of one
        let write = |out: &mut dyn io::Write, text: &str| -> io::Result<()> {
            match self.charset {
                None => out.write_all(text.as_bytes()),
                Some(enc) => {
                    // encoding_rs writes what the codepage lacks as an
                    // HTML reference, and only says so in this flag
                    let (bytes, _, unmappable) = enc.encode(text);
                    if unmappable {
                        return Err(unmappable_in(enc, text));
                    }
                    out.write_all(&bytes)
                }
            }
        };
        for chunk in self.rope.chunks() {
            if self.crlf {
                let mut rest = chunk;
                while let Some(i) = rest.find('\n') {
                    write(out, &rest[..i])?;
                    out.write_all(b"\r\n")?;
                    rest = &rest[i + 1..];
                }
                write(out, rest)?;
            } else {
                write(out, chunk)?;
            }
        }
        Ok(())
    }

    /// Overwrite `target` itself: every byte is rendered before the file
    /// is opened, so only a failing disk can leave it half written.
    fn write_in_place(&self, target: &Path) -> io::Result<()> {
        let mut bytes = Vec::new();
        self.render(&mut bytes)?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(target)?;
        file.write_all(&bytes)?;
        file.sync_all()
    }

    /// Save under another name, which is this buffer's name from then
    /// on. On failure the old name stays.
    pub fn save_as(&mut self, path: &Path) -> io::Result<()> {
        // a buffer that did not decode may be written somewhere else -
        // the file it came from keeps its bytes - but not over that file
        let same = |a: &Path, b: &Path| {
            std::fs::canonicalize(a)
                .ok()
                .is_some_and(|a| std::fs::canonicalize(b).ok() == Some(a))
        };
        let lossy = self.lossy;
        self.lossy = lossy && same(path, &self.path);
        let old = std::mem::replace(&mut self.path, path.to_path_buf());
        let result = self.save();
        if result.is_err() {
            self.path = old;
            self.lossy = lossy;
        }
        result
    }

    /// Whether the file on disk was changed by someone else since it was
    /// read or last saved - what a save would silently overwrite.
    pub fn changed_on_disk(&self) -> bool {
        let now = std::fs::metadata(&self.path)
            .and_then(|m| m.modified())
            .ok();
        self.disk_mtime.is_some() && now.is_some() && now != self.disk_mtime
    }

    /// Run `f` with every edit it makes going into one undo group, so a
    /// Replace All or a block indent is one Ctrl+Z and not a hundred.
    pub fn batch<R>(&mut self, f: impl FnOnce(&mut Editor) -> R) -> R {
        let outer = self.batch.replace(None);
        let out = f(self);
        self.batch = outer;
        out
    }

    fn top_id(&self) -> u64 {
        self.undo.last().map(|g| g.id).unwrap_or(0)
    }

    /// What the prefs ask of a file on its way to disk - trailing
    /// blanks off, a final newline on - as one undo step, so what the
    /// save changed is one Ctrl+Z away. True = something changed.
    pub fn tidy(&mut self) -> bool {
        let (trim, final_nl) = (self.prefs.trim_trailing, self.prefs.final_newline);
        let cursor = self.cursor;
        let changed = self.batch(|ed| {
            let mut changed = false;
            if trim {
                for line in (0..ed.line_count()).rev() {
                    let text = ed.line(line);
                    let kept = text.trim_end_matches([' ', '\t']).chars().count();
                    let len = text.chars().count();
                    if kept < len {
                        let at = ed.char_idx(Pos { line, col: kept });
                        ed.splice(at, len - kept, "", Kind::Other);
                        changed = true;
                    }
                }
            }
            let len = ed.rope.len_chars();
            if final_nl && len > 0 && ed.rope.char(len - 1) != '\n' {
                ed.splice(len, 0, "\n", Kind::Other);
                changed = true;
            }
            changed
        });
        // tidying is not moving: the cursor stays where it was, as far
        // as the line it was on still reaches
        let line = cursor.line.min(self.line_count().saturating_sub(1));
        self.cursor = Pos {
            line,
            col: cursor.col.min(self.line_len(line)),
        };
        self.desired_col = self.cursor.col;
        changed
    }

    /// `LF` or `CRLF`: what the lines end in, and what a save writes.
    pub fn line_ending(&self) -> &'static str {
        if self.crlf { "CRLF" } else { "LF" }
    }

    /// How the file is indented, from its first thousand indented
    /// lines: `Some((false, _))` with tabs, `Some((true, n))` with `n`
    /// spaces a level, `None` when it does not say.
    pub fn guess_indent(&self) -> Option<(bool, usize)> {
        let (mut tabs, mut spaces) = (0usize, 0usize);
        let mut widths = [0usize; 9];
        let mut last = 0usize;
        for line in (0..self.line_count()).take(5000) {
            let text = self.line(line);
            match text.chars().next() {
                Some('\t') => tabs += 1,
                Some(' ') => {
                    let n = text.chars().take_while(|c| *c == ' ').count();
                    // the step from the line above says how wide a level is
                    let step = n.abs_diff(last);
                    if (1..=8).contains(&step) && !text.trim().is_empty() {
                        widths[step] += 1;
                    }
                    spaces += 1;
                    last = n;
                }
                _ => last = 0,
            }
            if tabs + spaces >= 1000 {
                break;
            }
        }
        if tabs + spaces < 3 {
            return None;
        }
        if tabs >= spaces {
            return Some((false, 0));
        }
        let width = [2usize, 4, 8, 3]
            .into_iter()
            .max_by_key(|w| widths[*w])
            .filter(|w| widths[*w] > 0)?;
        Some((true, width))
    }

    pub fn modified(&self) -> bool {
        self.top_id() != self.saved_id
    }

    /// Changes every time the text or its saved copy does.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Every line of the text, and of the text as it was saved, each
    /// without its newline: the two sides of the gutter's diff.
    pub fn lines_and_saved(&self) -> (Vec<String>, Vec<String>) {
        let lines = |rope: &Rope| -> Vec<String> {
            rope.lines()
                .map(|l| {
                    let mut s = l.to_string();
                    if s.ends_with('\n') {
                        s.pop();
                    }
                    s
                })
                .collect()
        };
        (lines(&self.rope), lines(&self.saved))
    }

    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    pub fn line_count(&self) -> usize {
        self.rope.len_lines()
    }

    /// Line content without the trailing newline.
    pub fn line(&self, idx: usize) -> String {
        if idx >= self.rope.len_lines() {
            return String::new();
        }
        let slice = self.rope.line(idx);
        let mut s = slice.to_string();
        if s.ends_with('\n') {
            s.pop();
        }
        s
    }

    pub fn line_len(&self, idx: usize) -> usize {
        if idx >= self.rope.len_lines() {
            return 0;
        }
        let slice = self.rope.line(idx);
        let n = slice.len_chars();
        if n > 0 && slice.char(n - 1) == '\n' {
            n - 1
        } else {
            n
        }
    }

    fn char_idx(&self, pos: Pos) -> usize {
        self.rope.line_to_char(pos.line) + pos.col.min(self.line_len(pos.line))
    }

    pub fn pos_at(&self, idx: usize) -> Pos {
        let line = self.rope.char_to_line(idx);
        Pos {
            line,
            col: idx - self.rope.line_to_char(line),
        }
    }

    // ----- selection ------------------------------------------------

    /// Ordered selection range in char indices, when non-empty.
    pub fn sel_range(&self) -> Option<(usize, usize)> {
        let anchor = self.anchor?;
        let a = self.char_idx(anchor);
        let b = self.char_idx(self.cursor);
        if a == b {
            None
        } else {
            Some((a.min(b), a.max(b)))
        }
    }

    /// Selection clipped to one line, as char columns, for rendering.
    pub fn sel_on_line(&self, line: usize) -> Option<(usize, usize)> {
        let (a, b) = self.sel_range()?;
        let start = self.rope.line_to_char(line);
        let end = start + self.rope.line(line).len_chars();
        if b <= start || a >= end {
            return None;
        }
        Some((a.max(start) - start, b.min(end) - start))
    }

    pub fn has_selection(&self) -> bool {
        self.sel_range().is_some()
    }

    /// First and last line touched by the selection.
    pub fn sel_line_range(&self) -> Option<(usize, usize)> {
        let (a, b) = self.sel_range()?;
        Some((self.pos_at(a).line, self.pos_at(b).line))
    }

    /// F3-style mark: set the anchor (kept through plain movement) or
    /// clear it.
    pub fn toggle_mark(&mut self) {
        if self.anchor.is_some() {
            self.anchor = None;
            self.sticky = false;
        } else {
            self.anchor = Some(self.cursor);
            self.sticky = true;
        }
    }

    pub fn clear_selection(&mut self) {
        self.anchor = None;
        self.sticky = false;
    }

    pub fn select_all(&mut self) {
        self.anchor = Some(Pos { line: 0, col: 0 });
        self.sticky = true;
        self.cursor = self.pos_at(self.rope.len_chars());
        self.desired_col = self.cursor.col;
    }

    pub fn selected_text(&self) -> Option<String> {
        let (a, b) = self.sel_range()?;
        Some(self.rope.slice(a..b).to_string())
    }

    // ----- movement -------------------------------------------------

    fn place(&mut self, pos: Pos, select: bool, keep_desired: bool) {
        if select {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else if !self.sticky {
            self.anchor = None;
        }
        self.cursor = pos;
        if !keep_desired {
            self.desired_col = pos.col;
        }
    }

    /// The column where the character a person sees before `col` on
    /// `line` starts: an accent goes with its letter, a flag is one.
    fn grapheme_left(&self, line: usize, col: usize) -> usize {
        use unicode_segmentation::UnicodeSegmentation;
        let text = self.line(line);
        let at = text.char_indices().nth(col).map_or(text.len(), |(i, _)| i);
        let start = text[..at]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i);
        col - text[start..at].chars().count()
    }

    /// The column where the character a person sees at `col` ends.
    fn grapheme_right(&self, line: usize, col: usize) -> usize {
        use unicode_segmentation::UnicodeSegmentation;
        let text = self.line(line);
        let at = text.char_indices().nth(col).map_or(text.len(), |(i, _)| i);
        col + text[at..]
            .graphemes(true)
            .next()
            .map_or(0, |g| g.chars().count())
    }

    /// `col`, moved back to the start of the character it is inside of.
    fn snap(&self, line: usize, col: usize) -> usize {
        if col == 0 || col >= self.line_len(line) {
            return col;
        }
        // to the end of the character it is in, then back to its start
        self.grapheme_left(line, self.grapheme_right(line, col))
    }

    pub fn move_left(&mut self, select: bool) {
        let pos = if self.cursor.col > 0 {
            Pos {
                line: self.cursor.line,
                col: self.grapheme_left(self.cursor.line, self.cursor.col),
            }
        } else if self.cursor.line > 0 {
            Pos {
                line: self.cursor.line - 1,
                col: self.line_len(self.cursor.line - 1),
            }
        } else {
            self.cursor
        };
        self.place(pos, select, false);
    }

    pub fn move_right(&mut self, select: bool) {
        let len = self.line_len(self.cursor.line);
        let pos = if self.cursor.col < len {
            Pos {
                line: self.cursor.line,
                col: self
                    .grapheme_right(self.cursor.line, self.cursor.col)
                    .min(len),
            }
        } else if self.cursor.line + 1 < self.line_count() {
            Pos {
                line: self.cursor.line + 1,
                col: 0,
            }
        } else {
            self.cursor
        };
        self.place(pos, select, false);
    }

    pub fn move_vert(&mut self, delta: isize, select: bool) {
        let line = self
            .cursor
            .line
            .saturating_add_signed(delta)
            .min(self.line_count().saturating_sub(1));
        let col = self.snap(line, self.desired_col.min(self.line_len(line)));
        self.place(Pos { line, col }, select, true);
    }

    pub fn move_home(&mut self, select: bool) {
        // smart home: first non-blank, then column 0
        let text = self.line(self.cursor.line);
        let indent = text.chars().take_while(|c| c.is_whitespace()).count();
        let col = if self.cursor.col == indent { 0 } else { indent };
        self.place(
            Pos {
                line: self.cursor.line,
                col,
            },
            select,
            false,
        );
    }

    pub fn move_end(&mut self, select: bool) {
        self.place(
            Pos {
                line: self.cursor.line,
                col: self.line_len(self.cursor.line),
            },
            select,
            false,
        );
    }

    pub fn move_top(&mut self, select: bool) {
        self.place(Pos { line: 0, col: 0 }, select, false);
    }

    pub fn move_bottom(&mut self, select: bool) {
        let pos = self.pos_at(self.rope.len_chars());
        self.place(pos, select, false);
    }

    pub fn move_word(&mut self, forward: bool, select: bool) {
        let mut idx = self.char_idx(self.cursor);
        let len = self.rope.len_chars();
        let word = |c: char| c.is_alphanumeric() || c == '_';
        if forward {
            while idx < len && word(self.rope.char(idx)) {
                idx += 1;
            }
            while idx < len && !word(self.rope.char(idx)) {
                idx += 1;
            }
        } else {
            while idx > 0 && !word(self.rope.char(idx - 1)) {
                idx -= 1;
            }
            while idx > 0 && word(self.rope.char(idx - 1)) {
                idx -= 1;
            }
        }
        let pos = self.pos_at(idx);
        self.place(pos, select, false);
    }

    pub fn goto(&mut self, pos: Pos, select: bool) {
        let line = pos.line.min(self.line_count().saturating_sub(1));
        let col = pos.col.min(self.line_len(line));
        self.place(Pos { line, col }, select, false);
    }

    // ----- editing --------------------------------------------------

    /// The single mutation primitive: replace `remove_chars` characters
    /// at `at` with `insert`, recording one undoable edit.
    fn splice(&mut self, at: usize, remove_chars: usize, insert: &str, kind: Kind) {
        let before = self.cursor;
        let removed = self.rope.slice(at..at + remove_chars).to_string();
        self.rope.remove(at..at + remove_chars);
        self.rope.insert(at, insert);
        self.revision += 1;
        let after = self.pos_at(at + insert.chars().count());
        self.cursor = after;
        self.desired_col = after.col;
        self.anchor = None;
        self.sticky = false;
        self.redo.clear();

        // coalesce bursts of typing / deleting into one undo step - but
        // never into the group the file was saved at, or the save point
        // moves with the typing and the buffer never looks modified
        let saved_id = self.saved_id;
        if kind != Kind::Other
            && self.batch.is_none()
            && let Some(group) = self.undo.last_mut()
            && group.id != saved_id
            && group.kind == kind
            && group.edits.len() == 1
        {
            let last = &mut group.edits[0];
            let merged = match kind {
                Kind::Type
                    if removed.is_empty()
                        && !insert.contains('\n')
                        && last.inserted.chars().count() < 64
                        && last.at + last.inserted.chars().count() == at =>
                {
                    last.inserted.push_str(insert);
                    true
                }
                Kind::Backspace
                    if insert.is_empty()
                        && !removed.contains('\n')
                        && last.inserted.is_empty()
                        && at + remove_chars == last.at =>
                {
                    last.at = at;
                    last.removed = format!("{removed}{}", last.removed);
                    true
                }
                Kind::Delete
                    if insert.is_empty()
                        && !removed.contains('\n')
                        && last.inserted.is_empty()
                        && at == last.at =>
                {
                    last.removed.push_str(&removed);
                    true
                }
                _ => false,
            };
            if merged {
                group.after = after;
                return;
            }
        }
        // inside a batch, the batch's group takes every edit
        if let Some(Some(id)) = self.batch
            && let Some(group) = self.undo.last_mut()
            && group.id == id
        {
            group.edits.push(Edit {
                at,
                removed,
                inserted: insert.to_string(),
            });
            group.after = after;
            return;
        }
        let id = self.next_id;
        self.next_id += 1;
        if let Some(batch) = self.batch.as_mut() {
            *batch = Some(id);
        }
        self.undo.push(EditGroup {
            id,
            kind,
            edits: vec![Edit {
                at,
                removed,
                inserted: insert.to_string(),
            }],
            before,
            after,
        });
    }

    /// Type `text`, replacing the selection if there is one.
    pub fn insert(&mut self, text: &str) {
        let kind = if text.chars().count() == 1 && !text.contains('\n') {
            Kind::Type
        } else {
            Kind::Other
        };
        match self.sel_range() {
            Some((a, b)) => self.splice(a, b - a, text, Kind::Other),
            None => self.splice(self.char_idx(self.cursor), 0, text, kind),
        }
    }

    /// Enter: newline plus the current line's leading whitespace,
    /// unless autoindent is switched off.
    pub fn newline(&mut self) {
        let indent: String = if self.sel_range().is_some() || !self.prefs.auto_indent {
            String::new()
        } else {
            self.line(self.cursor.line)
                .chars()
                .take(self.cursor.col)
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect()
        };
        self.insert(&format!("\n{indent}"));
    }

    /// Tab: a tab character, or spaces up to the next stop where tabs
    /// are filled with spaces - the point of the option being that the
    /// file has no tabs in it, not that Tab moves a fixed distance. With
    /// lines selected, every one of them is indented instead of the
    /// selection being replaced by a tab.
    pub fn insert_tab(&mut self) {
        if let Some((first, last)) = self.sel_line_range()
            && first != last
        {
            return self.indent_lines(first, last, true);
        }
        if !self.prefs.fill_tabs {
            self.insert("\t");
            return;
        }
        let tab = self.prefs.tab_size.max(1);
        let at = screen_col(&self.line(self.cursor.line), self.cursor.col, tab);
        self.insert(&" ".repeat(tab - at % tab));
    }

    /// Shift+Tab: one indent level off the selected lines, or off the
    /// cursor's line.
    pub fn unindent(&mut self) {
        let (first, last) = self
            .sel_line_range()
            .unwrap_or((self.cursor.line, self.cursor.line));
        self.indent_lines(first, last, false);
    }

    /// One indent level on (or off) lines `first..=last`, as one undo
    /// step, the selection kept over the same lines.
    fn indent_lines(&mut self, first: usize, last: usize, add: bool) {
        let tab = self.prefs.tab_size.max(1);
        let unit = if self.prefs.fill_tabs {
            " ".repeat(tab)
        } else {
            "\t".to_string()
        };
        let (anchor, sticky) = (self.anchor, self.sticky);
        self.batch(|ed| {
            for line in first..=last {
                let text = ed.line(line);
                if text.is_empty() && add {
                    continue;
                }
                let at = ed.char_idx(Pos { line, col: 0 });
                if add {
                    ed.splice(at, 0, &unit, Kind::Other);
                } else {
                    // a tab, or up to a tab stop's worth of spaces
                    let strip = match text.chars().next() {
                        Some('\t') => 1,
                        _ => text.chars().take(tab).take_while(|c| *c == ' ').count(),
                    };
                    if strip > 0 {
                        ed.splice(at, strip, "", Kind::Other);
                    }
                }
            }
        });
        // splice drops the selection; indenting it is not moving it
        if first != last {
            self.anchor = anchor.map(|_| Pos {
                line: first,
                col: 0,
            });
            self.sticky = sticky;
            self.cursor = Pos {
                line: last,
                col: self.line_len(last),
            };
        }
    }

    /// The bracket matching the one at the cursor (or just before it),
    /// counting nesting, within the buffer. `None` when the cursor is on
    /// no bracket or it is unmatched.
    pub fn matching_bracket(&self) -> Option<Pos> {
        let pairs = [('(', ')'), ('[', ']'), ('{', '}'), ('<', '>')];
        let here = self.char_idx(self.cursor);
        let char_at = |i: usize| (i < self.rope.len_chars()).then(|| self.rope.char(i));
        let (at, c) = [Some(here), here.checked_sub(1)]
            .into_iter()
            .flatten()
            .find_map(|i| {
                let c = char_at(i)?;
                pairs
                    .iter()
                    .any(|(o, e)| c == *o || c == *e)
                    .then_some((i, c))
            })?;
        let (open, close, forward) = pairs.iter().find_map(|&(o, e)| {
            (c == o)
                .then_some((o, e, true))
                .or((c == e).then_some((o, e, false)))
        })?;
        let mut depth = 0usize;
        let len = self.rope.len_chars();
        let mut i = at;
        loop {
            let c = self.rope.char(i);
            if c == open {
                depth = if forward {
                    depth + 1
                } else {
                    depth.checked_sub(1)?
                };
            } else if c == close {
                depth = if forward {
                    depth.checked_sub(1)?
                } else {
                    depth + 1
                };
            }
            if depth == 0 {
                return Some(self.pos_at(i));
            }
            if forward {
                i += 1;
                if i >= len {
                    return None;
                }
            } else {
                i = i.checked_sub(1)?;
            }
        }
    }

    /// The word the cursor is at the end of, for completion.
    pub fn word_before_cursor(&self) -> String {
        let line = self.line(self.cursor.line);
        let head: Vec<char> = line.chars().take(self.cursor.col).collect();
        let start = head
            .iter()
            .rposition(|c| !(c.is_alphanumeric() || *c == '_'))
            .map_or(0, |i| i + 1);
        head[start..].iter().collect()
    }

    /// Every other word in the buffer that starts with `prefix`, nearest
    /// the cursor first - mc's word completion.
    pub fn completions(&self, prefix: &str) -> Vec<String> {
        if prefix.is_empty() {
            return Vec::new();
        }
        let mut seen = std::collections::HashSet::new();
        let mut found: Vec<(usize, String)> = Vec::new();
        let here = self.cursor.line;
        for line in 0..self.line_count() {
            let text = self.line(line);
            for word in text.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
                if word.len() > prefix.len()
                    && word.starts_with(prefix)
                    && seen.insert(word.to_string())
                {
                    found.push((line.abs_diff(here), word.to_string()));
                }
            }
        }
        found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        found.into_iter().map(|(_, w)| w).collect()
    }

    pub fn backspace(&mut self) {
        if let Some((a, b)) = self.sel_range() {
            self.splice(a, b - a, "", Kind::Other);
            return;
        }
        let at = self.char_idx(self.cursor);
        if at == 0 {
            return;
        }
        // "backspace through tabs": inside an indent made of spaces one
        // press takes the whole stop, which is what makes space indents
        // behave like the tabs they stand in for
        if self.prefs.backspace_tabs && self.cursor.col > 0 {
            let line = self.line(self.cursor.line);
            let before = line.chars().take(self.cursor.col).count();
            if line.chars().take(self.cursor.col).all(|c| c == ' ') {
                let tab = self.prefs.tab_size.max(1);
                let back = match before % tab {
                    0 => tab,
                    rest => rest,
                }
                .min(before);
                if back > 1 {
                    self.splice(at - back, back, "", Kind::Backspace);
                    return;
                }
            }
        }
        // a letter with its accents, a flag, an emoji family: one
        // press takes what a person sees as one character
        let back = match self.cursor.col {
            0 => 1,
            col => col - self.grapheme_left(self.cursor.line, col),
        };
        self.splice(at - back, back, "", Kind::Backspace);
    }

    pub fn delete_forward(&mut self) {
        if let Some((a, b)) = self.sel_range() {
            self.splice(a, b - a, "", Kind::Other);
            return;
        }
        let at = self.char_idx(self.cursor);
        if at < self.rope.len_chars() {
            let (line, col) = (self.cursor.line, self.cursor.col);
            let n = match col < self.line_len(line) {
                true => self.grapheme_right(line, col) - col,
                false => 1, // the line break
            };
            self.splice(at, n.max(1), "", Kind::Delete);
        }
    }

    /// F8: delete the selection, or the whole current line.
    pub fn delete_selection_or_line(&mut self) {
        if let Some((a, b)) = self.sel_range() {
            self.splice(a, b - a, "", Kind::Other);
            return;
        }
        let start = self.rope.line_to_char(self.cursor.line);
        let len = self.rope.line(self.cursor.line).len_chars();
        if len > 0 || start > 0 {
            // a lone last line without newline: eat the newline before it
            let (at, n) = if len == 0 {
                (start - 1, 1)
            } else {
                (start, len)
            };
            self.splice(at, n, "", Kind::Other);
        }
    }

    pub fn copy(&mut self) {
        if let Some(text) = self.selected_text() {
            self.clipboard = text;
        }
    }

    pub fn cut(&mut self) {
        if let Some((a, b)) = self.sel_range() {
            self.clipboard = self.rope.slice(a..b).to_string();
            self.splice(a, b - a, "", Kind::Other);
        }
    }

    pub fn paste(&mut self) {
        if self.clipboard.is_empty() {
            return;
        }
        let text = self.clipboard.clone();
        self.insert(&text);
    }

    /// What copy or cut last took, for a frontend that mirrors it into
    /// the desktop's clipboard.
    pub fn clipboard(&self) -> &str {
        &self.clipboard
    }

    /// ...and the other way: what the desktop has, so paste inserts it.
    pub fn set_clipboard(&mut self, text: String) {
        self.clipboard = text;
    }

    pub fn has_clipboard(&self) -> bool {
        !self.clipboard.is_empty()
    }

    /// The current line with its newline (a missing final newline is
    /// supplied), for whole-line clipboard ops.
    fn line_for_block(&self) -> (usize, usize, String) {
        let start = self.rope.line_to_char(self.cursor.line);
        let len = self.rope.line(self.cursor.line).len_chars();
        let text = self.rope.slice(start..start + len).to_string();
        (start, len, text)
    }

    /// mcedit F5: duplicate the marked block at the cursor (also
    /// copies it to the clipboard); without a selection, duplicate the
    /// current line.
    pub fn block_copy(&mut self) {
        match self.sel_range() {
            Some((a, b)) => {
                let text = self.rope.slice(a..b).to_string();
                self.clipboard = text.clone();
                self.clear_selection();
                self.splice(b, 0, &text, Kind::Other);
            }
            None => {
                let (start, _, text) = self.line_for_block();
                let block = if text.ends_with('\n') {
                    text
                } else {
                    format!("{text}\n")
                };
                self.clipboard = block.clone();
                self.splice(start, 0, &block, Kind::Other);
            }
        }
    }

    /// mcedit F6: move the marked block to the clipboard (paste drops
    /// it elsewhere); without a selection, take the whole line.
    pub fn block_move(&mut self) {
        if self.sel_range().is_some() {
            self.cut();
            return;
        }
        let (start, len, text) = self.line_for_block();
        if len == 0 {
            if start > 0 {
                // empty last line: eat the newline before it
                self.clipboard = "\n".into();
                self.splice(start - 1, 1, "", Kind::Other);
            }
            return;
        }
        self.clipboard = if text.ends_with('\n') {
            text
        } else {
            format!("{text}\n")
        };
        self.splice(start, len, "", Kind::Other);
    }

    // ----- undo / redo ----------------------------------------------

    pub fn undo(&mut self) -> bool {
        let Some(group) = self.undo.pop() else {
            return false;
        };
        for edit in group.edits.iter().rev() {
            let end = edit.at + edit.inserted.chars().count();
            self.rope.remove(edit.at..end);
            self.rope.insert(edit.at, &edit.removed);
            self.revision += 1;
        }
        self.cursor = group.before;
        self.desired_col = self.cursor.col;
        self.anchor = None;
        self.sticky = false;
        self.redo.push(group);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(group) = self.redo.pop() else {
            return false;
        };
        for edit in &group.edits {
            let end = edit.at + edit.removed.chars().count();
            self.rope.remove(edit.at..end);
            self.rope.insert(edit.at, &edit.inserted);
            self.revision += 1;
        }
        self.cursor = group.after;
        self.desired_col = self.cursor.col;
        self.anchor = None;
        self.sticky = false;
        self.undo.push(group);
        true
    }

    // ----- search / replace ------------------------------------------

    /// Compile `pattern` with smartcase (case-insensitive unless it has
    /// an uppercase letter).
    pub fn compile(pattern: &str) -> Result<regex::Regex, regex::Error> {
        regex::RegexBuilder::new(pattern)
            .case_insensitive(!pattern.chars().any(char::is_uppercase))
            .build()
    }

    /// First match at or after `start`, wrapping around once.
    pub fn find_from(&self, start: Pos, re: &regex::Regex) -> Option<Match> {
        let lines = self.line_count();
        for step in 0..=lines {
            let line = (start.line + step) % lines;
            let text = self.line(line);
            let from_col = if step == 0 { start.col } else { 0 };
            let from_byte = text
                .char_indices()
                .nth(from_col)
                .map(|(b, _)| b)
                .unwrap_or(text.len());
            // find_at, not find on a slice: the regex sees the whole
            // line, so ^, $ and \b keep their meaning at `from_byte`
            if let Some(m) = re.find_at(&text, from_byte) {
                let col = text[..m.start()].chars().count();
                return Some(Match {
                    pos: Pos { line, col },
                    len: m.as_str().chars().count(),
                });
            }
        }
        // the last step came back round to the start line and searched
        // it from its head: nothing anywhere
        None
    }

    /// The last match starting before `start`, wrapping around once -
    /// the search backwards.
    pub fn find_back(&self, start: Pos, re: &regex::Regex) -> Option<Match> {
        let lines = self.line_count();
        for step in 0..=lines {
            let line = (start.line + 2 * lines - step) % lines;
            let text = self.line(line);
            // the start line counts only what is before the cursor, until
            // the wrap comes back round to it
            let limit = match step {
                0 => text
                    .char_indices()
                    .nth(start.col)
                    .map(|(b, _)| b)
                    .unwrap_or(text.len()),
                _ => text.len() + 1,
            };
            let last = re.find_iter(&text).take_while(|m| m.start() < limit).last();
            if let Some(m) = last {
                return Some(Match {
                    pos: Pos {
                        line,
                        col: text[..m.start()].chars().count(),
                    },
                    len: m.as_str().chars().count(),
                });
            }
        }
        None
    }

    /// Replace one found match with a literal string; cursor lands after
    /// the replacement.
    pub fn replace_match(&mut self, m: Match, replacement: &str) {
        let at = self.char_idx(m.pos);
        self.splice(at, m.len, replacement, Kind::Other);
    }

    /// Replace one found match, expanding `$1`..`$9` and `$0` in the
    /// replacement to the match's capture groups (`$$` = a literal $).
    pub fn replace_match_with_groups(&mut self, m: Match, re: &regex::Regex, replacement: &str) {
        let text = self.line(m.pos.line);
        let from_byte = text
            .char_indices()
            .nth(m.pos.col)
            .map(|(b, _)| b)
            .unwrap_or(text.len());
        let expanded = match re.captures_at(&text, from_byte) {
            // only trust captures for the exact match we highlighted
            Some(caps) if caps.get(0).map(|g| g.start()) == Some(from_byte) => {
                expand_replacement(&caps, replacement)
            }
            _ => replacement.to_string(),
        };
        self.replace_match(m, &expanded);
    }

    /// Replace `first` and every match after it to the end of the
    /// buffer, as one undo step; how many were replaced.
    pub fn replace_all(&mut self, first: Match, re: &regex::Regex, replacement: &str) -> usize {
        self.batch(|ed| {
            let (mut m, mut done) = (first, 0);
            loop {
                ed.replace_match_with_groups(m, re, replacement);
                done += 1;
                if done > 1_000_000 {
                    break;
                }
                // past an empty match by one character, or the search
                // finds it again where its replacement ended
                let mut from = ed.char_idx(ed.cursor);
                if m.len == 0 {
                    if from >= ed.rope.len_chars() {
                        break;
                    }
                    from += 1;
                }
                let from = ed.pos_at(from);
                match ed.find_from(from, re) {
                    Some(next) if next.pos >= from => m = next,
                    _ => break,
                }
            }
            done
        })
    }

    /// Position just past a match - where the next search starts.
    pub fn after_match(&self, m: Match) -> Pos {
        let idx = self.char_idx(m.pos) + m.len.max(1);
        self.pos_at(idx.min(self.rope.len_chars()))
    }
}

/// Anything that can hand the highlighter its lines: the editor's rope
/// or the viewer's lazily-indexed file (hence `&mut self` - lazy
/// sources index on demand).
pub trait LineSource {
    fn line_count(&mut self) -> usize;
    /// Line content including its trailing newline (the syntect syntax
    /// set expects newlines; a missing final one is tolerated).
    fn line_with_nl(&mut self, idx: usize) -> String;
}

impl LineSource for Editor {
    fn line_count(&mut self) -> usize {
        self.rope.len_lines()
    }

    fn line_with_nl(&mut self, idx: usize) -> String {
        self.rope.line(idx).to_string()
    }
}

/// Whether a temp file renamed over a file with `meta` leaves it the
/// same file to everyone else: not when it has other names (a hard
/// link would keep the old text), and not when the temp file cannot be
/// given its owner and group (root saving a user's file made it
/// root's; another user's file in a shared directory became ours).
#[cfg(unix)]
fn renaming_keeps(file: &std::fs::File, meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    if meta.nlink() > 1 {
        return false;
    }
    let Ok(mine) = file.metadata() else {
        return false;
    };
    (mine.uid(), mine.gid()) == (meta.uid(), meta.gid())
        || std::os::unix::fs::fchown(file, Some(meta.uid()), Some(meta.gid())).is_ok()
}

#[cfg(not(unix))]
fn renaming_keeps(_file: &std::fs::File, _meta: &std::fs::Metadata) -> bool {
    true
}

/// `name~` beside `target`, holding what is on disk now. Made fresh and
/// renamed into place, as the save itself is: a copy onto `name~` would
/// write through a symlink someone put down there. A name too long to
/// take the `~` has no backup - a save that cannot be made is worse.
fn write_backup(dir: &Path, name: &str, target: &Path) -> io::Result<()> {
    let backup_name = format!("{name}~");
    if backup_name.len() > 255 {
        return Ok(());
    }
    let (tmp, mut file) = temp_beside(dir, &backup_name, target)?;
    let made = std::fs::File::open(target)
        .and_then(|mut from| io::copy(&mut from, &mut file))
        .and_then(|_| std::fs::rename(&tmp, dir.join(&backup_name)));
    if made.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    made
}

/// A new file next to `target` to save into. Made fresh, never opened
/// over something already there (which in a shared directory may be a
/// link someone else put down), and born with the target's mode, so a
/// private file is never readable by others halfway through a save.
fn temp_beside(dir: &Path, name: &str, target: &Path) -> io::Result<(PathBuf, std::fs::File)> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        let mode = std::fs::metadata(target).map_or(0o666, |m| m.permissions().mode() & 0o777);
        options.mode(mode);
    }
    let pid = std::process::id();
    for n in 0.. {
        let tag = match n {
            0 => format!(".rcmd-{pid}"),
            n => format!(".rcmd-{pid}-{n}"),
        };
        // a name that fits the directory must still leave room for the
        // save: past NAME_MAX (255 bytes, Linux and macOS) the tag alone
        let long = format!(".{name}{tag}");
        let tmp = dir.join(if long.len() <= 255 { long } else { tag });
        match options.open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && n < 100 => {}
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

/// The save's error for the first character of `text` that `enc` has
/// no bytes for.
fn unmappable_in(enc: &'static encoding_rs::Encoding, text: &str) -> io::Error {
    let what = text
        .chars()
        .find(|c| enc.encode(c.encode_utf8(&mut [0; 4])).2)
        .map_or_else(String::new, |c| format!("'{c}' (U+{:04X}) ", u32::from(c)));
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{what}has no place in {}", enc.name()),
    )
}

/// `$0`..`$9` become capture groups (empty when the group didn't
/// participate), `$$` a literal `$`; any other `$` stays verbatim.
fn expand_replacement(caps: &regex::Captures, replacement: &str) -> String {
    let mut out = String::with_capacity(replacement.len());
    let mut chars = replacement.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('$') => {
                out.push('$');
                chars.next();
            }
            Some(d) if d.is_ascii_digit() => {
                let group = d.to_digit(10).unwrap() as usize;
                if let Some(m) = caps.get(group) {
                    out.push_str(m.as_str());
                }
                chars.next();
            }
            _ => out.push('$'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cursor_and_deletes_go_by_what_a_person_sees() {
        let mut ed = Editor::create(Path::new("/nonexistent/x"));
        // an e with a combining acute, a flag, and a plain letter
        ed.insert("e\u{301}\u{1F1E8}\u{1F1FF}x\nab");
        ed.goto(Pos { line: 0, col: 0 }, false);
        ed.move_right(false);
        assert_eq!(ed.cursor.col, 2);
        ed.move_right(false);
        assert_eq!(ed.cursor.col, 4);
        ed.move_left(false);
        assert_eq!(ed.cursor.col, 2);
        ed.delete_forward();
        assert_eq!(ed.line(0), "e\u{301}x");
        ed.backspace();
        assert_eq!(ed.line(0), "x");
        assert_eq!(ed.cursor.col, 0);
        // a line break is still one press
        ed.goto(Pos { line: 1, col: 0 }, false);
        ed.backspace();
        assert_eq!(ed.text(), "xab");
        // Down into the middle of a cluster lands before it
        let mut ed = Editor::create(Path::new("/nonexistent/y"));
        ed.insert("abc\n\u{1F1E8}\u{1F1FF}z");
        ed.goto(Pos { line: 0, col: 1 }, false);
        ed.move_vert(1, false);
        assert_eq!(ed.cursor, Pos { line: 1, col: 0 });
    }

    #[test]
    #[cfg(unix)]
    fn a_save_writes_through_no_planted_link_and_keeps_a_private_file_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("f.txt");
        std::fs::write(&path, "secret\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        // someone put a link where the save's temp file would go
        let victim = tmp.path().join("victim");
        std::fs::write(&victim, "untouched").unwrap();
        let planted = tmp
            .path()
            .join(format!(".f.txt.rcmd-{}", std::process::id()));
        std::os::unix::fs::symlink(&victim, &planted).unwrap();

        let mut ed = Editor::open(&path).unwrap();
        ed.insert("x");
        ed.save().unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
        assert!(std::fs::read_to_string(&path).unwrap().starts_with('x'));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn the_saved_text_is_kept_beside_the_buffer() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("f.txt");
        std::fs::write(&path, "a\nb\n").unwrap();
        let mut ed = Editor::open(&path).unwrap();
        let start = ed.revision();
        ed.insert("x");
        assert_ne!(ed.revision(), start);
        let (now, saved) = ed.lines_and_saved();
        assert_eq!((now[0].as_str(), saved[0].as_str()), ("xa", "a"));
        // undone, the buffer is the saved text again - and says it moved
        let edited = ed.revision();
        ed.undo();
        assert_ne!(ed.revision(), edited);
        assert_eq!(ed.lines_and_saved().0, ed.lines_and_saved().1);
        ed.insert("y");
        ed.save().unwrap();
        let (now, saved) = ed.lines_and_saved();
        assert_eq!(now, saved);
    }

    #[test]
    fn tidy_trims_and_ends_with_a_newline_as_one_step() {
        let mut ed = Editor::create(Path::new("/nonexistent/x"));
        ed.insert("a  \nb\t\nc");
        ed.prefs.trim_trailing = true;
        ed.prefs.final_newline = true;
        assert!(ed.tidy());
        assert_eq!(ed.text(), "a\nb\nc\n");
        assert!(!ed.tidy(), "a tidy file stays as it is");
        ed.undo();
        assert_eq!(ed.text(), "a  \nb\t\nc");
    }

    #[test]
    fn the_indent_is_guessed_from_the_file() {
        let mut ed = Editor::create(Path::new("/nonexistent/x"));
        ed.insert("fn a() {\n    if x {\n        y();\n    }\n    z();\n}\n");
        assert_eq!(ed.guess_indent(), Some((true, 4)));
        let mut ed = Editor::create(Path::new("/nonexistent/y"));
        ed.insert("a:\n\tb\n\tc\n\t\td\n");
        assert_eq!(ed.guess_indent(), Some((false, 0)));
        assert_eq!(ed.line_ending(), "LF");
    }

    #[test]
    fn wide_characters_take_two_cells() {
        // 日本 is four cells, then the x; a tab from column 4 goes to 8
        assert_eq!(screen_col("日本x", 2, 8), 4);
        assert_eq!(screen_col("日本\tx", 3, 8), 8);
        assert_eq!(col_at_screen("日本x", 3, 8), 1);
        assert_eq!(col_at_screen("日本x", 4, 8), 2);
        // a combining mark adds no cell
        assert_eq!(screen_col("e\u{301}x", 2, 8), 1);
    }

    fn ed(text: &str) -> Editor {
        Editor::with_rope(Rope::from_str(text), PathBuf::from("/t.txt"), false)
    }

    /// A file that is not UTF-8 opens with U+FFFD where its bytes did
    /// not decode. Saving that over the file destroyed every one of them,
    /// each accented letter of a Latin-1 file, so the save refuses. A
    /// copy under another name may be written, and the right codepage
    /// reads the file as it is and saves it byte for byte.
    #[test]
    fn a_file_that_did_not_decode_is_not_saved_over() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("latin1.txt");
        let bytes = b"caf\xe9 cr\xe8me\n";
        std::fs::write(&path, bytes).unwrap();

        let mut e = Editor::open(&path).unwrap();
        assert!(e.lossy);
        e.insert("x");
        let err = e.save().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        // a copy elsewhere is the user's choice, and leaves the file be
        let copy = tmp.path().join("copy.txt");
        e.save_as(&copy).unwrap();
        assert!(!e.lossy);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);

        let mut e = Editor::open_in(&path, Some(encoding_rs::WINDOWS_1252)).unwrap();
        assert!(!e.lossy);
        assert_eq!(e.text(), "caf\u{e9} cr\u{e8}me\n");
        e.save().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    /// A save by rename puts a new file under the name: a hard link to
    /// the old one kept the old text, and the two names were split. A
    /// file with more than one name is written in place, so every name
    /// sees the save.
    #[cfg(unix)]
    #[test]
    fn a_hard_linked_file_stays_one_file() {
        use std::os::unix::fs::MetadataExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.txt");
        let other = tmp.path().join("b.txt");
        std::fs::write(&path, b"one\n").unwrap();
        std::fs::hard_link(&path, &other).unwrap();
        let inode = std::fs::metadata(&path).unwrap().ino();
        let mut e = Editor::open(&path).unwrap();
        e.insert("zero ");
        e.save().unwrap();
        assert_eq!(std::fs::read(&other).unwrap(), b"zero one\n");
        assert_eq!(std::fs::metadata(&path).unwrap().ino(), inode);
        // and a codepage error still leaves the file as it was, in place
        let mut e = Editor::open_in(&path, Some(encoding_rs::KOI8_R)).unwrap();
        e.insert("\u{20ac}");
        assert!(e.save().is_err());
        assert_eq!(std::fs::read(&other).unwrap(), b"zero one\n");
        let names = std::fs::read_dir(tmp.path()).unwrap().count();
        assert_eq!(names, 2, "nothing left beside them");
    }

    /// A character the codepage has no byte for was saved as an HTML
    /// reference (`&#8364;` for the euro in KOI8-R), silently. The save
    /// refuses and names it.
    #[test]
    fn a_character_the_codepage_lacks_is_not_saved_as_a_reference() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("koi8.txt");
        std::fs::write(&path, b"price\n").unwrap();
        let mut e = Editor::open_in(&path, Some(encoding_rs::KOI8_R)).unwrap();
        e.insert("\u{20ac}");
        let err = e.save().unwrap_err();
        assert!(err.to_string().contains("U+20AC"), "{err}");
        assert_eq!(std::fs::read(&path).unwrap(), b"price\n");
        // and nothing is left beside it
        let names: Vec<_> = std::fs::read_dir(tmp.path()).unwrap().collect();
        assert_eq!(names.len(), 1);
    }

    #[test]
    fn typing_and_undo_redo_roundtrip() {
        let mut e = ed("");
        for c in "hello".chars() {
            e.insert(&c.to_string());
        }
        assert_eq!(e.text(), "hello");
        assert!(e.modified());
        // one coalesced group: single undo removes the whole burst
        assert!(e.undo());
        assert_eq!(e.text(), "");
        assert!(!e.modified());
        assert!(e.redo());
        assert_eq!(e.text(), "hello");
        assert_eq!(e.cursor, Pos { line: 0, col: 5 });
    }

    #[test]
    fn a_codepage_survives_the_round_trip() {
        let koi = encoding_rs::Encoding::for_label(b"koi8-r").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("koi.txt");
        // "Привет" in KOI8-R: six bytes, and not valid UTF-8
        std::fs::write(&path, koi.encode("Привет\n").0.as_ref()).unwrap();
        // read as UTF-8 it is replacement characters; read as KOI8-R it
        // is the word, which is the whole point of asking
        let plain = Editor::open(&path).unwrap();
        assert!(plain.line(0).contains('\u{FFFD}'));
        let mut e = Editor::open_in(&path, Some(koi)).unwrap();
        assert_eq!(e.line(0), "Привет");

        // and it is written back in the codepage it was read in
        e.goto(Pos { line: 0, col: 6 }, false);
        e.insert("!");
        e.save().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len(), 8, "six letters, a bang and a newline");
        assert_eq!(koi.decode(&bytes).0, "Привет!\n");
    }

    #[test]
    fn backups_keep_what_was_there_before_the_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.txt");
        std::fs::write(&path, "before\n").unwrap();
        let mut e = Editor::open(&path).unwrap();
        e.prefs.backup = true;
        e.goto(Pos { line: 0, col: 6 }, false);
        e.insert("!");
        e.save().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "before!\n");
        let backup = dir.path().join("f.txt~");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "before\n");
        // the next save moves the backup on rather than keeping the
        // original for ever: one step back, as mc has it
        e.insert("?");
        e.save().unwrap();
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "before!\n");
    }

    /// The backup was `fs::copy` onto `name~`, which writes through a
    /// symlink standing there - in a shared directory, one someone else
    /// put down to have the next save write where they chose. It is made
    /// fresh and renamed into place now; and a name too long to take the
    /// `~` saves without a backup rather than not at all (PLAN11 D1.20).
    #[test]
    fn a_backup_replaces_a_planted_link() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.txt");
        std::fs::write(&path, "before\n").unwrap();
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "theirs\n").unwrap();
        let backup = dir.path().join("f.txt~");
        std::os::unix::fs::symlink(&victim, &backup).unwrap();
        let mut e = Editor::open(&path).unwrap();
        e.prefs.backup = true;
        e.insert("!");
        e.save().unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "theirs\n");
        assert!(!backup.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "before\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "!before\n");

        let long = dir.path().join("x".repeat(255));
        std::fs::write(&long, "one\n").unwrap();
        let mut e = Editor::open(&long).unwrap();
        e.prefs.backup = true;
        e.insert("two ");
        e.save().unwrap();
        assert_eq!(std::fs::read_to_string(&long).unwrap(), "two one\n");
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            4,
            "nothing left over"
        );
    }

    #[test]
    fn prefs_change_what_tab_backspace_and_enter_do() {
        // fill tabs: Tab is spaces up to the next stop, not a fixed run
        let mut e = ed("ab");
        e.prefs = Prefs {
            tab_size: 4,
            fill_tabs: true,
            backspace_tabs: true,
            ..Prefs::default()
        };
        e.goto(Pos { line: 0, col: 2 }, false);
        e.insert_tab();
        assert_eq!(e.text(), "ab  ", "two columns short of the stop");
        e.insert_tab();
        assert_eq!(e.text(), "ab      ");

        // backspace through tabs: one press takes the whole stop, but
        // only inside an indent - "ab  " has letters before it
        let mut e = ed("        x");
        e.prefs = Prefs {
            tab_size: 4,
            backspace_tabs: true,
            ..Prefs::default()
        };
        e.goto(Pos { line: 0, col: 8 }, false);
        e.backspace();
        assert_eq!(e.text(), "    x");
        e.backspace();
        assert_eq!(e.text(), "x");
        // off, it is one column at a time again
        let mut e = ed("    x");
        e.prefs = Prefs {
            tab_size: 4,
            ..Prefs::default()
        };
        e.goto(Pos { line: 0, col: 4 }, false);
        e.backspace();
        assert_eq!(e.text(), "   x");

        // autoindent off: Enter starts at column zero
        let mut e = ed("    indented");
        e.prefs = Prefs {
            auto_indent: false,
            ..Prefs::default()
        };
        e.goto(Pos { line: 0, col: 12 }, false);
        e.newline();
        assert_eq!(e.text(), "    indented\n");
    }

    #[test]
    fn screen_columns_follow_the_tab_size() {
        assert_eq!(screen_col("\tx", 1, 8), 8);
        assert_eq!(screen_col("\tx", 1, 4), 4);
        assert_eq!(screen_col("ab\tx", 3, 4), 4);
        // and back again: which character covers a screen column
        assert_eq!(col_at_screen("ab\tx", 3, 4), 2);
        assert_eq!(col_at_screen("ab\tx", 4, 4), 3);
        assert_eq!(col_at_screen("ab", 9, 4), 2);
    }

    #[test]
    fn newline_autoindents() {
        let mut e = ed("    fn x()");
        e.move_end(false);
        e.newline();
        assert_eq!(e.text(), "    fn x()\n    ");
        assert_eq!(e.cursor, Pos { line: 1, col: 4 });
    }

    #[test]
    fn backspace_coalesces_and_joins_lines() {
        let mut e = ed("ab\ncd");
        e.goto(Pos { line: 1, col: 0 }, false);
        e.backspace(); // join
        assert_eq!(e.text(), "abcd");
        e.move_end(false);
        e.backspace();
        e.backspace(); // coalesced pair
        assert_eq!(e.text(), "ab");
        e.undo();
        assert_eq!(e.text(), "abcd");
        e.undo();
        assert_eq!(e.text(), "ab\ncd");
    }

    #[test]
    fn selection_cut_paste() {
        let mut e = ed("one two three");
        e.goto(Pos { line: 0, col: 4 }, false);
        e.goto(Pos { line: 0, col: 7 }, true); // select "two"
        assert_eq!(e.selected_text().as_deref(), Some("two"));
        e.cut();
        assert_eq!(e.text(), "one  three");
        e.move_end(false);
        e.paste();
        assert_eq!(e.text(), "one  threetwo");
        // typing over a selection replaces it in one undo step
        e.goto(Pos { line: 0, col: 0 }, false);
        e.goto(Pos { line: 0, col: 3 }, true);
        e.insert("ONE");
        assert_eq!(e.text(), "ONE  threetwo");
        e.undo();
        assert_eq!(e.text(), "one  threetwo");
    }

    #[test]
    fn sticky_mark_survives_plain_movement() {
        let mut e = ed("abcdef");
        e.toggle_mark();
        e.move_right(false);
        e.move_right(false);
        assert_eq!(e.selected_text().as_deref(), Some("ab"));
        e.toggle_mark();
        assert!(!e.has_selection());
    }

    #[test]
    fn search_wraps_and_is_smartcase() {
        let e = ed("alpha\nBeta\ngamma\nbeta tail");
        let re = Editor::compile("beta").unwrap();
        let m = e.find_from(Pos { line: 2, col: 0 }, &re).unwrap();
        assert_eq!(m.pos, Pos { line: 3, col: 0 });
        // wraps to the Beta above the start
        let m = e.find_from(e.after_match(m), &re).unwrap();
        assert_eq!(m.pos, Pos { line: 1, col: 0 });
        // uppercase in the pattern turns case sensitivity on
        let re = Editor::compile("Beta").unwrap();
        let m = e.find_from(Pos { line: 2, col: 0 }, &re).unwrap();
        assert_eq!(m.pos, Pos { line: 1, col: 0 });
    }

    /// A search from mid-line must see the whole line: on a slice, `^`
    /// and `\b` match at the cut and `$` at the end of a head cut short.
    #[test]
    fn anchors_keep_their_meaning_mid_line() {
        let e = ed("aaa\nab");
        let at = |line, col| Pos { line, col };
        let re = Editor::compile("^a").unwrap();
        assert_eq!(e.find_from(at(0, 1), &re).unwrap().pos, at(1, 0));
        let e = ed("xfoo foo");
        let re = Editor::compile(r"\bfoo").unwrap();
        assert_eq!(e.find_from(at(0, 1), &re).unwrap().pos, at(0, 5));
        let e = ed("ab");
        let re = Editor::compile("a$").unwrap();
        assert!(e.find_from(at(0, 1), &re).is_none());
    }

    /// Replace All goes once over the buffer. `^` used to match again
    /// after every insertion at the cut, filling the line up to the
    /// million-match cap, and an empty match was found again right
    /// where its replacement ended.
    #[test]
    fn replace_all_goes_over_the_buffer_once() {
        let all = |text: &str, pattern: &str, with: &str| {
            let mut e = ed(text);
            let re = Editor::compile(pattern).unwrap();
            let first = e.find_from(Pos { line: 0, col: 0 }, &re).unwrap();
            let n = e.replace_all(first, &re, with);
            (e.text(), n)
        };
        assert_eq!(all("foo\nbar", "^", "# "), ("# foo\n# bar".to_string(), 2));
        assert_eq!(all("ab\ncd", "x*", "-"), ("-a-b-\n-c-d-".to_string(), 6));
        assert_eq!(all("a.b.c", r"\.", "::"), ("a::b::c".to_string(), 2));
        assert_eq!(
            all("John Smith", r"(\w+) (\w+)", "$2 $1"),
            ("Smith John".to_string(), 1)
        );
    }

    #[test]
    fn replace_match_moves_past_replacement() {
        let mut e = ed("aaa");
        let re = Editor::compile("a").unwrap();
        let mut from = Pos { line: 0, col: 0 };
        let mut n = 0;
        while n < 10 {
            let Some(m) = e.find_from(from, &re) else {
                break;
            };
            // stop once we wrapped past the end
            if m.pos < from {
                break;
            }
            e.replace_match(m, "bb");
            from = e.cursor;
            n += 1;
        }
        assert_eq!(e.text(), "bbbbbb");
        assert_eq!(n, 3);
    }

    #[test]
    fn block_copy_and_move() {
        // selection: F5 duplicates in place, F6 cuts to the clipboard
        let mut e = ed("one two");
        e.goto(Pos { line: 0, col: 0 }, false);
        e.goto(Pos { line: 0, col: 3 }, true);
        e.block_copy();
        assert_eq!(e.text(), "oneone two");
        e.goto(Pos { line: 0, col: 0 }, false);
        e.goto(Pos { line: 0, col: 3 }, true);
        e.block_move();
        assert_eq!(e.text(), "one two");
        e.move_end(false);
        e.paste();
        assert_eq!(e.text(), "one twoone");
        // no selection: whole-line duplicate / cut
        let mut e = ed("aa\nbb\ncc");
        e.goto(Pos { line: 1, col: 1 }, false);
        e.block_copy();
        assert_eq!(e.text(), "aa\nbb\nbb\ncc");
        e.block_move();
        assert_eq!(e.text(), "aa\nbb\ncc");
        e.goto(Pos { line: 2, col: 0 }, false);
        e.paste();
        assert_eq!(e.text(), "aa\nbb\nbb\ncc");
    }

    #[test]
    fn replace_expands_capture_groups() {
        let mut e = ed("John Smith\nAda Lovelace");
        let re = Editor::compile(r"(\w+) (\w+)").unwrap();
        let mut from = Pos { line: 0, col: 0 };
        for _ in 0..2 {
            let m = e.find_from(from, &re).unwrap();
            e.replace_match_with_groups(m, &re, "$2, $1");
            from = e.cursor;
        }
        assert_eq!(e.text(), "Smith, John\nLovelace, Ada");
        // $$ is a literal dollar, unknown groups vanish, lone $ stays
        let mut e = ed("x42");
        let re = Editor::compile(r"x(\d+)").unwrap();
        let m = e.find_from(Pos { line: 0, col: 0 }, &re).unwrap();
        e.replace_match_with_groups(m, &re, "$$$1$7 $ end");
        assert_eq!(e.text(), "$42 $ end");
    }

    #[test]
    fn delete_line_variants() {
        let mut e = ed("one\ntwo\nthree");
        e.goto(Pos { line: 1, col: 2 }, false);
        e.delete_selection_or_line();
        assert_eq!(e.text(), "one\nthree");
        e.undo();
        assert_eq!(e.text(), "one\ntwo\nthree");
    }

    #[test]
    fn crlf_preserved_on_save() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("dos.txt");
        std::fs::write(&path, b"one\r\ntwo\r\n").unwrap();
        let mut e = Editor::open(&path).unwrap();
        assert_eq!(e.text(), "one\ntwo\n");
        e.move_bottom(false);
        e.insert("three");
        e.save().unwrap();
        assert!(!e.modified());
        assert_eq!(std::fs::read(&path).unwrap(), b"one\r\ntwo\r\nthree");
    }

    #[test]
    fn save_preserves_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("x.sh");
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut e = Editor::open(&path).unwrap();
        e.move_bottom(false);
        e.insert("echo hi\n");
        e.save().unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }

    /// The save is written beside the file under `.{name}.rcmd-{pid}`,
    /// some 12 bytes more than the name: a file named with 250 bytes
    /// could be opened and edited but never saved (PLAN11 D1.11).
    #[test]
    fn a_long_name_saves() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(format!("{}.txt", "a".repeat(246)));
        std::fs::write(&path, "one\n").unwrap();
        let mut e = Editor::open(&path).unwrap();
        e.insert("two ");
        e.save().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "two one\n");
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
    }

    #[test]
    fn binary_files_are_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("bin");
        std::fs::write(&path, b"ab\0cd").unwrap();
        assert!(Editor::open(&path).is_err());
    }

    #[test]
    fn modified_tracking_survives_undo_past_save() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("m.txt");
        std::fs::write(&path, "base").unwrap();
        let mut e = Editor::open(&path).unwrap();
        e.move_bottom(false);
        e.insert("1");
        e.save().unwrap();
        assert!(!e.modified());
        e.undo();
        assert!(e.modified()); // differs from what is on disk
        e.redo();
        assert!(!e.modified());
        e.undo();
        e.insert("2"); // new branch: same stack depth, different content
        assert!(e.modified());
    }

    /// Typing straight after a save used to merge into the saved undo
    /// group, so its id - and `modified()` - never changed: F10 then
    /// quit without asking and the new text was lost.
    #[test]
    fn typing_after_a_save_is_a_modification() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("m.txt");
        std::fs::write(&path, "base").unwrap();
        let mut e = Editor::open(&path).unwrap();
        e.move_bottom(false);
        e.insert("a");
        e.insert("b");
        e.save().unwrap();
        assert!(!e.modified());
        e.insert("c");
        assert!(e.modified(), "typing after a save left the buffer clean");
        e.save().unwrap();
        e.backspace();
        assert!(e.modified(), "backspacing after a save left it clean");
        e.save().unwrap();
        e.undo();
        assert!(e.modified());
        assert_eq!(e.text(), "baseabc");
    }

    /// A file with both line endings used to come back CRLF throughout
    /// after one save: its LF lines were rewritten without a word.
    #[test]
    fn mixed_line_endings_are_left_as_they_are() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("mixed.txt");
        std::fs::write(&path, "one\r\ntwo\nthree\r\n").unwrap();
        let mut e = Editor::open(&path).unwrap();
        e.move_bottom(false);
        e.insert("x");
        e.save().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"one\r\ntwo\nthree\r\nx");
        // an all-CRLF file is still read and written as CRLF
        std::fs::write(&path, "a\r\nb\r\n").unwrap();
        let mut e = Editor::open(&path).unwrap();
        e.move_bottom(false);
        e.insert("c");
        e.save().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"a\r\nb\r\nc");
    }

    #[test]
    fn a_change_on_disk_is_noticed() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("f.txt");
        std::fs::write(&path, "mine").unwrap();
        let mut e = Editor::open(&path).unwrap();
        assert!(!e.changed_on_disk());
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(later))
            .unwrap();
        assert!(e.changed_on_disk());
        e.save().unwrap();
        assert!(!e.changed_on_disk(), "a save is the new baseline");
    }

    #[test]
    fn save_as_takes_the_new_name() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("old.txt");
        std::fs::write(&path, "text").unwrap();
        let mut e = Editor::open(&path).unwrap();
        let copy = tmp.path().join("new.txt");
        e.save_as(&copy).unwrap();
        assert_eq!(e.path, copy);
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "text");
        assert!(!e.modified());
    }

    #[test]
    fn a_batch_is_one_undo() {
        let mut e = ed("a a a");
        let re = Editor::compile("a").unwrap();
        e.batch(|e| {
            while let Some(m) = e.find_from(Pos { line: 0, col: 0 }, &re) {
                e.replace_match(m, "b");
            }
        });
        assert_eq!(e.text(), "b b b");
        e.undo();
        assert_eq!(e.text(), "a a a", "one step undid all three");
    }

    #[test]
    fn tab_indents_a_selection_and_shift_tab_takes_it_back() {
        let mut e = ed("one\ntwo\nthree");
        e.goto(Pos { line: 0, col: 0 }, false);
        e.goto(Pos { line: 1, col: 2 }, true);
        e.insert_tab();
        assert_eq!(e.text(), "\tone\n\ttwo\nthree");
        assert!(e.has_selection(), "the lines stay selected");
        e.unindent();
        assert_eq!(e.text(), "one\ntwo\nthree");
        e.undo();
        assert_eq!(e.text(), "\tone\n\ttwo\nthree", "the unindent was one step");
    }

    #[test]
    fn brackets_find_their_partner() {
        let mut e = ed("f(a[1], (b))");
        e.goto(Pos { line: 0, col: 1 }, false);
        assert_eq!(e.matching_bracket(), Some(Pos { line: 0, col: 11 }));
        e.goto(Pos { line: 0, col: 11 }, false);
        assert_eq!(e.matching_bracket(), Some(Pos { line: 0, col: 1 }));
        e.goto(Pos { line: 0, col: 0 }, false);
        assert_eq!(e.matching_bracket(), None);
    }

    #[test]
    fn words_complete_from_the_buffer() {
        let mut e = ed("alpha alphabet beta\nalp");
        e.move_bottom(false);
        e.move_end(false);
        assert_eq!(e.word_before_cursor(), "alp");
        assert_eq!(e.completions("alp"), ["alpha", "alphabet"]);
    }

    #[test]
    fn word_movement() {
        let mut e = ed("foo bar_baz  qux");
        e.move_word(true, false);
        assert_eq!(e.cursor.col, 4);
        e.move_word(true, false);
        assert_eq!(e.cursor.col, 13);
        e.move_word(false, false);
        assert_eq!(e.cursor.col, 4);
    }

    #[test]
    fn vertical_movement_keeps_desired_column() {
        let mut e = ed("longer line\nab\nlonger again");
        e.goto(Pos { line: 0, col: 8 }, false);
        e.move_vert(1, false);
        assert_eq!(e.cursor, Pos { line: 1, col: 2 });
        e.move_vert(1, false);
        assert_eq!(e.cursor, Pos { line: 2, col: 8 });
    }

    #[test]
    fn select_all_and_line_helpers() {
        let mut e = ed("ab\ncd\n");
        e.select_all();
        assert_eq!(e.selected_text().as_deref(), Some("ab\ncd\n"));
        assert_eq!(e.line_count(), 3);
        assert_eq!(e.line(1), "cd");
        assert_eq!(e.line_len(1), 2);
        assert_eq!(e.sel_on_line(1), Some((0, 3))); // includes the newline
    }
}
