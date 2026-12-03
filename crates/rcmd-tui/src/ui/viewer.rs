//! The viewer's screen: text, wrapped or not, hex, the ruler and the
//! search form.

use super::*;

pub(super) fn draw_viewer(frame: &mut Frame, app: &mut App) {
    let Some(v) = app.viewer_mut() else { return };
    let ruler_rows = if v.ruler { 1 } else { 0 };
    let [title_area, ruler_area, content, bottom] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(ruler_rows),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    // editing hex, the last two rows are the data inspector's
    v.rows = match v.hex && v.hex_edit {
        true => content.height.saturating_sub(2).max(1) as usize,
        false => content.height as usize,
    };
    let width = content.width as usize;
    v.cols = width.max(1);

    let offset = if v.hex {
        v.hex_top * 16
    } else {
        v.file.offset_of_line(v.top).unwrap_or(0)
    };
    let percent = (offset * 100).checked_div(v.file.size).unwrap_or(100);
    let mode = if v.hex {
        "hex"
    } else if v.wrap {
        "wrap"
    } else {
        "text"
    };
    let follow = if v.follow { " [follow]" } else { "" };
    let nroff = if v.nroff { " [format]" } else { "" };
    let charset = match v.file.charset {
        None => String::new(),
        Some(enc) => format!(" [{}]", rcmd_core::charset::label_of(enc)),
    };
    let editing = if v.hex && v.hex_edit {
        format!(
            " [edit @{:08X}{}]",
            v.hex_cursor,
            match v.hex_edits.len() {
                0 => String::new(),
                n => format!(", {n} unwritten"),
            }
        )
    } else {
        String::new()
    };
    let filtered = if v.filtered { " [parsed]" } else { "" };
    let note = match &v.note {
        Some(note) => format!("  {}", note.trim()),
        None => String::new(),
    };
    let title = format!(
        " {}  {} bytes  {percent}%  [{mode}]{editing}{nroff}{charset}{filtered}{follow}{note}",
        v.path.display(),
        v.file.size,
    );
    frame.render_widget(
        Line::from(format!("{:<w$}", tail(&title, width), w = width))
            .style(Style::new().fg(th().select_fg).bg(th().select_bg)),
        title_area,
    );

    if v.ruler {
        frame.render_widget(
            Line::from(ruler_text(v.left, width)).style(Style::new().fg(th().header_fg)),
            ruler_area,
        );
    }

    // syntax spans for the visible line range (empty without a
    // recognized syntax); search matches are overlaid per line below
    let search = v.search.to_search();
    let all_spans = match v.hl.as_mut() {
        Some(hl) => hl.range_spans(&mut FileLines(&mut v.file), v.top, content.height as usize),
        None => Vec::new(),
    };
    let styled =
        |v: &mut crate::app::Viewer, idx: usize, all_spans: &[Vec<(usize, usize, [u8; 3])>]| {
            let text = match v.file.line(idx) {
                Ok(Some(text)) => text,
                _ => return None,
            };
            // nroff mode: the overstrikes become attributes, so the
            // text everything below works on is the text they spelled
            let (text, nroff) = if v.nroff {
                rcmd_core::view::nroff_line(&text)
            } else {
                (text, Vec::new())
            };
            let (expanded, map) = expand_with_map(&text);
            let clamp = |i: usize| map[i.min(map.len() - 1)];
            let mut attrs = vec![0u8; expanded.chars().count()];
            for (i, &attr) in nroff.iter().enumerate() {
                for col in map[i]..map[i + 1].min(attrs.len()) {
                    attrs[col] = attr;
                }
            }
            let spans: Vec<(usize, usize, [u8; 3])> = all_spans
                .get(idx.saturating_sub(v.top))
                .map(|sp| {
                    sp.iter()
                        .map(|&(a, b, rgb)| (clamp(a), clamp(b), rgb))
                        .collect()
                })
                .unwrap_or_default();
            let matches = if search.pattern.is_empty() {
                Vec::new()
            } else {
                search.ranges(&expanded)
            };
            let base = if v.found == Some(idx) {
                Style::new().fg(th().mark_fg).add_modifier(Modifier::BOLD)
            } else {
                Style::new()
            };
            Some((expanded, spans, matches, base, attrs))
        };
    if v.wrap && !v.hex {
        // soft-wrapped: walk (line, segment) pairs from the top row
        let mut line_idx = v.top;
        let mut seg = v.top_seg;
        for row in 0..content.height {
            let row_area = Rect {
                y: content.y + row,
                height: 1,
                ..content
            };
            let Some((expanded, spans, matches, base, attrs)) = styled(v, line_idx, &all_spans)
            else {
                break;
            };
            let len = expanded.chars().count();
            if seg * width > len {
                seg = 0; // stale segment after a resize
            }
            let start = (seg * width).min(len);
            frame.render_widget(
                viewer_line(&expanded, &spans, &matches, &attrs, start, width, base),
                row_area,
            );
            if (seg + 1) * width < len.max(1) {
                seg += 1;
            } else {
                line_idx += 1;
                seg = 0;
            }
        }
    } else {
        for row in 0..content.height {
            let row_area = Rect {
                y: content.y + row,
                height: 1,
                ..content
            };
            if v.hex {
                let row_offset = (v.hex_top + row as u64) * 16;
                if row_offset >= v.file.size {
                    break;
                }
                if v.hex_edit && row as usize >= v.rows {
                    break;
                }
                let bytes = v.file.read_at(row_offset, 16).unwrap_or_default();
                frame.render_widget(hex_line(v, row_offset, &bytes), row_area);
            } else {
                let idx = v.top + row as usize;
                let Some((expanded, spans, matches, base, attrs)) = styled(v, idx, &all_spans)
                else {
                    break;
                };
                frame.render_widget(
                    viewer_line(&expanded, &spans, &matches, &attrs, v.left, width, base),
                    row_area,
                );
            }
        }
    }

    // mc's button bar names what pressing the key does now, which for
    // half of these is the opposite of what it did a moment ago
    let labels: [&str; 10] = if v.hex {
        [
            "",
            if v.hex_edit { "View" } else { "Edit" },
            "Quit",
            "Ascii",
            "Goto",
            "Save",
            "Search",
            "",
            "",
            "Quit",
        ]
    } else {
        [
            "",
            if v.wrap { "Unwrap" } else { "Wrap" },
            "Quit",
            "Hex",
            "Goto",
            if v.filtered { "Raw" } else { "Parse" },
            "Search",
            if v.nroff { "Unform" } else { "Format" },
            "",
            "Quit",
        ]
    };
    draw_keybar_labels(frame, bottom, &labels);

    if v.hex && v.hex_edit && content.height > 2 {
        let bytes: Vec<u8> = (0..8).map_while(|i| v.byte_at(v.hex_cursor + i)).collect();
        let head = Style::new().fg(th().header_fg).bg(th().panel_bg);
        for (i, text) in hex_inspect(&bytes).into_iter().enumerate() {
            frame.render_widget(
                Line::from(format!(
                    " {:<w$}",
                    fit(&text, content.width.saturating_sub(1) as usize, false),
                    w = content.width.saturating_sub(1) as usize
                ))
                .style(head),
                Rect {
                    y: content.y + content.height - 2 + i as u16,
                    height: 1,
                    ..content
                },
            );
        }
    }

    if let Some(dialog) = &v.prompt {
        draw_view_search(frame, dialog);
    }
    if let Some((value, cursor)) = &v.goto {
        let style = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
        let area = centered(52, 5, frame.area());
        let inner = popup(frame, area, " Goto: line, 0x1f / 31b, or 50% ", style);
        draw_field(frame, inner, value, *cursor);
    }
    if let Some(row) = v.charset_pick {
        draw_pick_list(frame, " Codepage ", &crate::app::CHARSET_ROWS, row, 0);
    }
    if let Some(button) = v.confirm_quit {
        let style = Style::new().fg(th().error_fg).bg(th().error_bg);
        let sel = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
        let inner = popup(
            frame,
            centered(56, 6, frame.area()),
            " Unwritten bytes ",
            style,
        );
        let row = |offset: u16| Rect {
            x: inner.x + 1,
            y: inner.y + offset,
            width: inner.width.saturating_sub(2),
            height: 1,
        };
        frame.render_widget(
            Line::from(format!(
                "{} byte(s) were changed. Write them?",
                v.hex_edits.len()
            ))
            .centered(),
            row(1),
        );
        frame.render_widget(
            buttons_line(&["Save", "Discard", "Cancel"], button, style, sel),
            row(3),
        );
    }
}

/// The data inspector: the bytes at the hex cursor read as each kind of
/// number, little-endian on the first row and big-endian on the second,
/// with a Unix time where four bytes make one this century.
pub fn hex_inspect(bytes: &[u8]) -> [String; 2] {
    let take = |n: usize| (bytes.len() >= n).then(|| &bytes[..n]);
    let row = |little: bool| -> String {
        let int = |n: usize| -> Option<u64> {
            let b = take(n)?;
            let mut v = 0u64;
            for i in 0..n {
                let byte = if little { b[n - 1 - i] } else { b[i] };
                v = (v << 8) | byte as u64;
            }
            Some(v)
        };
        let mut parts = vec![if little { "LE" } else { "BE" }.to_string()];
        if let Some(v) = int(1) {
            parts.push(format!("u8 {v} i8 {}", v as u8 as i8));
        }
        if let Some(v) = int(2) {
            parts.push(format!("u16 {v} i16 {}", v as u16 as i16));
        }
        if let Some(v) = int(4) {
            parts.push(format!(
                "u32 {v} i32 {} f32 {}",
                v as u32 as i32,
                f32::from_bits(v as u32)
            ));
            // a plausible Unix time: 1990 to 2100
            if (631_152_000..4_102_444_800).contains(&v) {
                let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(v);
                parts.push(format!(
                    "time {}",
                    DateTime::<Local>::from(t).format("%Y-%m-%d %H:%M:%S")
                ));
            }
        }
        if let Some(v) = int(8) {
            parts.push(format!(
                "u64 {v} i64 {} f64 {}",
                v as i64,
                f64::from_bits(v)
            ));
        }
        parts.join("  ")
    };
    [row(true), row(false)]
}

/// One row of the hex view: the offset, sixteen bytes and their text,
/// with the pending edits shown where they will land and the cursor on
/// whichever of the two columns has it.
fn hex_line(v: &crate::app::Viewer, offset: u64, bytes: &[u8]) -> Line<'static> {
    let cursor = Style::new().fg(th().select_fg).bg(th().select_bg);
    let changed = Style::new().fg(th().mark_fg).add_modifier(Modifier::BOLD);
    let at_cursor = |i: usize, ascii: bool| {
        v.hex_edit && v.hex_ascii == ascii && offset + i as u64 == v.hex_cursor
    };
    let hit = |i: usize| {
        v.hex_hit
            .is_some_and(|(at, len)| (at..at + len).contains(&(offset + i as u64)))
    };
    let found = Style::new()
        .fg(th().mark_fg)
        .add_modifier(Modifier::BOLD | Modifier::REVERSED);
    let mut spans: Vec<Span> = vec![Span::raw(format!("{offset:08X}  "))];
    for i in 0..16 {
        if i == 8 {
            spans.push(Span::raw(" "));
        }
        let Some(&raw) = bytes.get(i) else {
            spans.push(Span::raw("   "));
            continue;
        };
        let edit = v.hex_edits.get(&(offset + i as u64)).copied();
        let style = match (at_cursor(i, false), edit.is_some()) {
            (true, _) => cursor,
            (false, true) => changed,
            _ if hit(i) => found,
            _ => Style::new(),
        };
        spans.push(Span::styled(format!("{:02X}", edit.unwrap_or(raw)), style));
        spans.push(Span::raw(" "));
    }
    spans.push(Span::raw(" |"));
    for (i, &raw) in bytes.iter().enumerate() {
        let edit = v.hex_edits.get(&(offset + i as u64)).copied();
        let byte = edit.unwrap_or(raw);
        let style = match (at_cursor(i, true), edit.is_some()) {
            (true, _) => cursor,
            (false, true) => changed,
            _ if hit(i) => found,
            _ => Style::new(),
        };
        let shown = if (0x20..0x7F).contains(&byte) {
            byte as char
        } else {
            '.'
        };
        spans.push(Span::styled(shown.to_string(), style));
    }
    spans.push(Span::raw("|"));
    Line::from(spans)
}

/// A column ruler: a tick every ten columns, numbered, counting from
/// the leftmost column actually on screen so it still tells the truth
/// when the view is scrolled sideways.
fn ruler_text(left: usize, width: usize) -> String {
    let mut out = String::with_capacity(width);
    let mut col = left;
    while out.chars().count() < width {
        let at = col + 1;
        if at.is_multiple_of(10) {
            let label = at.to_string();
            out.push_str(&label);
            // a label longer than the gap eats the next columns, which
            // is what a ruler does rather than lying about the width
            col += label.chars().count();
            continue;
        }
        out.push(if at.is_multiple_of(5) { '+' } else { '-' });
        col += 1;
    }
    out.chars().take(width).collect()
}

/// MC's viewer search dialog: the pattern on top, then the four
/// answers that change what it means. The focused row is the one that
/// Space acts on, so it has to be visible - the marker on the left
/// says which.
pub(super) fn draw_view_search(frame: &mut Frame, dialog: &ViewSearch) {
    let style = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let area = centered(56, 9, frame.area());
    let inner = popup(frame, area, " Search ", style);
    let field = Rect { height: 1, ..inner };
    draw_field(frame, field, &dialog.field.value, dialog.field.cursor);

    let kind = match dialog.kind {
        SearchKind::Normal => "Normal",
        SearchKind::Regex => "Regular expression",
        SearchKind::Hex => "Hexadecimal",
    };
    let rows = [
        format!("Pattern is  < {kind} >"),
        format!("[{}] Case sensitive", tick(dialog.case_sensitive)),
        format!("[{}] Whole words", tick(dialog.whole_word)),
        format!("[{}] Backwards", tick(dialog.backwards)),
    ];
    for (i, text) in rows.iter().enumerate() {
        let row = Rect {
            y: inner.y + 2 + i as u16,
            height: 1,
            ..inner
        };
        let focused = dialog.row == i + 1;
        let marker = if focused { ">" } else { " " };
        frame.render_widget(
            Line::from(format!(
                "{marker} {text:<w$}",
                w = (inner.width as usize).saturating_sub(2)
            ))
            .style(if focused { sel } else { style }),
            row,
        );
    }
}

fn tick(on: bool) -> char {
    if on { 'x' } else { ' ' }
}

/// Adapter: the viewer's chunked file as a highlighter line source.
/// Only files under the highlighter's 2 MB gate ever get here, so the
/// full index walk behind `total_lines` is cheap.
struct FileLines<'a>(&'a mut rcmd_core::view::FileView);

impl rcmd_edit::LineSource for FileLines<'_> {
    fn line_count(&mut self) -> usize {
        self.0.total_lines().unwrap_or(0)
    }

    fn line_with_nl(&mut self, idx: usize) -> String {
        match self.0.line(idx) {
            Ok(Some(mut s)) => {
                s.push('\n');
                s
            }
            _ => String::new(),
        }
    }
}

/// Like [`expand_line`], also returning raw-char → expanded-char
/// offsets (length = raw chars + 1) so span columns survive tab
/// expansion.
fn expand_with_map(text: &str) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(text.len());
    let mut map = Vec::with_capacity(text.len() + 1);
    let mut col = 0usize;
    for c in text.chars() {
        map.push(col);
        match c {
            '\t' => {
                let pad = 8 - col % 8;
                out.extend(std::iter::repeat_n(' ', pad));
                col += pad;
            }
            c if (c as u32) < 0x20 => {
                out.push('\u{b7}');
                col += 1;
            }
            c => {
                out.push(c);
                col += 1;
            }
        }
    }
    map.push(col);
    (out, map)
}

/// One viewer row: syntax colors with the search matches overlaid,
/// windowed to `[start, start+width)` of the expanded text.
fn viewer_line(
    expanded: &str,
    spans: &[(usize, usize, [u8; 3])],
    matches: &[(usize, usize)],
    attrs: &[u8],
    start: usize,
    width: usize,
    base: Style,
) -> Line<'static> {
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let mut out: Vec<Span> = Vec::new();
    let mut run = String::new();
    let mut run_style = base;
    for (i, c) in expanded.chars().enumerate().skip(start).take(width) {
        let mut style = base;
        if let Some(&(_, _, rgb)) = spans.iter().find(|&&(a, b, _)| i >= a && i < b) {
            style = base.fg(Color::Rgb(rgb[0], rgb[1], rgb[2]));
        }
        if matches.iter().any(|&(a, b)| i >= a && i < b) {
            style = sel;
        }
        // nroff attributes ride on top of whatever colour won: they say
        // what the character is, not what colour it has
        match attrs.get(i).copied().unwrap_or(0) {
            0 => {}
            attr => {
                if attr & rcmd_core::view::NROFF_BOLD != 0 {
                    style = style.add_modifier(Modifier::BOLD);
                }
                if attr & rcmd_core::view::NROFF_UNDERLINE != 0 {
                    style = style.add_modifier(Modifier::UNDERLINED);
                }
            }
        }
        if style != run_style {
            if !run.is_empty() {
                out.push(Span::styled(std::mem::take(&mut run), run_style));
            }
            run_style = style;
        }
        run.push(c);
    }
    if !run.is_empty() {
        out.push(Span::styled(run, run_style));
    }
    Line::from(out)
}

/// Expand tabs to 8-column stops and hide control characters.
pub fn expand_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut col = 0usize;
    for c in text.chars() {
        match c {
            '\t' => {
                let pad = 8 - col % 8;
                out.extend(std::iter::repeat_n(' ', pad));
                col += pad;
            }
            c if (c as u32) < 0x20 => {
                out.push('·');
                col += 1;
            }
            c => {
                out.push(c);
                col += 1;
            }
        }
    }
    out
}

pub(super) fn hex_row(offset: u64, bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(50);
    for i in 0..16 {
        if i == 8 {
            hex.push(' ');
        }
        match bytes.get(i) {
            Some(b) => hex.push_str(&format!("{b:02X} ")),
            None => hex.push_str("   "),
        }
    }
    let ascii: String = bytes
        .iter()
        .map(|&b| {
            if (0x20..0x7F).contains(&b) {
                b as char
            } else {
                '.'
            }
        })
        .collect();
    format!("{offset:08X}  {hex} |{ascii}|")
}
