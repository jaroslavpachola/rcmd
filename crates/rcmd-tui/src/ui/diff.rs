//! The diff viewer: two files side by side, the differences marked.

use super::*;

/// MC's Compare files: the two files side by side, the rows lined up
/// by the diff. A row with one side missing is a line only one of them
/// has, and shows as an empty half rather than as text sliding up.
pub(super) fn draw_diff(frame: &mut Frame, app: &mut App) {
    let Some(d) = app.diff_mut() else { return };
    let [title_area, content, bottom] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    d.height = content.height as usize;
    let bar = Style::new().fg(th().select_fg).bg(th().select_bg);
    let width = content.width as usize;
    let half = width.saturating_sub(1) / 2;

    let changed = Style::new().fg(th().mark_fg);
    // the words that changed inside a changed line
    let word = changed.add_modifier(Modifier::BOLD | Modifier::REVERSED);
    let missing = Style::new().fg(th().header_fg).bg(th().panel_bg);
    let plain = Style::new().fg(th().panel_fg).bg(th().panel_bg);
    // the mark goes at the end: a long title loses its front
    let title = |side: &crate::app::DiffSide| match side.modified {
        true => format!("{} (modified)", side.title),
        false => side.title.clone(),
    };
    // a note (no more differences, ...) and what the options ignore
    // take the end of the right title, which nothing else needs
    let note = match (d.is_pending(), d.note.clone(), d.flags()) {
        (true, _, _) => " comparing… ".to_string(),
        (false, Some(note), flags) if !flags.is_empty() => format!("{note}[{flags}] "),
        (false, Some(note), _) => note,
        (false, None, flags) if !flags.is_empty() => format!(" [{flags}] "),
        (false, None, _) => String::new(),
    };
    let right_title = title(&d.right);
    let right = if note.is_empty() {
        tail(&right_title, half)
    } else {
        let room = half.saturating_sub(note.chars().count() + 1);
        format!("{:<room$} {note}", tail(&right_title, room))
    };
    frame.render_widget(
        Line::from(format!(
            "{:<half$} {:<half$}",
            tail(&title(&d.left), half),
            right
        ))
        .style(bar),
        title_area,
    );
    frame.render_widget(ratatui::widgets::Block::new().style(plain), content);
    let current = d.current.and_then(|at| d.blocks.get(at)).copied();
    for row in 0..content.height as usize {
        let at = d.top + row;
        let Some(entry) = d.rows.get(at).copied() else {
            break;
        };
        let (ltext, rtext) = (d.line(at, false), d.line(at, true));
        // a line changed on both sides says which words changed
        let (lwords, rwords) = match (entry.same, ltext, rtext) {
            (false, Some(l), Some(r)) => rcmd_core::diff::inline_with(l, r, d.opts),
            _ => (Vec::new(), Vec::new()),
        };
        let cell = |text: Option<&str>, words: &[std::ops::Range<usize>]| -> Vec<Span<'static>> {
            let Some(text) = text else {
                // the filler is what says "this line is not here",
                // which is different from "this line is empty"
                return vec![Span::styled("~".repeat(half), missing)];
            };
            let base = if entry.same { plain } else { changed };
            let highlight = |i: usize| match words.iter().any(|w| w.contains(&i)) {
                true => word,
                false => base,
            };
            diff_cells(text, highlight, d.col, half, base)
        };
        let in_current = current.is_some_and(|(start, end)| (start..end).contains(&at));
        let mut spans = cell(ltext, &lwords);
        spans.push(Span::styled(
            if in_current { "┃" } else { "│" },
            if in_current {
                changed.add_modifier(Modifier::BOLD)
            } else {
                plain
            },
        ));
        spans.extend(cell(rtext, &rwords));
        frame.render_widget(
            Line::from(spans),
            Rect {
                y: content.y + row as u16,
                height: 1,
                ..content
            },
        );
    }
    let prompt = match &d.prompt {
        Some(crate::app::DiffPrompt::Search(field)) => {
            Some(("Search: ", &field.value, field.cursor))
        }
        Some(crate::app::DiffPrompt::Goto(value, cursor)) => Some(("Go to line: ", value, *cursor)),
        None => None,
    };
    match prompt {
        Some((label, value, cursor)) => {
            frame.render_widget(Line::from(format!("{label}{value}")).style(bar), bottom);
            let x = bottom.x + (label.len() + cursor) as u16;
            frame.set_cursor_position((x.min(bottom.right().saturating_sub(1)), bottom.y));
        }
        None => draw_keybar_labels(
            frame,
            bottom,
            &[
                "Help", "Save", "Quit", "", "Merge", "", "Search", "Next", "", "Quit",
            ],
        ),
    }
}

/// One side of a diff row as styled cells: tabs expanded the way the
/// viewer expands them, each character keeping the style its place in
/// the raw line has, then the part the horizontal scroll shows,
/// padded to the column.
fn diff_cells(
    text: &str,
    style_at: impl Fn(usize) -> Style,
    skip: usize,
    width: usize,
    pad: Style,
) -> Vec<Span<'static>> {
    let mut cells: Vec<(char, Style)> = Vec::with_capacity(text.len());
    let mut col = 0usize;
    for (i, c) in text.chars().enumerate() {
        let style = style_at(i);
        match c {
            '\t' => {
                let n = 8 - col % 8;
                cells.extend(std::iter::repeat_n((' ', style), n));
                col += n;
            }
            c if (c as u32) < 0x20 => {
                cells.push(('·', style));
                col += 1;
            }
            c => {
                cells.push((c, style));
                col += 1;
            }
        }
    }
    let shown: Vec<(char, Style)> = cells.into_iter().skip(skip).take(width).collect();
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut run = String::new();
    let mut run_style = pad;
    for (c, style) in &shown {
        if *style != run_style && !run.is_empty() {
            spans.push(Span::styled(std::mem::take(&mut run), run_style));
        }
        run_style = *style;
        run.push(*c);
    }
    if !run.is_empty() {
        spans.push(Span::styled(run, run_style));
    }
    if shown.len() < width {
        spans.push(Span::styled(" ".repeat(width - shown.len()), pad));
    }
    spans
}
