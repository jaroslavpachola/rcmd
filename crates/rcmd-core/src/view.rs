//! Chunked file access for the viewer: lines are indexed lazily as the
//! user scrolls, so opening a multi-GB file is instant and memory use
//! stays bounded.

use std::fs::File;
use std::io;
use std::io::{Seek, SeekFrom};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::Path;

/// Lines longer than this are broken into virtual lines, which bounds
/// per-line memory and keeps binary files scrollable in text mode.
pub const MAX_LINE: usize = 4096;
const SCAN_CHUNK: usize = 64 * 1024;

/// How the pattern is read. mc's viewer offers the same three.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchKind {
    /// A literal substring.
    #[default]
    Normal,
    /// A regular expression.
    Regex,
    /// A run of bytes written as hex ("7f 45 4c 46" or "7f454c46"),
    /// which is the only way to look for something that is not text.
    Hex,
}

/// What to look for and how, as the viewer's search dialog asks it.
#[derive(Clone, Debug, Default)]
pub struct Search {
    pub pattern: String,
    pub kind: SearchKind,
    pub case_sensitive: bool,
    /// Match only where the pattern stands as a word of its own.
    pub whole_word: bool,
    pub backwards: bool,
    /// The viewer is in nroff mode: match the text the overstrikes
    /// spell rather than the bytes on disk, so that what is searched
    /// is what is on the screen. Not a dialog answer - the viewer sets
    /// it from its own mode.
    pub nroff: bool,
}

/// What a "goto" input asks for. One field takes all three because
/// which one you mean is written into the number: a bare number is a
/// line, `0x…` or a trailing `b` is a byte offset, a trailing `%` is a
/// share of the file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Goto {
    /// 1-based, as the status line counts.
    Line(usize),
    Offset(u64),
    /// 0..=100.
    Percent(f64),
}

/// Read a goto input. `None` for anything that is not one of the three.
pub fn parse_goto(input: &str) -> Option<Goto> {
    let text = input.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(number) = text.strip_suffix('%') {
        let percent: f64 = number.trim().parse().ok()?;
        return (0.0..=100.0)
            .contains(&percent)
            .then_some(Goto::Percent(percent));
    }
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).ok().map(Goto::Offset);
    }
    if let Some(number) = text.strip_suffix(['b', 'B']) {
        return number.trim().parse().ok().map(Goto::Offset);
    }
    text.parse().ok().map(Goto::Line)
}

/// Attribute bits [`nroff_line`] hands back, one byte per character.
pub const NROFF_BOLD: u8 = 1;
pub const NROFF_UNDERLINE: u8 = 2;

/// Undo the overstrikes nroff writes into a formatted file: `_\x08t` is
/// an underlined `t` and `t\x08t` a bold one, a backspace meaning "put
/// the next character on top of the last one" on a printer that could
/// only move forward. Returns the text those overstrikes stood for and
/// one attribute byte per character of it, so a man page reads as a man
/// page rather than as its own source.
pub fn nroff_line(line: &str) -> (String, Vec<u8>) {
    let chars: Vec<char> = line.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    let mut attrs: Vec<u8> = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        // a backspace between two characters overstrikes them; one with
        // nothing on either side is just a control character
        if c == '\u{8}' && !out.is_empty() && i + 1 < chars.len() {
            let over = chars[i + 1];
            let last = out.len() - 1;
            let prev = out[last];
            if prev == '_' && over != '_' {
                out[last] = over;
                attrs[last] |= NROFF_UNDERLINE;
            } else if over == '_' && prev != '_' {
                attrs[last] |= NROFF_UNDERLINE;
            } else if prev == over {
                attrs[last] |= NROFF_BOLD;
            } else {
                // neither shape: the last write wins, as it would on
                // the printer this notation came from
                out[last] = over;
            }
            i += 2;
            continue;
        }
        out.push(c);
        attrs.push(0);
        i += 1;
    }
    (out.into_iter().collect(), attrs)
}

/// A compiled search: either a regular expression or a byte sequence.
enum Matcher {
    Text(regex::Regex),
    Bytes(Vec<u8>),
}

impl Matcher {
    fn matches(&self, line: &str) -> bool {
        match self {
            Matcher::Text(re) => re.is_match(line),
            // a byte search never reaches here: find() takes it apart
            Matcher::Bytes(_) => false,
        }
    }
}

impl Search {
    /// Turn the dialog's answers into something that can be run against
    /// a line. Errors are the user's regex, so they are worth showing.
    fn compile(&self) -> Result<Matcher, String> {
        if self.kind == SearchKind::Hex {
            return parse_hex(&self.pattern).map(Matcher::Bytes);
        }
        let body = match self.kind {
            SearchKind::Regex => self.pattern.clone(),
            _ => regex::escape(&self.pattern),
        };
        let build = |pattern: &str| {
            regex::RegexBuilder::new(pattern)
                .case_insensitive(!self.case_sensitive)
                .build()
        };
        // compile what was typed first, so a mistake in it is reported
        // against the pattern the user wrote rather than against the
        // wrapper below
        build(&body).map_err(|err| err.to_string())?;
        // \b would not do: it anchors on the pattern's own edges, and a
        // pattern starting with punctuation has no word boundary there
        let pattern = if self.whole_word {
            format!(r"(?:^|\W)(?:{body})(?:$|\W)")
        } else {
            body
        };
        build(&pattern)
            .map(Matcher::Text)
            .map_err(|err| err.to_string())
    }
}

impl Search {
    /// The same search for raw bytes, which is what the hex view looks
    /// at: a match there is a byte offset, not a line. The hit is the
    /// `hit` group, so a whole-word match does not count the character
    /// on either side of it.
    fn compile_bytes(&self) -> Result<regex::bytes::Regex, String> {
        let body = match self.kind {
            SearchKind::Regex => self.pattern.clone(),
            _ => regex::escape(&self.pattern),
        };
        let pattern = if self.whole_word {
            format!(r"(?:^|\W)(?P<hit>{body})(?:$|\W)")
        } else {
            format!("(?P<hit>{body})")
        };
        regex::bytes::RegexBuilder::new(&pattern)
            .case_insensitive(!self.case_sensitive)
            .build()
            .map_err(|err| err.to_string())
    }

    /// Where this search matches inside one line, as character index
    /// ranges, for painting the hits. A hexadecimal search matches
    /// bytes rather than characters, so it highlights nothing - the
    /// line the viewer jumped to is the answer it has.
    pub fn ranges(&self, line: &str) -> Vec<(usize, usize)> {
        let Ok(Matcher::Text(re)) = self.compile() else {
            return Vec::new();
        };
        // byte offsets from the regex, character offsets to the caller,
        // because a column on screen is a character
        let mut chars: Vec<usize> = line.char_indices().map(|(at, _)| at).collect();
        chars.push(line.len());
        let index_of = |byte: usize| chars.partition_point(|at| *at < byte);
        re.find_iter(line)
            .map(|m| (index_of(m.start()), index_of(m.end())))
            .filter(|(from, to)| to > from)
            .collect()
    }
}

/// "7f 45 4c 46", "7f454c46" or "0x7f 0x45" - all the same four bytes.
fn parse_hex(text: &str) -> Result<Vec<u8>, String> {
    let cleaned: String = text
        .split_whitespace()
        .map(|token| token.trim_start_matches("0x").trim_start_matches("0X"))
        .collect();
    if cleaned.is_empty() {
        return Err("no bytes in the pattern".into());
    }
    if !cleaned.len().is_multiple_of(2) {
        return Err("a hexadecimal pattern needs whole bytes".into());
    }
    cleaned
        .as_bytes()
        .chunks(2)
        .map(|pair| {
            u8::from_str_radix(std::str::from_utf8(pair).unwrap_or(""), 16).map_err(|_| {
                format!(
                    "'{}' is not a hexadecimal byte",
                    String::from_utf8_lossy(pair)
                )
            })
        })
        .collect()
}

fn find_sub(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn rfind(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .rposition(|window| window == needle)
}

/// Write single-byte changes back into a file, in place. The viewer's
/// hex editor only ever replaces bytes - no insert, no delete, which is
/// mc's rule too - so the file's length never moves and nothing that
/// reads it can be left with a half-shifted structure.
pub fn patch_bytes(path: &Path, edits: &[(u64, u8)]) -> io::Result<()> {
    let file = std::fs::OpenOptions::new().write(true).open(path)?;
    // consecutive bytes go out as one write: an edited run is the
    // common case, and a byte at a time is a syscall at a time
    let mut run: Vec<u8> = Vec::new();
    let mut at = 0u64;
    for &(offset, byte) in edits {
        if !run.is_empty() && offset == at + run.len() as u64 {
            run.push(byte);
            continue;
        }
        if !run.is_empty() {
            file.write_at(&run, at)?;
            run.clear();
        }
        at = offset;
        run.push(byte);
    }
    if !run.is_empty() {
        file.write_at(&run, at)?;
    }
    file.sync_all()
}

pub struct FileView {
    file: File,
    /// Which codepage the bytes are in; None = UTF-8 (lossy), which is
    /// what everything is unless it is old.
    pub charset: Option<&'static encoding_rs::Encoding>,
    pub size: u64,
    /// Start offsets of every line discovered so far; `offsets[0] == 0`.
    offsets: Vec<u64>,
    /// All bytes below this offset have been scanned for line breaks.
    indexed_to: u64,
    /// Length of the still-unterminated line at the scan frontier.
    cur_len: usize,
    fully_indexed: bool,
    /// The file did not say how long it is, so `size` is only what has
    /// been read so far and the scan ends at a short read instead of at
    /// a known length. `/proc` and `/sys` are the files that do this.
    size_unknown: bool,
}

impl FileView {
    pub fn open(path: &Path) -> io::Result<Self> {
        // asked before the open, which is what would wait on a FIFO
        let kind = crate::entry::Special::from_mode(std::fs::metadata(path)?.mode());
        if let Some(kind) = kind.filter(|kind| !kind.viewable()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("cannot view a {}", kind.describe()),
            ));
        }
        let file = File::open(path)?;
        let mut size = file.metadata()?.len();
        // Two kinds of file report zero and are not empty. A block
        // device answers a seek to its end, and a `/proc` or `/sys`
        // file answers nothing at all - its length is whatever comes
        // back from reading it. Believing the zero showed both of them
        // as an empty file.
        let mut size_unknown = false;
        if size == 0 {
            size = (&file).seek(SeekFrom::End(0)).unwrap_or(0);
            if size == 0 {
                let mut probe = [0u8; 1];
                size_unknown = file.read_at(&mut probe, 0).unwrap_or(0) > 0;
            }
        }
        Ok(FileView {
            file,
            charset: None,
            size,
            offsets: vec![0],
            indexed_to: 0,
            cur_len: 0,
            fully_indexed: size == 0 && !size_unknown,
            size_unknown,
        })
    }

    pub fn known_lines(&self) -> usize {
        self.offsets.len()
    }

    pub fn is_fully_indexed(&self) -> bool {
        self.fully_indexed
    }

    pub fn offset_of_line(&self, idx: usize) -> Option<u64> {
        self.offsets.get(idx).copied()
    }

    pub fn total_lines(&mut self) -> io::Result<usize> {
        self.ensure_lines(usize::MAX)?;
        Ok(self.offsets.len())
    }

    /// Scan forward until at least `min` line starts are known or EOF.
    pub fn ensure_lines(&mut self, min: usize) -> io::Result<()> {
        if self.offsets.len() >= min || self.fully_indexed {
            return Ok(());
        }
        let mut buf = vec![0u8; SCAN_CHUNK];
        while self.offsets.len() < min && !self.fully_indexed {
            let n = self.file.read_at(&mut buf, self.indexed_to)?;
            if n == 0 {
                self.fully_indexed = true;
                return Ok(());
            }
            if self.size_unknown {
                // Each chunk is this file's EOF as far as anything
                // knows, so a break on its last byte was held back the
                // way `refresh` holds one back at a growing file's end.
                // Now that more bytes are here, register it.
                if self.cur_len == 0
                    && self.indexed_to > 0
                    && self.offsets.last() != Some(&self.indexed_to)
                {
                    self.offsets.push(self.indexed_to);
                }
                self.size = self.indexed_to + n as u64;
            }
            for (i, &byte) in buf[..n].iter().enumerate() {
                let next = self.indexed_to + i as u64 + 1;
                let break_here = if byte == b'\n' {
                    self.cur_len = 0;
                    true
                } else {
                    self.cur_len += 1;
                    if self.cur_len >= MAX_LINE {
                        self.cur_len = 0;
                        true
                    } else {
                        false
                    }
                };
                if break_here && next < self.size {
                    self.offsets.push(next);
                }
            }
            self.indexed_to += n as u64;
            if !self.size_unknown && self.indexed_to >= self.size {
                self.fully_indexed = true;
            }
        }
        Ok(())
    }

    /// Follow mode: pick up external changes to the file. Returns true
    /// when the size changed. Growth resumes indexing at the frontier;
    /// shrinking (truncate/rotate) rebuilds the index from scratch.
    pub fn refresh(&mut self) -> io::Result<bool> {
        if self.size_unknown {
            // Nothing to compare against: this file's length is only
            // ever what the last read returned.
            return Ok(false);
        }
        let size = self.file.metadata()?.len();
        if size == self.size {
            return Ok(false);
        }
        if size < self.size {
            self.offsets = vec![0];
            self.indexed_to = 0;
            self.cur_len = 0;
            self.size = size;
            self.fully_indexed = size == 0;
            return Ok(true);
        }
        // A break exactly at the old EOF never pushed the next line's
        // start (that would have been a phantom line); now that data
        // follows it, register it.
        if self.cur_len == 0 && self.indexed_to > 0 && self.offsets.last() != Some(&self.indexed_to)
        {
            self.offsets.push(self.indexed_to);
        }
        self.size = size;
        self.fully_indexed = false;
        Ok(true)
    }

    /// Read one line (lossy UTF-8, trailing newline/CR stripped).
    /// None once past the last line.
    pub fn line(&mut self, idx: usize) -> io::Result<Option<String>> {
        self.ensure_lines(idx + 2)?;
        let Some(&start) = self.offsets.get(idx) else {
            return Ok(None);
        };
        let end = self.offsets.get(idx + 1).copied().unwrap_or(self.size);
        let len = end.saturating_sub(start).min(MAX_LINE as u64 + 1) as usize;
        let mut buf = vec![0u8; len];
        let n = self.file.read_at(&mut buf, start)?;
        buf.truncate(n);
        if buf.last() == Some(&b'\n') {
            buf.pop();
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
        }
        Ok(Some(crate::charset::decode(&buf, self.charset)))
    }

    /// Case-insensitive substring search, scanning forward from `start`.
    /// The plain form, kept for callers that want no options at all.
    pub fn search_from(&mut self, start: usize, needle: &str) -> io::Result<Option<usize>> {
        let search = Search {
            pattern: needle.to_string(),
            ..Search::default()
        };
        self.find(start, &search)
    }

    /// Find the line matching `search`, starting at `from` and moving
    /// the way the search says. Returns the line index, which is what
    /// the viewer scrolls to - a hexadecimal search finds an offset and
    /// this reports the line holding it.
    pub fn find(&mut self, from: usize, search: &Search) -> io::Result<Option<usize>> {
        let matcher = search.compile().map_err(io::Error::other)?;
        if let Matcher::Bytes(needle) = &matcher {
            let start = self.offset_of_line(from).unwrap_or(0);
            return match self.find_bytes(start, needle, search.backwards)? {
                Some(offset) => self.line_at_offset(offset).map(Some),
                None => Ok(None),
            };
        }
        let read = |view: &mut Self, idx: usize| -> io::Result<Option<String>> {
            Ok(view.line(idx)?.map(|line| match search.nroff {
                true => nroff_line(&line).0,
                false => line,
            }))
        };
        if search.backwards {
            for idx in (0..=from).rev() {
                if let Some(line) = read(self, idx)?
                    && matcher.matches(&line)
                {
                    return Ok(Some(idx));
                }
            }
            return Ok(None);
        }
        let mut idx = from;
        while let Some(line) = read(self, idx)? {
            if matcher.matches(&line) {
                return Ok(Some(idx));
            }
            idx += 1;
        }
        Ok(None)
    }

    /// Find a match as a byte offset and length, for the hex view, which
    /// shows bytes rather than lines. Forward is the first match at or
    /// after `from`; backwards the last one that starts before it. A
    /// text pattern is matched against each line's raw bytes, so what
    /// comes back is where the match sits in the file.
    pub fn find_offset(&mut self, from: u64, search: &Search) -> io::Result<Option<(u64, u64)>> {
        if search.kind == SearchKind::Hex {
            let needle = parse_hex(&search.pattern).map_err(io::Error::other)?;
            let len = needle.len() as u64;
            return Ok(self
                .find_bytes(from, &needle, search.backwards)?
                .map(|at| (at, len)));
        }
        let re = search.compile_bytes().map_err(io::Error::other)?;
        let hits = |start: u64, bytes: &[u8]| -> Vec<(u64, u64)> {
            re.captures_iter(bytes)
                .filter_map(|caps| caps.name("hit"))
                .filter(|m| !m.is_empty())
                .map(|m| (start + m.start() as u64, m.len() as u64))
                .collect()
        };
        if search.backwards {
            if from == 0 {
                return Ok(None);
            }
            let mut idx = self.line_at_offset(from - 1)?;
            loop {
                if let Some((start, bytes)) = self.raw_line(idx)?
                    && let Some(hit) = hits(start, &bytes)
                        .into_iter()
                        .rev()
                        .find(|(at, _)| *at < from)
                {
                    return Ok(Some(hit));
                }
                if idx == 0 {
                    return Ok(None);
                }
                idx -= 1;
            }
        }
        let mut idx = self.line_at_offset(from)?;
        while let Some((start, bytes)) = self.raw_line(idx)? {
            if let Some(hit) = hits(start, &bytes).into_iter().find(|(at, _)| *at >= from) {
                return Ok(Some(hit));
            }
            idx += 1;
        }
        Ok(None)
    }

    /// One line's bytes as they are on disk, newline stripped, with the
    /// offset it starts at.
    fn raw_line(&mut self, idx: usize) -> io::Result<Option<(u64, Vec<u8>)>> {
        self.ensure_lines(idx + 2)?;
        let Some(&start) = self.offsets.get(idx) else {
            return Ok(None);
        };
        let end = self.offsets.get(idx + 1).copied().unwrap_or(self.size);
        let mut buf = self.read_at(start, end.saturating_sub(start) as usize)?;
        if buf.last() == Some(&b'\n') {
            buf.pop();
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
        }
        Ok(Some((start, buf)))
    }

    /// How many lines `search` matches, reading the whole file - the
    /// caller decides whether it is small enough for that. A byte search
    /// counts its hits instead, lines being no unit for it.
    pub fn count_matching(&mut self, search: &Search) -> io::Result<usize> {
        let matcher = search.compile().map_err(io::Error::other)?;
        if let Matcher::Bytes(needle) = &matcher {
            let mut count = 0;
            let mut at = 0;
            while let Some(hit) = self.find_bytes(at, needle, false)? {
                count += 1;
                at = hit + 1;
            }
            return Ok(count);
        }
        let mut count = 0;
        let mut idx = 0;
        while let Some(line) = self.line(idx)? {
            let line = match search.nroff {
                true => nroff_line(&line).0,
                false => line,
            };
            if matcher.matches(&line) {
                count += 1;
            }
            idx += 1;
        }
        Ok(count)
    }

    /// Find a byte sequence, which is what a hexadecimal search is for:
    /// the bytes it names may not be text at all.
    pub fn find_bytes(&self, from: u64, needle: &[u8], backwards: bool) -> io::Result<Option<u64>> {
        if needle.is_empty() || needle.len() as u64 > self.size {
            return Ok(None);
        }
        let overlap = needle.len() as u64 - 1;
        if backwards {
            let mut end = from.min(self.size);
            while end > 0 {
                let start = end.saturating_sub(SCAN_CHUNK as u64);
                let buf = self.read_at(start, (end - start + overlap) as usize)?;
                if let Some(at) = rfind(&buf, needle) {
                    let hit = start + at as u64;
                    if hit < from {
                        return Ok(Some(hit));
                    }
                }
                end = start;
            }
            return Ok(None);
        }
        let mut at = from;
        while at < self.size {
            let buf = self.read_at(at, SCAN_CHUNK + overlap as usize)?;
            if buf.len() < needle.len() {
                break;
            }
            if let Some(found) = find_sub(&buf, needle) {
                return Ok(Some(at + found as u64));
            }
            at += SCAN_CHUNK as u64;
        }
        Ok(None)
    }

    /// The line a goto input names. A line number is 1-based on the
    /// way in and 0-based on the way out, because that is the gap
    /// between what a status line counts and what an index is.
    pub fn goto_line(&mut self, goto: Goto) -> io::Result<usize> {
        let offset = match goto {
            Goto::Line(line) => return Ok(line.saturating_sub(1)),
            Goto::Offset(offset) => offset.min(self.size),
            Goto::Percent(percent) => ((self.size as f64) * percent / 100.0).round() as u64,
        };
        self.line_at_offset(offset.min(self.size))
    }

    /// Which line holds this byte offset.
    pub fn line_at_offset(&mut self, offset: u64) -> io::Result<usize> {
        // index far enough that the offset is inside what is known
        while !self.fully_indexed && self.indexed_to <= offset {
            let before = self.offsets.len();
            self.ensure_lines(self.offsets.len() + 4096)?;
            if self.offsets.len() == before {
                break;
            }
        }
        Ok(match self.offsets.binary_search(&offset) {
            Ok(idx) => idx,
            Err(idx) => idx.saturating_sub(1),
        })
    }

    /// Raw bytes for the hex view.
    pub fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let mut buf = vec![0u8; len];
        let n = FileExt::read_at(&self.file, &mut buf, offset)?;
        buf.truncate(n);
        Ok(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Opening a FIFO to read waits for a writer, and the viewer opened
    /// it on the UI thread: F3 on one froze rcmd. It is refused, and
    /// before the open.
    #[test]
    fn a_fifo_is_refused_not_waited_on() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("pipe");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a NUL-terminated path
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o644) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(
                FileView::open(&fifo)
                    .err()
                    .map(|e| (e.kind(), e.to_string())),
            );
        });
        let got = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("FileView::open waited on the FIFO");
        assert_eq!(
            got,
            Some((
                io::ErrorKind::InvalidInput,
                "cannot view a FIFO (named pipe)".into()
            ))
        );
    }

    /// A `/proc` file reports a length of zero and hands over its
    /// content only when read: believing the zero showed every one of
    /// them as an empty file, which is what F3 on `/proc/cpuinfo` used
    /// to be.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_file_that_does_not_declare_its_length_still_reads() {
        let path = Path::new("/proc/meminfo");
        let Ok(text) = std::fs::read_to_string(path) else {
            return; // no /proc (a container built without one)
        };
        let expected: Vec<&str> = text.lines().collect();
        assert!(expected.len() > 1, "/proc/meminfo is not one line");

        let mut view = FileView::open(path).unwrap();
        assert_eq!(view.total_lines().unwrap(), expected.len());
        assert_eq!(view.size, text.len() as u64);
        assert_eq!(view.line(0).unwrap().as_deref(), Some(expected[0]));
        let last = expected.len() - 1;
        assert_eq!(view.line(last).unwrap().as_deref(), Some(expected[last]));
        assert_eq!(view.line(expected.len()).unwrap(), None);
        // follow mode has nothing to compare against on such a file
        assert!(!view.refresh().unwrap());
    }

    /// The same file, four scan chunks long, with a line break landing
    /// exactly on the last byte of each one. Without a declared length
    /// every chunk end looks like EOF, and a break there has to be held
    /// back and registered by the next read or the line starts drift.
    #[test]
    fn an_undeclared_length_survives_a_break_on_the_chunk_boundary() {
        let line = "x".repeat(63);
        let content = format!("{line}\n").repeat(SCAN_CHUNK / 64 * 4);
        assert_eq!(content.as_bytes()[SCAN_CHUNK - 1], b'\n');
        let expected = content.lines().count();

        let (_dir, mut view) = view_of(content.as_bytes());
        // what `open` sees on a file that does not declare its length
        view.size = 0;
        view.size_unknown = true;
        view.fully_indexed = false;

        assert_eq!(view.total_lines().unwrap(), expected);
        assert_eq!(view.size, content.len() as u64);
        assert_eq!(view.line(0).unwrap().as_deref(), Some(line.as_str()));
        assert_eq!(
            view.line(expected - 1).unwrap().as_deref(),
            Some(line.as_str())
        );
        assert_eq!(view.line(expected).unwrap(), None);
    }

    #[test]
    fn an_empty_file_is_still_empty() {
        let (_dir, mut view) = view_of(b"");
        assert_eq!(view.size, 0);
        assert!(view.is_fully_indexed());
        assert_eq!(view.total_lines().unwrap(), 1);
        assert_eq!(view.line(0).unwrap().as_deref(), Some(""));
    }

    fn view_of(content: &[u8]) -> (tempfile::TempDir, FileView) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        std::fs::File::create(&path)
            .unwrap()
            .write_all(content)
            .unwrap();
        let view = FileView::open(&path).unwrap();
        (dir, view)
    }

    #[test]
    fn patched_bytes_land_where_they_were_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        std::fs::write(&path, b"hello world").unwrap();
        // a run and a lone byte: the run goes out as one write
        patch_bytes(&path, &[(0, b'H'), (1, b'E'), (6, b'W')]).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"HEllo World");
        // the length never moves, whatever is written
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 11);
    }

    #[test]
    fn nroff_overstrikes_become_attributes() {
        // "_\bm_\ba_\bn" is an underlined "man", "cc\bc" a bold "c"
        let (text, attrs) = nroff_line("_\u{8}m_\u{8}a_\u{8}n and c\u{8}c");
        assert_eq!(text, "man and c");
        assert_eq!(&attrs[..3], &[NROFF_UNDERLINE; 3]);
        assert_eq!(attrs[3], 0);
        assert_eq!(attrs[8], NROFF_BOLD);
        // both halves are one character wide, so a match still lands on
        // the text a search was run against
        assert_eq!(text.chars().count(), attrs.len());
        // a backspace with nothing to overstrike is just a control char
        let (text, attrs) = nroff_line("\u{8}x\u{8}");
        assert_eq!(text, "\u{8}x\u{8}");
        assert_eq!(attrs, vec![0; 3]);
        // a trailing "_" is underlined rather than replaced
        let (text, attrs) = nroff_line("x\u{8}_");
        assert_eq!(text, "x");
        assert_eq!(attrs, vec![NROFF_UNDERLINE]);
    }

    #[test]
    fn indexes_lines_across_chunk_boundaries() {
        // 20k lines of "line NNNNN" ≈ 220 KB, several scan chunks
        let content: String = (0..20_000).map(|i| format!("line {i:05}\n")).collect();
        let (_dir, mut v) = view_of(content.as_bytes());
        assert_eq!(v.line(0).unwrap().unwrap(), "line 00000");
        assert_eq!(v.line(19_999).unwrap().unwrap(), "line 19999");
        assert_eq!(v.line(20_000).unwrap(), None); // no phantom after trailing \n
        assert_eq!(v.total_lines().unwrap(), 20_000);
    }

    #[test]
    fn long_lines_get_virtual_breaks() {
        let content = vec![b'x'; MAX_LINE * 2 + 100];
        let (_dir, mut v) = view_of(&content);
        assert_eq!(v.line(0).unwrap().unwrap().len(), MAX_LINE);
        assert_eq!(v.line(1).unwrap().unwrap().len(), MAX_LINE);
        assert_eq!(v.line(2).unwrap().unwrap().len(), 100);
        assert_eq!(v.line(3).unwrap(), None);
    }

    #[test]
    fn crlf_and_lossy_decoding() {
        let (_dir, mut v) = view_of(b"dos line\r\nnext\nbad \xff byte\n");
        assert_eq!(v.line(0).unwrap().unwrap(), "dos line");
        assert_eq!(v.line(1).unwrap().unwrap(), "next");
        assert_eq!(v.line(2).unwrap().unwrap(), "bad \u{FFFD} byte");
    }

    #[test]
    fn empty_file_is_one_blank_line() {
        let (_dir, mut v) = view_of(b"");
        assert_eq!(v.line(0).unwrap().unwrap(), "");
        assert_eq!(v.line(1).unwrap(), None);
    }

    #[test]
    fn search_is_case_insensitive_and_positional() {
        let (_dir, mut v) = view_of(b"alpha\nBRAVO\ncharlie\nbravo again\n");
        assert_eq!(v.search_from(0, "bravo").unwrap(), Some(1));
        assert_eq!(v.search_from(2, "bravo").unwrap(), Some(3));
        assert_eq!(v.search_from(4, "bravo").unwrap(), None);
        assert_eq!(v.search_from(0, "zulu").unwrap(), None);
    }

    #[test]
    fn refresh_follows_appends_and_truncation() {
        use std::fs::OpenOptions;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        std::fs::write(&path, "one\ntwo\n").unwrap();
        let mut v = FileView::open(&path).unwrap();
        assert_eq!(v.total_lines().unwrap(), 2); // fully indexed
        assert!(!v.refresh().unwrap());

        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(b"three\nfour\n").unwrap();
        assert!(v.refresh().unwrap());
        assert_eq!(v.total_lines().unwrap(), 4);
        assert_eq!(v.line(2).unwrap().unwrap(), "three");
        assert_eq!(v.line(3).unwrap().unwrap(), "four");

        // growth of an unterminated last line
        f.write_all(b"fi").unwrap();
        assert!(v.refresh().unwrap());
        assert_eq!(v.line(4).unwrap().unwrap(), "fi");
        f.write_all(b"ve\n").unwrap();
        assert!(v.refresh().unwrap());
        assert_eq!(v.total_lines().unwrap(), 5);
        assert_eq!(v.line(4).unwrap().unwrap(), "five");

        // rotation: smaller file rebuilds the index
        std::fs::write(&path, "fresh\n").unwrap();
        assert!(v.refresh().unwrap());
        assert_eq!(v.total_lines().unwrap(), 1);
        assert_eq!(v.line(0).unwrap().unwrap(), "fresh");
    }

    #[test]
    fn read_at_returns_raw_bytes() {
        let (_dir, v) = view_of(b"0123456789");
        assert_eq!(v.read_at(2, 4).unwrap(), b"2345");
        assert_eq!(v.read_at(8, 16).unwrap(), b"89"); // truncated at EOF
    }
}

#[cfg(test)]
mod search_tests {
    use super::*;

    fn view(content: &[u8]) -> (tempfile::TempDir, FileView) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        std::fs::write(&path, content).unwrap();
        let file = FileView::open(&path).unwrap();
        (dir, file)
    }

    fn search(pattern: &str) -> Search {
        Search {
            pattern: pattern.to_string(),
            ..Search::default()
        }
    }

    const TEXT: &[u8] = b"first line\nsecond LINE here\nthe third\nlining up\nlast line\n";

    #[test]
    fn a_plain_search_ignores_case_until_told_not_to() {
        let (_dir, mut f) = view(TEXT);
        assert_eq!(f.find(0, &search("line")).unwrap(), Some(0));
        assert_eq!(f.find(1, &search("line")).unwrap(), Some(1));

        let mut cased = search("LINE");
        cased.case_sensitive = true;
        assert_eq!(f.find(0, &cased).unwrap(), Some(1));
    }

    #[test]
    fn whole_words_does_not_match_inside_one() {
        let (_dir, mut f) = view(TEXT);
        let mut whole = search("line");
        whole.whole_word = true;
        // "lining" holds the letters but is not the word
        assert_eq!(f.find(3, &whole).unwrap(), Some(4));
        // and without the option it matches "lining up"
        assert_eq!(f.find(3, &search("lin")).unwrap(), Some(3));
    }

    #[test]
    fn a_pattern_is_literal_unless_it_is_a_regex() {
        let (_dir, mut f) = view(b"a.c\nabc\n");
        // "a.c" as a literal matches only the first line
        assert_eq!(f.find(0, &search("a.c")).unwrap(), Some(0));
        assert_eq!(f.find(1, &search("a.c")).unwrap(), None);

        let mut re = search("a.c");
        re.kind = SearchKind::Regex;
        assert_eq!(f.find(1, &re).unwrap(), Some(1));
    }

    #[test]
    fn backwards_walks_the_other_way_and_stops_at_the_top() {
        let (_dir, mut f) = view(TEXT);
        let mut back = search("line");
        back.backwards = true;
        assert_eq!(f.find(4, &back).unwrap(), Some(4));
        assert_eq!(f.find(3, &back).unwrap(), Some(1));
        assert_eq!(f.find(0, &back).unwrap(), Some(0));
        let mut missing = search("nowhere");
        missing.backwards = true;
        assert_eq!(f.find(4, &missing).unwrap(), None);
    }

    #[test]
    fn a_bad_regex_is_reported_rather_than_ignored() {
        let (_dir, mut f) = view(TEXT);
        let mut re = search("a(b");
        re.kind = SearchKind::Regex;
        let err = f.find(0, &re).unwrap_err().to_string();
        assert!(err.contains("unclosed"), "{err}");
        // the message quotes what was typed, not the whole-word
        // wrapper rcmd would have put around it
        assert!(err.contains("a(b"), "{err}");
        assert!(!err.contains(r"(?:^|\W)"), "{err}");

        re.whole_word = true;
        let err = f.find(0, &re).unwrap_err().to_string();
        assert!(!err.contains(r"(?:^|\W)"), "{err}");
    }

    #[test]
    fn the_hex_view_finds_a_byte_offset_either_way() {
        // "first line\n" is 11 bytes, so "second" starts at 11 and its
        // "LINE" at 18
        let (_dir, mut f) = view(TEXT);
        assert_eq!(f.find_offset(0, &search("line")).unwrap(), Some((6, 4)));
        assert_eq!(f.find_offset(7, &search("line")).unwrap(), Some((18, 4)));
        assert_eq!(f.find_offset(18, &search("line")).unwrap(), Some((18, 4)));

        let mut back = search("line");
        back.backwards = true;
        assert_eq!(f.find_offset(18, &back).unwrap(), Some((6, 4)));
        assert_eq!(f.find_offset(6, &back).unwrap(), None);

        // a whole word does not count its neighbours as part of the hit
        let mut word = search("the");
        word.whole_word = true;
        assert_eq!(f.find_offset(0, &word).unwrap(), Some((28, 3)));

        let mut hex = search("4c 49 4e 45");
        hex.kind = SearchKind::Hex;
        assert_eq!(f.find_offset(0, &hex).unwrap(), Some((18, 4)));
    }

    #[test]
    fn a_hexadecimal_search_finds_bytes_that_are_not_text() {
        let mut content = b"header\n".to_vec();
        content.extend_from_slice(&[0x7f, 0x45, 0x4c, 0x46, 0x00, 0xff]);
        content.extend_from_slice(b"\ntrailer\n");
        let (_dir, mut f) = view(&content);

        let mut hex = search("7f 45 4c 46");
        hex.kind = SearchKind::Hex;
        // the ELF magic is on the second line
        assert_eq!(f.find(0, &hex).unwrap(), Some(1));

        // the spellings are interchangeable
        for spelling in ["7f454c46", "0x7f 0x45 0x4c 0x46"] {
            let mut hex = search(spelling);
            hex.kind = SearchKind::Hex;
            assert_eq!(f.find(0, &hex).unwrap(), Some(1), "{spelling}");
        }

        let mut absent = search("de ad be ef");
        absent.kind = SearchKind::Hex;
        assert_eq!(f.find(0, &absent).unwrap(), None);
    }

    #[test]
    fn a_hexadecimal_pattern_has_to_be_hexadecimal() {
        let (_dir, mut f) = view(TEXT);
        for bad in ["", "7f4", "zz"] {
            let mut hex = search(bad);
            hex.kind = SearchKind::Hex;
            assert!(f.find(0, &hex).is_err(), "{bad:?} was accepted");
        }
    }

    #[test]
    fn a_byte_search_crosses_the_chunk_boundary_it_scans_in() {
        // the needle straddles the seam between two scan chunks, which
        // is the one place a chunked search can lose a match
        let mut content = vec![b'.'; SCAN_CHUNK - 2];
        content.extend_from_slice(b"NEEDLE");
        content.extend_from_slice(&[b'.'; 100]);
        let (_dir, f) = view(&content);
        assert_eq!(
            f.find_bytes(0, b"NEEDLE", false).unwrap(),
            Some(SCAN_CHUNK as u64 - 2)
        );
        assert_eq!(
            f.find_bytes(content.len() as u64, b"NEEDLE", true).unwrap(),
            Some(SCAN_CHUNK as u64 - 2)
        );
    }

    #[test]
    fn an_offset_maps_back_to_the_line_holding_it() {
        let (_dir, mut f) = view(TEXT);
        assert_eq!(f.line_at_offset(0).unwrap(), 0);
        assert_eq!(f.line_at_offset(3).unwrap(), 0);
        assert_eq!(f.line_at_offset(11).unwrap(), 1);
        assert_eq!(f.line_at_offset(TEXT.len() as u64 - 1).unwrap(), 4);
    }
}

#[cfg(test)]
mod goto_tests {
    use super::*;

    #[test]
    fn a_bare_number_is_a_line() {
        assert_eq!(parse_goto("42"), Some(Goto::Line(42)));
        assert_eq!(parse_goto("  7 "), Some(Goto::Line(7)));
    }

    #[test]
    fn hex_and_a_trailing_b_are_both_offsets() {
        assert_eq!(parse_goto("0x7b"), Some(Goto::Offset(123)));
        assert_eq!(parse_goto("0X7B"), Some(Goto::Offset(123)));
        assert_eq!(parse_goto("123b"), Some(Goto::Offset(123)));
        assert_eq!(parse_goto("123B"), Some(Goto::Offset(123)));
    }

    #[test]
    fn a_trailing_percent_is_a_share_of_the_file() {
        assert_eq!(parse_goto("50%"), Some(Goto::Percent(50.0)));
        assert_eq!(parse_goto("0%"), Some(Goto::Percent(0.0)));
        assert_eq!(parse_goto("100%"), Some(Goto::Percent(100.0)));
        assert_eq!(parse_goto("12.5%"), Some(Goto::Percent(12.5)));
        // a share of a file cannot be more than the file
        assert_eq!(parse_goto("101%"), None);
        assert_eq!(parse_goto("-1%"), None);
    }

    #[test]
    fn nonsense_is_refused_rather_than_taken_as_line_zero() {
        for bad in ["", "  ", "abc", "0xzz", "12x", "%"] {
            assert_eq!(parse_goto(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_three_forms_land_where_they_say() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        // ten lines of ten bytes each
        let body: String = (0..10).map(|n| format!("line {n}!!!\n")).collect();
        std::fs::write(&path, &body).unwrap();
        let mut f = FileView::open(&path).unwrap();
        assert_eq!(f.size, 100);

        assert_eq!(f.goto_line(Goto::Line(1)).unwrap(), 0);
        assert_eq!(f.goto_line(Goto::Line(5)).unwrap(), 4);
        // line 0 and line 1 are the same place: there is no line zero
        assert_eq!(f.goto_line(Goto::Line(0)).unwrap(), 0);

        assert_eq!(f.goto_line(Goto::Offset(0)).unwrap(), 0);
        assert_eq!(f.goto_line(Goto::Offset(25)).unwrap(), 2);
        // past the end lands at the end rather than failing
        assert_eq!(f.goto_line(Goto::Offset(9_999)).unwrap(), 9);

        assert_eq!(f.goto_line(Goto::Percent(0.0)).unwrap(), 0);
        assert_eq!(f.goto_line(Goto::Percent(50.0)).unwrap(), 5);
        assert_eq!(f.goto_line(Goto::Percent(100.0)).unwrap(), 9);
    }
}
