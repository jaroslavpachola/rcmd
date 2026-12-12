//! The dialogs: each form and question, the popups and their buttons,
//! and the job windows.

use super::*;

/// A pick list in a popup: the rows that fit around the selected one,
/// which is what both the syntax and the codepage pickers are.
/// mc's Learn keys, rcmd's way round: the checklist says which keys
/// arrived, and the line under it names whatever was pressed in the
/// spelling `[keys.panel]` uses - so a key that turns out to be
/// something else can be bound as what it really is.
pub(super) fn draw_learn(frame: &mut Frame, d: &crate::app::LearnDialog) {
    use crate::app::LEARN_KEYS;
    let base = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let ok = Style::new()
        .fg(th().mark_fg)
        .bg(th().dialog_bg)
        .add_modifier(Modifier::BOLD);

    const COLS: usize = 4;
    let cell = 14usize;
    let rows = LEARN_KEYS.len().div_ceil(COLS);
    let width = (COLS * cell + 2) as u16;
    let area = centered(width, rows as u16 + 5, frame.area());
    frame.render_widget(Clear, area);
    let done = d.seen.iter().filter(|seen| **seen).count();
    let block = Block::bordered()
        .title(" Learn keys ")
        .title_bottom(
            Line::from(format!(" {done}/{} seen · Esc closes ", LEARN_KEYS.len())).centered(),
        )
        .style(base);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    frame.render_widget(
        Line::from(" Press each key. A tick means it arrived as itself.").style(base),
        Rect { height: 1, ..inner },
    );
    for (i, key) in LEARN_KEYS.iter().enumerate() {
        let (row, col) = (i / COLS, i % COLS);
        let at = Rect {
            x: inner.x + (col * cell) as u16,
            y: inner.y + 2 + row as u16,
            width: cell as u16,
            height: 1,
        };
        if at.y >= inner.y + inner.height {
            break;
        }
        let mark = if d.seen[i] { "✓" } else { " " };
        let style = match (i == d.row, d.seen[i]) {
            (true, _) => sel,
            (false, true) => ok,
            (false, false) => base,
        };
        frame.render_widget(Line::from(format!(" {mark} {key:<10}")).style(style), at);
    }
    // what the last key really was
    let text = match &d.last {
        Some((name, true)) => format!(" that was {name} - as expected "),
        Some((name, false)) => format!(" rcmd sees: {name} "),
        None => " waiting ".into(),
    };
    frame.render_widget(
        Line::from(text).style(base),
        Rect {
            y: inner.y + inner.height.saturating_sub(1),
            height: 1,
            ..inner
        },
    );
}

pub(super) fn draw_pick_list(
    frame: &mut Frame,
    title: &str,
    rows: &[&str],
    row: usize,
    top: usize,
) -> Option<crate::app::DialogRows> {
    let base = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let shown = rows
        .len()
        .min(frame.area().height.saturating_sub(4) as usize)
        .max(1);
    let width = rows
        .iter()
        .map(|r| r.chars().count())
        .max()
        .unwrap_or(20)
        .clamp(20, frame.area().width.saturating_sub(4) as usize);
    let inner = popup(
        frame,
        centered(width as u16 + 4, shown as u16 + 2, frame.area()),
        title,
        base,
    );
    // keep the selected row inside the window whatever `top` says
    let top = top.min(row).max((row + 1).saturating_sub(shown));
    for i in 0..shown {
        let Some(text) = rows.get(top + i) else { break };
        let line = Rect {
            y: inner.y + i as u16,
            height: 1,
            ..inner
        };
        let style = if top + i == row { sel } else { base };
        frame.render_widget(
            Line::from(format!(
                " {text:<w$}",
                w = (inner.width as usize).saturating_sub(1)
            ))
            .style(style),
            line,
        );
    }
    Some(crate::app::DialogRows {
        area: Rect {
            height: shown as u16,
            ..inner
        },
        rows: (0..shown).map(|i| Some(top + i)).collect(),
    })
}

pub(super) fn centered(width: u16, height: u16, area: Rect) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    }
}

pub(super) fn popup(frame: &mut Frame, area: Rect, title: &str, style: Style) -> Rect {
    frame.render_widget(Clear, area);
    let block = Block::bordered().title(title).style(style);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    inner
}

/// Keep the tail of long paths visible; the tail is the interesting part.
/// The end of `text` in at most `max` cells, with an ellipsis where
/// the front was cut.
pub fn tail(text: &str, max: usize) -> String {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    if text.width() <= max {
        return text.to_string();
    }
    let room = max.saturating_sub(1);
    let mut used = 0;
    let mut start = text.len();
    for (at, c) in text.char_indices().rev() {
        let w = c.width().unwrap_or(0);
        if used + w > room {
            break;
        }
        used += w;
        start = at;
    }
    format!("…{}", &text[start..])
}

/// A row of dialog buttons, with mc's **underlined hotkey**: the letter
/// after a `&` in the label, or the first one when the label has no
/// marker. Alt and that letter presses the button from anywhere in the
/// dialog, which is what makes it useful when a text field has the
/// focus.
/// Where `buttons_line` puts each of its buttons in `area`: the line is
/// centred, and each button is its label in `[ ]` and one space after.
fn button_rects(labels: &[&str], area: Rect) -> Vec<Rect> {
    let widths: Vec<u16> = labels
        .iter()
        .map(|label| crate::app::button_hotkey(label).0.chars().count() as u16 + 4)
        .collect();
    let total: u16 = widths.iter().map(|w| w + 1).sum();
    let mut x = area.x + area.width.saturating_sub(total) / 2;
    widths
        .into_iter()
        .map(|width| {
            let rect = Rect { x, width, ..area };
            x += width + 1;
            rect
        })
        .collect()
}

pub(super) fn buttons_line(
    labels: &[&str],
    selected: usize,
    base: Style,
    sel: Style,
) -> Line<'static> {
    let mut spans = Vec::new();
    for (i, label) in labels.iter().enumerate() {
        let style = if i == selected { sel } else { base };
        let (text, hotkey) = crate::app::button_hotkey(label);
        match hotkey {
            Some((at, _)) => {
                let mut chars = text.chars();
                let before: String = chars.by_ref().take(at).collect();
                let letter: String = chars.by_ref().take(1).collect();
                let after: String = chars.collect();
                spans.push(Span::styled(format!("[ {before}"), style));
                spans.push(Span::styled(
                    letter,
                    style.add_modifier(Modifier::UNDERLINED),
                ));
                spans.push(Span::styled(format!("{after} ]"), style));
            }
            None => spans.push(Span::styled(format!("[ {text} ]"), style)),
        }
        spans.push(Span::styled(" ", base));
    }
    Line::from(spans).centered()
}

pub(super) fn draw_input(frame: &mut Frame, d: &InputDialog) {
    let style = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    // the pack form says what it will compress at, and how to change it
    let level = match &d.action {
        crate::app::InputAction::Pack { level, .. } => Some(*level),
        _ => None,
    };
    let area = centered(64, if level.is_some() { 6 } else { 5 }, frame.area());
    let inner = popup(frame, area, &d.title, style);
    if let Some(level) = level {
        let text = match level {
            Some(0) => "level 0 (zip, gz, zst: stored)".to_string(),
            Some(level) => format!("level {level}"),
            None => "level: the format's default".to_string(),
        };
        let row = Rect {
            x: inner.x + 1,
            y: inner.y + 3,
            width: inner.width.saturating_sub(2),
            height: 1,
        };
        frame.render_widget(
            Line::from(format!("{text}  ·  M-0..M-9 set it, M-- default")).style(style),
            row,
        );
    }
    draw_field(frame, inner, &d.field.value, d.field.cursor);
}

/// Editable text field on the first inner row of a dialog.
pub(super) fn draw_field(frame: &mut Frame, inner: Rect, value: &str, cursor: usize) {
    let field = Rect {
        x: inner.x + 1,
        y: inner.y + 1,
        width: inner.width.saturating_sub(2),
        height: 1,
    };
    field_row(frame, field, value, Some(cursor));
}

/// One editable line; the terminal cursor is placed only when focused.
fn field_row(frame: &mut Frame, field: Rect, value: &str, cursor: Option<usize>) {
    let width = field.width as usize;
    // scrolled just far enough that the cursor's cell is on screen
    let (visible, before) = cmdline_window(value, cursor.unwrap_or(0), width);
    let visible = fit(&visible, width, false);
    frame.render_widget(
        Line::from(visible).style(Style::new().fg(th().select_fg).bg(th().select_bg)),
        field,
    );
    if cursor.is_some() {
        frame.set_cursor_position((field.x + before as u16, field.y));
    }
}

/// F9 > Options > Panel options - the MC-style checkbox form.
pub(super) fn draw_options(frame: &mut Frame, d: &OptionsDialog, hits: &mut Vec<(Rect, FormHit)>) {
    use crate::app::{OPTION_ROWS, OptRow};
    let base = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let head = head_style();
    // rows + a blank line + the button row, inside the border
    let area = centered(46, OPTION_ROWS.len() as u16 + 4, frame.area());
    let inner = popup(frame, area, " Options ", base);
    let check = |on: bool| if on { "[x]" } else { "[ ]" };
    let radio = |on: bool| if on { "(*)" } else { "( )" };

    for (i, entry) in OPTION_ROWS.iter().enumerate() {
        let row = Rect {
            x: inner.x + 1,
            y: inner.y + i as u16,
            width: inner.width.saturating_sub(2),
            height: 1,
        };
        let width = row.width as usize;
        let (text, style) = match entry {
            OptRow::Head(title) => (format!(" {title}"), head),
            OptRow::Check(opt, label) => (
                format!(" {} {label}", check(d.get(*opt))),
                if d.cursor == i { sel } else { base },
            ),
            OptRow::Ratio(label) => (
                format!(" {label}  {:>3}%  (Left/Right)", d.ratio),
                if d.cursor == i { sel } else { base },
            ),
            OptRow::Radio(opt, label, off, on) => (
                format!(
                    " {label}  {} {off}  {} {on}",
                    radio(!d.get(*opt)),
                    radio(d.get(*opt))
                ),
                if d.cursor == i { sel } else { base },
            ),
        };
        frame.render_widget(Line::from(format!("{text:<width$}")).style(style), row);
        if !matches!(entry, OptRow::Head(_)) {
            hits.push((row, FormHit::Row(i)));
        }
    }

    let buttons = Rect {
        x: inner.x,
        y: inner.y + OPTION_ROWS.len() as u16 + 1,
        width: inner.width,
        height: 1,
    };
    let selected = if d.cursor == OPTION_ROWS.len() {
        usize::from(!d.ok)
    } else {
        usize::MAX // neither highlighted while an option row is focused
    };
    frame.render_widget(
        buttons_line(&["OK", "Cancel"], selected, base, sel),
        buttons,
    );
    for (i, rect) in button_rects(&["OK", "Cancel"], buttons)
        .into_iter()
        .enumerate()
    {
        hits.push((rect, FormHit::Button(i)));
    }
}

/// MC's external panelize: the saved commands above, the one being
/// typed below.
pub(super) fn draw_panelize(
    frame: &mut Frame,
    d: &crate::app::PanelizeDialog,
    presets: &[crate::config::PanelizePreset],
) {
    let style = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let list_rows = presets.len().clamp(1, 8);
    let inner = popup(
        frame,
        centered(66, list_rows as u16 + 7, frame.area()),
        " Panelize (a command's output as the listing) ",
        style,
    );
    let row = |offset: usize| Rect {
        x: inner.x + 1,
        y: inner.y + offset as u16,
        width: inner.width.saturating_sub(2),
        height: 1,
    };
    frame.render_widget(Line::from("Saved:").style(style), row(0));
    if presets.is_empty() {
        frame.render_widget(
            Line::from("  (none yet - Ctrl+S saves what you type)").style(style),
            row(1),
        );
    }
    for (i, preset) in presets.iter().take(list_rows).enumerate() {
        let focused = d.on_list && d.row == i;
        frame.render_widget(
            Line::from(format!(
                " {:<20.20} {}",
                preset.name,
                tail(&preset.run, inner.width as usize / 2)
            ))
            .style(if focused { sel } else { style }),
            row(i + 1),
        );
    }
    let below = list_rows + 2;
    match &d.naming {
        Some((name, cursor)) => {
            frame.render_widget(Line::from("Save as:").style(style), row(below));
            field_row(frame, row(below + 1), name, Some(*cursor));
        }
        None => {
            frame.render_widget(Line::from("Command:").style(style), row(below));
            field_row(
                frame,
                row(below + 1),
                &d.command.value,
                (!d.on_list).then_some(d.command.cursor),
            );
        }
    }
    frame.render_widget(
        Line::from("Tab list/field   Ctrl+S save   F8 drop   Enter run   Esc cancel")
            .centered()
            .style(style),
        row(below + 3),
    );
}

/// MC's select / unselect / filter form: the pattern, then the three
/// answers that change what it means.
pub(super) fn draw_pattern(
    frame: &mut Frame,
    d: &crate::app::PatternDialog,
    hits: &mut Vec<(Rect, FormHit)>,
) {
    use crate::app::{PATTERN_FIELDS, PATTERN_ROWS};
    let style = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let label = Style::new().fg(th().dialog_hot_fg).bg(th().dialog_bg);
    let inner = popup(frame, centered(56, 13, frame.area()), &d.title, style);
    let row = |offset: u16| Rect {
        x: inner.x + 1,
        y: inner.y + offset,
        width: inner.width.saturating_sub(2),
        height: 1,
    };
    // the pattern, the size and the age fields, then the switches
    for (at, which) in [(0, 0), (3, 1), (5, 2), (6, 3), (7, 4), (8, 5)] {
        hits.push((row(at), FormHit::Row(which)));
    }
    let buttons_at = Rect {
        x: inner.x,
        y: inner.y + 10,
        width: inner.width,
        height: 1,
    };
    for (i, rect) in button_rects(&["OK", "Cancel"], buttons_at)
        .into_iter()
        .enumerate()
    {
        hits.push((rect, FormHit::Button(i)));
    }
    field_row(
        frame,
        row(0),
        &d.value.value,
        (d.row == 0).then_some(d.value.cursor),
    );
    // the two questions mc never asks, so they say what they take
    for (i, (text, cursor, hint)) in [
        (&d.size.value, d.size.cursor, "Size    (>1M, <=100k, 1M-2G)"),
        (
            &d.newer.value,
            d.newer.cursor,
            "Newer than  (30m, 24h, 7d, 2w)",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let at = i as u16 * 2 + 2;
        frame.render_widget(Line::from(format!(" {hint}")).style(label), row(at));
        field_row(frame, row(at + 1), text, (d.row == i + 1).then_some(cursor));
    }
    let check = |on: bool| if on { "[x]" } else { "[ ]" };
    for (i, (on, label)) in [
        (d.files_only, "Files only"),
        (d.case_sensitive, "Case sensitive"),
        (d.shell, "Shell patterns (off = regular expression)"),
    ]
    .iter()
    .enumerate()
    {
        let focused = d.row == i + PATTERN_FIELDS;
        frame.render_widget(
            Line::from(format!(" {} {label}", check(*on))).style(if focused { sel } else { style }),
            row(i as u16 + 6),
        );
    }
    frame.render_widget(
        buttons_line(
            &["OK", "Cancel"],
            if d.row == PATTERN_ROWS {
                usize::from(!d.ok)
            } else {
                usize::MAX
            },
            style,
            sel,
        ),
        Rect {
            x: inner.x,
            y: inner.y + 10,
            width: inner.width,
            height: 1,
        },
    );
}

/// How many matches the results window shows at once. A function of
/// the terminal rather than a note drawing leaves behind, so the keys
/// page by exactly what is on screen without having to be told.
pub fn find_list_rows(area: Rect) -> usize {
    let height = area.height.saturating_sub(4).max(8);
    // the list, then a blank line, the count and the buttons
    height.saturating_sub(2 + 3).max(1) as usize
}

/// MC's find results window: the matches as they arrive, and the six
/// things to do with the one under the cursor.
pub(super) fn draw_find_results(frame: &mut Frame, d: &crate::app::FindResults) {
    use crate::app::FIND_BUTTONS;
    let style = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let area = frame.area();
    let width = area.width.saturating_sub(8).max(30);
    let height = area.height.saturating_sub(4).max(8);
    debug_assert_eq!(
        find_list_rows(area),
        height.saturating_sub(2 + 3).max(1) as usize
    );
    let inner = popup(
        frame,
        centered(width, height, area),
        &format!(" {} ", d.label),
        style,
    );
    let list_rows = find_list_rows(area);
    for i in 0..list_rows {
        let Some(at) = d.top.checked_add(i).filter(|at| *at < d.rows.len()) else {
            break;
        };
        let row = Rect {
            x: inner.x + 1,
            y: inner.y + i as u16,
            width: inner.width.saturating_sub(2),
            height: 1,
        };
        // path:line: text, the path kept and the text cut, since the
        // path is what the row is about
        let width = (row.width as usize).saturating_sub(1);
        let path = d.label_of(at);
        let text = match &d.rows[at].hit {
            None => tail(&path, width),
            Some(hit) => {
                let head = format!("{}:{}: ", tail(&path, width / 2), hit.line);
                let room = width.saturating_sub(head.chars().count());
                format!("{head}{}", hit.text.chars().take(room).collect::<String>())
            }
        };
        let marked = Style::new().fg(th().mark_fg).bg(th().dialog_bg);
        let row_style = match (at == d.selected, d.rows[at].marked) {
            (true, _) => sel,
            (false, true) => marked,
            _ => style,
        };
        let mark = if d.rows[at].marked { '*' } else { ' ' };
        frame.render_widget(
            Line::from(format!("{mark}{text:<width$}")).style(row_style),
            row,
        );
    }
    let count = match d.done {
        Some((matches, scanned)) => format!("{matches} match(es), {scanned} entries scanned"),
        None => format!("searching… {} found", d.rows.len()),
    };
    frame.render_widget(
        Line::from(count).centered().style(style),
        Rect {
            x: inner.x,
            y: inner.y + inner.height.saturating_sub(2),
            width: inner.width,
            height: 1,
        },
    );
    frame.render_widget(
        buttons_line(FIND_BUTTONS, d.button, style, sel),
        Rect {
            x: inner.x,
            y: inner.y + inner.height.saturating_sub(1),
            width: inner.width,
            height: 1,
        },
    );
}

/// The fuzzy finder: the field on top, the best matches under it with
/// the letters that made each match lit, and how much of the tree has
/// been looked at.
/// Alt+X: the actions matching what is typed, with their menu label and
/// the key each is on.
pub(super) fn draw_palette(frame: &mut Frame, d: &crate::app::PaletteDialog) {
    let style = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let area = frame.area();
    let width = area.width.saturating_sub(8).clamp(30, 96);
    let height = area.height.saturating_sub(6).clamp(8, 24);
    let inner = popup(
        frame,
        centered(width, height, area),
        " Command palette ",
        style,
    );
    let line = |y: u16| Rect {
        x: inner.x + 1,
        y: inner.y + y,
        width: inner.width.saturating_sub(2),
        height: 1,
    };
    field_row(frame, line(0), &d.field.value, Some(d.field.cursor));
    let rows = inner.height.saturating_sub(3) as usize;
    let first = d.selected.saturating_sub(rows.saturating_sub(1));
    let w = line(0).width as usize;
    for (i, &at) in d.shown.iter().skip(first).take(rows).enumerate() {
        let row = &d.rows[at];
        let text = format!(
            "{:<22} {:<34} {}",
            row.name,
            fit(&row.label, 34, false),
            row.keys
        );
        let text: String = text.chars().take(w).collect();
        frame.render_widget(
            Line::from(format!("{text:<w$}")).style(if first + i == d.selected {
                sel
            } else {
                style
            }),
            line(1 + i as u16),
        );
    }
    frame.render_widget(
        Line::from(format!(
            "{} of {}   Enter runs it · Esc",
            d.shown.len(),
            d.rows.len()
        ))
        .centered()
        .style(style),
        line(inner.height.saturating_sub(1)),
    );
}

pub(super) fn draw_fuzzy(
    frame: &mut Frame,
    d: &crate::app::FuzzyDialog,
) -> Option<crate::app::DialogRows> {
    let style = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let lit = Style::new()
        .fg(th().mark_fg)
        .bg(th().dialog_bg)
        .add_modifier(Modifier::BOLD);
    let area = frame.area();
    let width = area.width.saturating_sub(8).max(30);
    let height = area.height.saturating_sub(4).max(8);
    let inner = popup(frame, centered(width, height, area), " Fuzzy find ", style);
    let line = |y: u16| Rect {
        x: inner.x + 1,
        y: inner.y + y,
        width: inner.width.saturating_sub(2),
        height: 1,
    };
    field_row(frame, line(0), &d.field.value, Some(d.field.cursor));
    let rows = inner.height.saturating_sub(3) as usize;
    let first = d.selected.saturating_sub(rows.saturating_sub(1));
    let list = crate::app::DialogRows {
        area: Rect {
            y: line(1).y,
            height: rows as u16,
            ..line(1)
        },
        rows: (first..first + rows)
            .map(|at| (at < d.shown.len()).then_some(at))
            .collect(),
    };
    for (i, &at) in d.shown.iter().skip(first).take(rows).enumerate() {
        let (path, is_dir) = &d.all[at];
        let shown = if *is_dir {
            format!("{path}/")
        } else {
            path.clone()
        };
        let chosen = first + i == d.selected;
        let lit_at = rcmd_core::fuzzy::fuzzy_match(&d.field.value, path)
            .map(|m| m.positions)
            .unwrap_or_default();
        let width = line(0).width as usize;
        let spans: Vec<Span> = shown
            .chars()
            .take(width)
            .enumerate()
            .map(|(c, ch)| {
                let style = match (chosen, lit_at.contains(&c)) {
                    (true, _) => sel,
                    (false, true) => lit,
                    _ => style,
                };
                Span::styled(ch.to_string(), style)
            })
            .collect();
        let mut row_line = Line::from(spans);
        if chosen {
            row_line = row_line.style(sel);
        }
        frame.render_widget(row_line, line(1 + i as u16));
    }
    let count = match &d.walking {
        Some(_) => format!("{} of {} so far…", d.shown.len(), d.all.len()),
        None => format!("{} of {}", d.shown.len(), d.all.len()),
    };
    frame.render_widget(
        Line::from(format!(
            "{count}   Enter goes there · F3 view · F4 edit · Esc"
        ))
        .centered()
        .style(style),
        line(inner.height.saturating_sub(1)),
    );
    Some(list)
}

pub(super) fn draw_find(frame: &mut Frame, d: &FindDialog, hits: &mut Vec<(Rect, FormHit)>) {
    use crate::app::{FIND_FIELD_LABELS, FIND_FIELDS, FIND_ROWS, FIND_SWITCHES};
    let style = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    // a field a row, the switches two to a row, the buttons
    let switch_rows = FIND_SWITCHES.len().div_ceil(2);
    let height = (FIND_FIELDS + switch_rows + 5) as u16;
    let inner = popup(
        frame,
        centered(72, height, frame.area()),
        " Find file ",
        style,
    );
    let row = |offset: usize| Rect {
        x: inner.x + 1,
        y: inner.y + offset as u16,
        width: inner.width.saturating_sub(2),
        height: 1,
    };
    const LABEL: u16 = 13;
    for (i, label) in FIND_FIELD_LABELS.iter().enumerate() {
        let at = row(i);
        hits.push((at, FormHit::Row(i)));
        frame.render_widget(Line::from(*label).style(style), at);
        let Some(field) = d.field_at(i) else { continue };
        field_row(
            frame,
            Rect {
                x: at.x + LABEL,
                width: at.width.saturating_sub(LABEL),
                ..at
            },
            &field.value,
            (d.row == i).then_some(field.cursor),
        );
    }
    let check = |on: bool| if on { "[x]" } else { "[ ]" };
    let half = inner.width.saturating_sub(2) / 2;
    for (i, label) in FIND_SWITCHES.iter().enumerate() {
        let focused = d.row == FIND_FIELDS + i;
        let at = row(FIND_FIELDS + 1 + i / 2);
        let at = Rect {
            x: at.x + (i % 2) as u16 * half,
            width: half,
            ..at
        };
        hits.push((at, FormHit::Row(FIND_FIELDS + i)));
        frame.render_widget(
            Line::from(format!("{} {label}", check(d.switch(i)))).style(if focused {
                sel
            } else {
                style
            }),
            at,
        );
    }
    let buttons_at = Rect {
        x: inner.x,
        y: inner.y + (FIND_FIELDS + switch_rows + 2) as u16,
        width: inner.width,
        height: 1,
    };
    for (i, rect) in button_rects(&["OK", "Cancel"], buttons_at)
        .into_iter()
        .enumerate()
    {
        hits.push((rect, FormHit::Button(i)));
    }
    frame.render_widget(
        buttons_line(
            &["OK", "Cancel"],
            if d.row == FIND_ROWS {
                usize::from(!d.ok)
            } else {
                usize::MAX
            },
            style,
            sel,
        ),
        buttons_at,
    );
}

/// The F2 user menu: `[[commands]]` from the config, first nine with
/// digit hotkeys.
pub(super) fn draw_user_menu(
    frame: &mut Frame,
    d: &crate::app::UserMenuDialog,
) -> Option<crate::app::DialogRows> {
    let base = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let commands = d.entries();
    let rows = commands.len().max(1) as u16;
    let area = centered(60, (rows + 2).min(20), frame.area());
    frame.render_widget(Clear, area);
    let title = match d.path.is_empty() {
        true if d.local => " User menu (.mc.menu) ".to_string(),
        true => " User menu ".to_string(),
        false => format!(" {} ", submenu_path(d)),
    };
    let hint = match d.path.is_empty() {
        true => " Enter or 1-9 runs ",
        false => " Enter runs · ← back ",
    };
    let block = Block::bordered()
        .title(title)
        .title_bottom(Line::from(hint).centered())
        .style(base);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let name_w = commands
        .iter()
        .map(|c| c.name.chars().count())
        .max()
        .unwrap_or(0)
        .min(24);
    for (i, cmd) in commands.iter().enumerate() {
        if i as u16 >= inner.height {
            break;
        }
        let row = Rect {
            y: inner.y + i as u16,
            height: 1,
            ..inner
        };
        let hotkey = if i < 9 {
            format!("{}", i + 1)
        } else {
            " ".into()
        };
        // a submenu says so where a command would show its command line
        let what = match cmd.is_submenu() {
            true => format!("{} entries...", cmd.entries.len()),
            false => cmd.run.replace('\n', " ; "),
        };
        let text: String = format!(" {hotkey} {:<name_w$}  {what}", cmd.name)
            .chars()
            .take(inner.width as usize)
            .collect();
        let style = if i == d.row { sel } else { base };
        frame.render_widget(
            Line::from(format!("{text:<w$}", w = inner.width as usize)).style(style),
            row,
        );
    }
    Some(crate::app::DialogRows {
        area: Rect {
            height: (commands.len() as u16).min(inner.height),
            ..inner
        },
        rows: (0..commands.len().min(inner.height as usize))
            .map(Some)
            .collect(),
    })
}

/// The names on the way into a submenu, for its title.
fn submenu_path(d: &crate::app::UserMenuDialog) -> String {
    let mut names = Vec::new();
    let mut here = &d.menu[..];
    for &at in &d.path {
        match here.get(at) {
            Some(entry) => {
                names.push(entry.name.as_str());
                here = &entry.entries;
            }
            None => break,
        }
    }
    names.join(" / ")
}

/// One line of the figure: the trunk, drawn from the ancestors' "does
/// this level still continue below" flags, then this row's corner, then
/// the name. The root draws as its bare path.
fn tree_line(row: &rcmd_core::tree::Row) -> String {
    let mut line = String::new();
    for continues in &row.trunk {
        line.push_str(if *continues { "│  " } else { "   " });
    }
    if row.depth > 0 {
        line.push_str(if row.last { "└─ " } else { "├─ " });
    }
    line.push_str(&row.name);
    line
}

/// The figure itself, scrolled to keep the cursor on screen and padded
/// so the selected row highlights across the full width. Shared by the
/// panel's tree mode and the tree dialog.
pub(super) fn draw_tree_rows(
    frame: &mut Frame,
    area: Rect,
    tree: &Tree,
    base: Style,
    selected: Style,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let height = area.height as usize;
    let width = area.width as usize;
    let cursor = tree.cursor();
    let first = tree.first_visible(height);
    for (i, row) in tree.rows().iter().enumerate().skip(first).take(height) {
        let mut text = format!(" {}", tree_line(row));
        let len = text.chars().count();
        if len > width {
            text = text.chars().take(width).collect();
        } else {
            text.push_str(&" ".repeat(width - len));
        }
        let rect = Rect {
            x: area.x,
            y: area.y + (i - first) as u16,
            width: area.width,
            height: 1,
        };
        let style = if i == cursor { selected } else { base };
        frame.render_widget(Line::from(text).style(style), rect);
    }
}

/// F9 > Command > Directory tree. Enter takes the current panel to the
/// selected directory and closes - the panel's own tree mode is the one
/// that stays open and moves the *other* panel.
/// C-x l / s / v / C-s: the link form. What to point at on top, what to
/// call it below - except when editing a link, which already has a name.
pub(super) fn draw_link(
    frame: &mut Frame,
    d: &crate::app::LinkDialog,
    hits: &mut Vec<(Rect, FormHit)>,
) {
    let base = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let rows = d.rows();
    let area = centered(64, rows as u16 + 4, frame.area());
    let inner = popup(frame, area, d.title(), base);
    let width = inner.width.saturating_sub(2) as usize;
    let row_at = |i: u16| Rect {
        x: inner.x + 1,
        y: inner.y + i,
        width: inner.width.saturating_sub(2),
        height: 1,
    };
    let field = |text: &str, label: &str| {
        let room = width.saturating_sub(label.len());
        format!("{label}{:<room$}", tail(text, room))
    };

    let labels: &[(&str, &str, usize)] = if rows == 1 {
        &[("points at ", "target", 0)]
    } else {
        &[("points at ", "target", 0), ("named     ", "name", 1)]
    };
    for (label, which, row) in labels {
        let text = if *which == "target" {
            &d.target.value
        } else {
            &d.name.value
        };
        frame.render_widget(
            Line::from(field(text, label)).style(if d.row == *row { sel } else { base }),
            row_at(*row as u16),
        );
    }
    let selected = if d.row == rows {
        usize::from(!d.ok)
    } else {
        usize::MAX
    };
    for row in 0..rows {
        hits.push((row_at(row as u16), FormHit::Row(row)));
    }
    for (i, rect) in button_rects(&["OK", "Cancel"], row_at(rows as u16 + 1))
        .into_iter()
        .enumerate()
    {
        hits.push((rect, FormHit::Button(i)));
    }
    frame.render_widget(
        buttons_line(&["OK", "Cancel"], selected, base, sel),
        row_at(rows as u16 + 1),
    );
    if d.row < rows {
        let cursor = if d.row == 0 {
            d.target.cursor
        } else {
            d.name.cursor
        };
        let x = inner.x + 11 + cursor.min(width.saturating_sub(12)) as u16;
        frame.set_cursor_position((x, inner.y + d.row as u16));
    }
}

/// C-x o: MC's chown window - the system's users and groups as two pick
/// lists. Typing an owner is fine when you know the name; picking is
/// what you want when you do not, which is most of the time.
pub(super) fn draw_chown(
    frame: &mut Frame,
    d: &crate::app::ChownDialog,
    hits: &mut Vec<(Rect, FormHit)>,
) {
    use crate::app::{CHOWN_BUTTON_COL, CHOWN_BUTTONS, CHOWN_RECURSE_COL, CHOWN_ROWS};
    let base = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    // an unfocused list still shows where its cursor is, just quietly
    let idle = Style::new()
        .fg(th().dialog_fg)
        .bg(th().dialog_bg)
        .add_modifier(Modifier::REVERSED);
    let head = head_style();
    let area = centered(62, CHOWN_ROWS as u16 + 5, frame.area());
    let inner = popup(frame, area, " Chown ", base);
    let (col_w, gap) = (16u16, 1u16);
    let row_at = |x: u16, w: u16, i: u16| Rect {
        x: inner.x + 1 + x,
        y: inner.y + i,
        width: w,
        height: 1,
    };

    for (index, (title, list, cursor)) in [
        ("User", &d.users, d.user_row),
        ("Group", &d.groups, d.group_row),
    ]
    .into_iter()
    .enumerate()
    {
        let x = index as u16 * (col_w + gap);
        frame.render_widget(Line::from(title).style(head), row_at(x, col_w, 0));
        // scrolled so the cursor stays in view, mid-window
        let first = cursor
            .saturating_sub(CHOWN_ROWS / 2)
            .min(list.len().saturating_sub(CHOWN_ROWS));
        for i in 0..CHOWN_ROWS {
            let Some((_, name)) = list.get(first + i) else {
                break;
            };
            let style = if first + i != cursor {
                base
            } else if d.column == index {
                sel
            } else {
                idle
            };
            // clipped at the end, not the start: `tail` keeps the tail
            // of a path, which for a name is the half you can spare
            let text: String = name.chars().take(col_w as usize).collect();
            frame.render_widget(
                Line::from(format!("{text:<w$}", w = col_w as usize)).style(style),
                row_at(x, col_w, i as u16 + 1),
            );
            hits.push((
                row_at(x, col_w, i as u16 + 1),
                FormHit::Item(index, first + i),
            ));
        }
    }

    // the File section, past both lists
    let facts_x = 2 * (col_w + gap);
    let facts_w = inner.width.saturating_sub(facts_x + 2);
    for (i, fact) in [
        format!(
            "name  {}",
            tail(&d.name, facts_w.saturating_sub(6) as usize)
        ),
        format!("owner {}", d.owner),
        format!("group {}", d.group),
        format!("{} item(s)", d.paths.len()),
    ]
    .iter()
    .enumerate()
    {
        frame.render_widget(
            Line::from(fact.as_str()).style(base),
            row_at(facts_x, facts_w, i as u16 + 1),
        );
    }

    let recurse = format!(
        " {} recurse into directories",
        if d.recurse { "[x]" } else { "[ ]" }
    );
    let width = inner.width.saturating_sub(2) as usize;
    frame.render_widget(
        Line::from(format!("{recurse:<width$}")).style(if d.column == CHOWN_RECURSE_COL {
            sel
        } else {
            base
        }),
        row_at(0, inner.width.saturating_sub(2), CHOWN_ROWS as u16 + 1),
    );
    let selected = if d.column == CHOWN_BUTTON_COL {
        d.button
    } else {
        usize::MAX
    };
    frame.render_widget(
        buttons_line(CHOWN_BUTTONS, selected, base, sel),
        row_at(0, inner.width.saturating_sub(2), CHOWN_ROWS as u16 + 2),
    );
    hits.push((
        row_at(0, inner.width.saturating_sub(2), CHOWN_ROWS as u16 + 1),
        FormHit::Row(CHOWN_RECURSE_COL),
    ));
    let buttons = row_at(0, inner.width.saturating_sub(2), CHOWN_ROWS as u16 + 2);
    for (i, rect) in button_rects(CHOWN_BUTTONS, buttons).into_iter().enumerate() {
        hits.push((rect, FormHit::Button(i)));
    }
}

/// C-x e: mc's chattr window. The flags as check boxes, each with its
/// `lsattr` letter, and the cursor entry's name and flags beside them.
pub(super) fn draw_chattr(frame: &mut Frame, d: &crate::app::ChattrDialog) {
    use crate::app::{CHATTR_BUTTONS, CHATTR_ROWS};
    use rcmd_core::attrs::{FLAGS, letters};
    let base = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    // a heading row, the flags, a blank, the buttons
    let area = centered(64, CHATTR_ROWS as u16 + 5, frame.area());
    let inner = popup(frame, area, " Chattr ", base);
    let row_at = |i: u16| Rect {
        x: inner.x + 1,
        y: inner.y + i,
        width: inner.width.saturating_sub(2),
        height: 1,
    };
    let left = 40usize; // where the File column starts
    frame.render_widget(
        Line::from(format!(" {:<w$}{}", "Flags", "File", w = left - 1)).style(head_style()),
        row_at(0),
    );
    let facts = [
        format!("name  {}", tail(&d.name, 14)),
        format!("was   {}", letters(d.was)),
        format!("now   {}", letters(d.flags)),
    ];
    for (i, (letter, bit, label)) in FLAGS.iter().enumerate() {
        let mark = if d.flags & bit != 0 { "[x]" } else { "[ ]" };
        let row = row_at(i as u16 + 1);
        frame.render_widget(
            Line::from(format!(" {mark} {letter} {label:<w$}", w = left - 9))
                .style(if d.row == i { sel } else { base }),
            Rect {
                width: left as u16,
                ..row
            },
        );
        if let Some(fact) = facts.get(i) {
            frame.render_widget(
                Line::from(fact.as_str()).style(base),
                Rect {
                    x: row.x + left as u16,
                    width: row.width.saturating_sub(left as u16),
                    ..row
                },
            );
        }
    }
    let selected = if d.row == CHATTR_ROWS {
        d.button
    } else {
        usize::MAX
    };
    frame.render_widget(
        buttons_line(CHATTR_BUTTONS, selected, base, sel),
        row_at(CHATTR_ROWS as u16 + 3),
    );
}

/// C-x c: MC's chmod window. The bits on the left as check boxes, what
/// is being changed on the right, and the octal underneath - typing in
/// it moves the boxes, flipping a box rewrites it.
pub(super) fn draw_chmod(
    frame: &mut Frame,
    d: &crate::app::ChmodDialog,
    hits: &mut Vec<(Rect, FormHit)>,
) {
    use crate::app::{CHMOD_BITS, CHMOD_BUTTONS, CHMOD_OCTAL_ROW, CHMOD_RECURSE_ROW, CHMOD_ROWS};
    let base = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let head = head_style();
    // a heading row, the bits, the octal, recurse, a blank, the buttons
    let area = centered(58, CHMOD_BITS.len() as u16 + 7, frame.area());
    let inner = popup(frame, area, " Chmod ", base);
    let row_at = |i: u16| Rect {
        x: inner.x + 1,
        y: inner.y + i,
        width: inner.width.saturating_sub(2),
        height: 1,
    };
    let left = 22usize; // where the File column starts

    frame.render_widget(
        Line::from(format!(" {:<left$}{}", "Permissions", "File")).style(head),
        row_at(0),
    );
    // the File column, beside the first rows of bits
    let facts = [
        format!("name  {}", tail(&d.name, 28)),
        format!("perm  {:04o}", d.mode),
        format!("owner {}", d.owner),
        format!("group {}", d.group),
    ];
    for (i, (label, bit)) in CHMOD_BITS.iter().enumerate() {
        let mark = if d.mode & bit != 0 { "[x]" } else { "[ ]" };
        let text = format!(" {mark} {label}");
        let row = row_at(i as u16 + 1);
        // the bit half highlights on its own; the facts sit past it
        let bit_area = Rect {
            width: left as u16,
            ..row
        };
        frame.render_widget(
            Line::from(format!("{text:<left$}")).style(if d.row == i { sel } else { base }),
            bit_area,
        );
        hits.push((bit_area, FormHit::Row(i)));
        if let Some(fact) = facts.get(i) {
            frame.render_widget(
                Line::from(fact.as_str()).style(base),
                Rect {
                    x: row.x + left as u16,
                    width: row.width.saturating_sub(left as u16),
                    ..row
                },
            );
        }
    }
    let octal_row = CHMOD_OCTAL_ROW as u16 + 1;
    frame.render_widget(
        Line::from(format!(
            " octal {:<w$}",
            d.octal,
            w = left.saturating_sub(7)
        ))
        .style(if d.row == CHMOD_OCTAL_ROW { sel } else { base }),
        Rect {
            width: left as u16,
            ..row_at(octal_row)
        },
    );
    hits.push((
        Rect {
            width: left as u16,
            ..row_at(octal_row)
        },
        FormHit::Row(CHMOD_OCTAL_ROW),
    ));
    hits.push((row_at(octal_row + 1), FormHit::Row(CHMOD_RECURSE_ROW)));
    for (i, rect) in button_rects(CHMOD_BUTTONS, row_at(octal_row + 3))
        .into_iter()
        .enumerate()
    {
        hits.push((rect, FormHit::Button(i)));
    }
    let recurse = format!(
        " {} recurse into directories",
        if d.recurse { "[x]" } else { "[ ]" }
    );
    frame.render_widget(
        Line::from(format!(
            "{recurse:<w$}",
            w = inner.width.saturating_sub(2) as usize
        ))
        .style(if d.row == CHMOD_RECURSE_ROW {
            sel
        } else {
            base
        }),
        row_at(octal_row + 1),
    );
    let selected = if d.row == CHMOD_ROWS {
        d.button
    } else {
        usize::MAX
    };
    frame.render_widget(
        buttons_line(CHMOD_BUTTONS, selected, base, sel),
        row_at(octal_row + 3),
    );
    if d.row == CHMOD_OCTAL_ROW {
        let x = inner.x + 7 + d.octal_cursor.min(8) as u16;
        frame.set_cursor_position((x, inner.y + octal_row));
    }
}

/// F5/F6: MC's copy/move form. The destination on top, the switches
/// that change what the copy does under it, then OK / Background /
/// Cancel - Background starts the job detached, which is otherwise only
/// reachable by pressing b once it is already running.
pub(super) fn draw_transfer(
    frame: &mut Frame,
    d: &crate::app::TransferDialog,
    hits: &mut Vec<(Rect, FormHit)>,
) {
    use crate::app::{TRANSFER_DEST_ROW, TRANSFER_OPTS, TRANSFER_ROWS};
    let base = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    // mask + destination + one row per option + a blank + the buttons
    let area = centered(64, TRANSFER_OPTS.len() as u16 + 6, frame.area());
    let inner = popup(frame, area, &d.title, base);
    let row_at = |i: u16| Rect {
        x: inner.x + 1,
        y: inner.y + i,
        width: inner.width.saturating_sub(2),
        height: 1,
    };
    let width = inner.width.saturating_sub(2) as usize;

    // MC asks for the source mask first, then where it all goes
    // both are input fields and both look like one, focused or not -
    // the cursor says which is being typed into, as in every other form
    let field = |text: &str, label: &str| {
        let room = width.saturating_sub(label.len());
        Line::from(vec![
            Span::styled(label.to_string(), base),
            Span::styled(format!("{:<room$}", tail(text, room)), sel),
        ])
    };
    for row in 0..TRANSFER_ROWS {
        hits.push((row_at(row as u16), FormHit::Row(row)));
    }
    for (i, rect) in button_rects(
        crate::app::TRANSFER_BUTTONS,
        row_at(TRANSFER_ROWS as u16 + 1),
    )
    .into_iter()
    .enumerate()
    {
        hits.push((rect, FormHit::Button(i)));
    }
    frame.render_widget(field(&d.mask.value, " mask "), row_at(0));
    frame.render_widget(
        field(&d.dest.value, " to   "),
        row_at(TRANSFER_DEST_ROW as u16),
    );
    for (i, (label, _)) in TRANSFER_OPTS.iter().enumerate() {
        let mark = if d.checked(i) { "[x]" } else { "[ ]" };
        let text = format!(" {mark} {label}");
        let row = TRANSFER_DEST_ROW + 1 + i;
        frame.render_widget(
            Line::from(format!("{text:<width$}")).style(if d.row == row { sel } else { base }),
            row_at(row as u16),
        );
    }
    let buttons = crate::app::TRANSFER_BUTTONS;
    let selected = if d.row == TRANSFER_ROWS {
        d.button
    } else {
        usize::MAX
    };
    frame.render_widget(
        buttons_line(buttons, selected, base, sel),
        row_at(TRANSFER_ROWS as u16 + 1),
    );
    // the cursor sits in whichever of the two text rows has the focus
    let text_row = match d.row {
        0 => Some((0u16, d.mask.cursor)),
        TRANSFER_DEST_ROW => Some((TRANSFER_DEST_ROW as u16, d.dest.cursor)),
        _ => None,
    };
    if let Some((row, cursor)) = text_row {
        let x = inner.x + 7 + (cursor.min(width.saturating_sub(8)) as u16);
        frame.set_cursor_position((x, inner.y + row));
    }
}

pub(super) fn draw_tree_dialog(frame: &mut Frame, tree: &Tree) {
    let base = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let selected = Style::new().fg(th().select_fg).bg(th().select_bg);
    let area = centered(60, crate::app::TREE_ROWS as u16 + 2, frame.area());
    frame.render_widget(Clear, area);
    let mode = if tree.dynamic() { "dynamic" } else { "static" };
    let hint = if tree.search.is_empty() {
        format!(" Enter cd · F2 rescan · F3 forget · F4 {mode} ")
    } else {
        format!(" search: {} ", tree.search)
    };
    let block = Block::bordered()
        .title(" Directory tree ")
        .title_bottom(Line::from(hint).centered())
        .style(base);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    draw_tree_rows(frame, inner, tree, base, selected);
}

pub(super) fn draw_hotlist(
    frame: &mut Frame,
    app: &App,
    d: &crate::app::HotlistDialog,
) -> Option<crate::app::DialogRows> {
    use crate::app::HotRow;
    let base = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let head = head_style();

    let group = app.hot_group(&d.group);
    let label_w = group
        .iter()
        .map(|e| e.label.chars().count())
        .max()
        .unwrap_or(0)
        .min(16);
    // one drawn line per row, plus the "Recent:" heading, which is a
    // label rather than something the cursor can land on
    let mut lines: Vec<(String, Option<usize>)> = Vec::new();
    let mut recent_seen = false;
    for (at, row) in app.hotlist_rows(d).into_iter().enumerate() {
        match row {
            HotRow::Up => lines.push((" ..".into(), Some(at))),
            HotRow::Group(i) => {
                let label = group.get(i).map(|e| e.label.as_str()).unwrap_or_default();
                lines.push((format!(" {label:<label_w$}  /..."), Some(at)));
            }
            HotRow::Entry(i) => {
                let entry = match group.get(i) {
                    Some(entry) => entry,
                    None => continue,
                };
                let path = abbrev_home(std::path::Path::new(&entry.path));
                lines.push((format!(" {:<label_w$}  {path}", entry.label), Some(at)));
            }
            HotRow::Recent(loc) => {
                if !recent_seen {
                    recent_seen = true;
                    lines.push((" Recent:".into(), None));
                }
                let path = abbrev_home(std::path::Path::new(&loc));
                lines.push((format!("   {path}"), Some(at)));
            }
        }
    }

    let rows = lines.len().max(1) as u16;
    // wide enough for the key legend along the bottom edge, which is
    // the one line in here that must not be cut short
    let area = centered(62, (rows + 2).min(20), frame.area());
    frame.render_widget(Clear, area);
    // the title says where in the tree this is, and what is in hand
    let where_ = match d.group.is_empty() {
        true => " Directory hotlist ".to_string(),
        false => format!(" Hotlist: {} ", app.hotlist_group_path(d)),
    };
    let hint = match (&d.moving, &d.filter) {
        (Some(entry), _) => format!(
            " moving \"{}\" - m puts it here, Esc leaves it ",
            entry.label
        ),
        // while the filter is open it is what the bottom edge is for:
        // the letters are going into it, not into the commands
        (None, Some(needle)) => format!(" search: {needle}_  (Esc clears) "),
        (None, None) => {
            " Enter go · C-s search · a add · g group · e rename · m move · d drop ".into()
        }
    };
    let block = Block::bordered()
        .title(where_)
        .title_bottom(Line::from(hint).centered())
        .style(base);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if lines.is_empty() {
        frame.render_widget(
            Line::from(" empty - press 'a' to add the current directory ").centered(),
            inner,
        );
        return None;
    }
    // keep the selected row in view when the list outgrows the dialog
    let sel_row = lines
        .iter()
        .position(|(_, s)| *s == Some(d.row))
        .unwrap_or(0);
    let first = sel_row.saturating_sub(inner.height.saturating_sub(1) as usize);
    for (i, (text, sel_idx)) in lines.iter().enumerate().skip(first) {
        if (i - first) as u16 >= inner.height {
            break;
        }
        let row = Rect {
            y: inner.y + (i - first) as u16,
            height: 1,
            ..inner
        };
        let text = tail(text, inner.width as usize);
        let style = match sel_idx {
            Some(s) if *s == d.row => sel,
            Some(_) => base,
            None => head,
        };
        frame.render_widget(
            Line::from(format!("{text:<w$}", w = inner.width as usize)).style(style),
            row,
        );
    }
    let shown = lines.len().saturating_sub(first).min(inner.height as usize);
    Some(crate::app::DialogRows {
        area: Rect {
            height: shown as u16,
            ..inner
        },
        // the "Recent:" heading is a line the cursor cannot land on,
        // which is exactly what the None in here means
        rows: lines[first..first + shown]
            .iter()
            .map(|(_, at)| *at)
            .collect(),
    })
}

/// Bulk-rename preview: every rename and delete the edited buffer asks
/// for, awaiting Yes/No - nothing has happened yet.
pub(super) fn draw_rename_preview(frame: &mut Frame, d: &crate::app::RenamePreview) {
    let base = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let danger = Style::new().fg(th().error_fg).bg(th().error_bg);

    let mut lines: Vec<(String, bool)> = d
        .renames
        .iter()
        .map(|(old, new)| (format!(" {} → {new}", old.to_string_lossy()), false))
        .chain(d.deletes.iter().map(|name| {
            (
                format!(" delete {} (to trash)", name.to_string_lossy()),
                true,
            )
        }))
        .collect();
    let max_rows = 12usize;
    if lines.len() > max_rows {
        let hidden = lines.len() - (max_rows - 1);
        lines.truncate(max_rows - 1);
        lines.push((format!(" …and {hidden} more"), false));
    }

    let area = centered(64, (lines.len() as u16 + 4).min(20), frame.area());
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .title(format!(
            " Bulk rename - {} rename(s), {} delete(s) ",
            d.renames.len(),
            d.deletes.len()
        ))
        .style(base);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    for (i, (text, is_delete)) in lines.iter().enumerate() {
        if i as u16 >= inner.height.saturating_sub(2) {
            break;
        }
        let row = Rect {
            y: inner.y + i as u16,
            height: 1,
            ..inner
        };
        frame.render_widget(
            Line::from(tail(text, inner.width as usize)).style(if *is_delete {
                danger
            } else {
                base
            }),
            row,
        );
    }
    let buttons = Rect {
        y: inner.y + inner.height.saturating_sub(1),
        height: 1,
        ..inner
    };
    let selected = usize::from(!d.yes);
    frame.render_widget(
        buttons_line(crate::app::YES_NO, selected, base, sel),
        buttons,
    );
}

pub(super) fn draw_confirm(frame: &mut Frame, d: &ConfirmDialog, hits: &mut Vec<(Rect, FormHit)>) {
    // red is for what cannot be taken back: a permanent delete, an
    // overwrite. The trash and a question are ordinary dialogs.
    let (style, sel) = if d.permanent {
        (
            Style::new().fg(th().error_fg).bg(th().error_bg),
            Style::new().fg(th().dialog_fg).bg(th().dialog_bg),
        )
    } else {
        (
            Style::new().fg(th().dialog_fg).bg(th().dialog_bg),
            Style::new().fg(th().select_fg).bg(th().select_bg),
        )
    };
    let area = centered(52, 6, frame.area());
    let inner = popup(frame, area, &d.title, style);

    let message = Rect {
        y: inner.y + 1,
        height: 1,
        ..inner
    };
    frame.render_widget(
        Line::from(tail(&d.message, inner.width as usize)).centered(),
        message,
    );
    let buttons = Rect {
        y: inner.y + 3,
        height: 1,
        ..inner
    };
    let selected = usize::from(!d.yes);
    frame.render_widget(
        buttons_line(crate::app::YES_NO, selected, style, sel),
        buttons,
    );
    for (i, rect) in button_rects(crate::app::YES_NO, buttons)
        .into_iter()
        .enumerate()
    {
        hits.push((rect, FormHit::Button(i)));
    }
}

/// Host-key confirmation / password prompt during an SFTP connect.
pub(super) fn draw_connect_ask(frame: &mut Frame, ask: &ConnectAsk) {
    match ask {
        ConnectAsk::HostKey { fingerprint, yes } => {
            let style = Style::new().fg(th().error_fg).bg(th().error_bg);
            let sel = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
            let area = centered(68, 8, frame.area());
            let inner = popup(frame, area, " Unknown host ", style);
            let row = |offset: u16| Rect {
                x: inner.x + 1,
                y: inner.y + offset,
                width: inner.width.saturating_sub(2),
                height: 1,
            };
            frame.render_widget(
                Line::from("The authenticity of this host can't be established.").centered(),
                row(1),
            );
            frame.render_widget(
                Line::from(tail(fingerprint, inner.width.saturating_sub(2) as usize)).centered(),
                row(2),
            );
            frame.render_widget(
                Line::from("Trust it and save to known_hosts?").centered(),
                row(3),
            );
            let selected = usize::from(!*yes);
            frame.render_widget(
                buttons_line(crate::app::YES_NO, selected, style, sel),
                row(5),
            );
        }
        ConnectAsk::Password {
            prompt,
            value,
            cursor,
            echo,
        } => {
            let style = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
            let area = centered(56, 6, frame.area());
            let title = match prompt.starts_with("[sudo]") {
                true => " sudo ",
                false => " SSH authentication ",
            };
            let inner = popup(frame, area, title, style);
            let row = |offset: u16| Rect {
                x: inner.x + 1,
                y: inner.y + offset,
                width: inner.width.saturating_sub(2),
                height: 1,
            };
            frame.render_widget(
                Line::from(tail(prompt, inner.width.saturating_sub(2) as usize)),
                row(0),
            );
            let shown = if *echo {
                value.clone()
            } else {
                "*".repeat(value.chars().count())
            };
            field_row(frame, row(1), &shown, Some(*cursor));
            frame.render_widget(
                Line::from("Enter - send   Esc - cancel")
                    .centered()
                    .style(style),
                row(3),
            );
        }
    }
}

/// The C-x j jobs list: every running job with its progress; Enter
/// pulls one to the foreground, c cancels it.
/// M-h and M-H: a history, newest first - the command line's, where
/// Enter puts the selected line back for editing, or the panel's
/// directories, where Enter goes there. `current` marks the entry the
/// panel is on now, which the command line has no notion of.
pub(super) fn draw_history(
    frame: &mut Frame,
    title: &str,
    history: &[String],
    selected: usize,
    current: Option<usize>,
) -> Option<crate::app::DialogRows> {
    let style = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let rows = history.len().min(16) as u16;
    let area = centered(64, rows + 2, frame.area());
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .title(title)
        .title_bottom(Line::from(" Enter picks · Esc cancels ").centered())
        .style(style);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    // keep the selected row in view when the list outgrows the dialog
    let visible = inner.height as usize;
    let first = selected.saturating_sub(visible.saturating_sub(1));
    for (row, (i, cmd)) in history
        .iter()
        .rev()
        .enumerate()
        .skip(first)
        .take(visible)
        .enumerate()
    {
        let line = Rect {
            x: inner.x,
            y: inner.y + row as u16,
            width: inner.width,
            height: 1,
        };
        let mark = if current == Some(history.len() - 1 - i) {
            '*'
        } else {
            ' '
        };
        let text = format!(
            "{mark}{:<width$}",
            tail(cmd, inner.width as usize - 1),
            width = inner.width as usize - 1
        );
        frame.render_widget(
            Line::from(text).style(if i == selected { sel } else { style }),
            line,
        );
    }
    let shown = history.len().saturating_sub(first).min(visible);
    Some(crate::app::DialogRows {
        area: Rect {
            height: shown as u16,
            ..inner
        },
        rows: (0..shown).map(|r| Some(first + r)).collect(),
    })
}

/// The active VFS list: what the panels are sitting on that is not the
/// local filesystem. The panel column is what makes the list actionable
/// - it says which side freeing a row will move.
pub(super) fn draw_vfs(frame: &mut Frame, dialog: &VfsDialog) {
    let base = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let rows = dialog.rows.len().max(1) as u16;
    let area = centered(72, (rows + 2).min(16), frame.area());
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .title(" Active VFS and mounts ")
        .title_bottom(Line::from(" Enter go there · f free · Esc close ").centered())
        .style(base);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if dialog.rows.is_empty() {
        frame.render_widget(Line::from(" nothing open ").centered(), inner);
        return;
    }
    let selected = dialog.selected.min(dialog.rows.len() - 1);
    // the selected row stays in view in a list longer than the dialog
    let shown = inner.height as usize;
    let offset = (selected + 1).saturating_sub(shown);
    let width = inner.width as usize;
    // kind, who is on it, the name, then the detail in a column of its
    // own, as wide as the widest one there is
    let detail_w = dialog
        .rows
        .iter()
        .map(|r| r.detail.chars().count())
        .max()
        .unwrap_or(0);
    let name_w = width.saturating_sub(15 + detail_w + usize::from(detail_w > 0));
    for (i, row) in dialog.rows.iter().enumerate().skip(offset).take(shown) {
        let area = Rect {
            y: inner.y + (i - offset) as u16,
            height: 1,
            ..inner
        };
        let used = match row.used_by.as_slice() {
            [] => "idle".to_string(),
            [0] => "left".to_string(),
            [1] => "right".to_string(),
            _ => "both".to_string(),
        };
        // a connection says what it is by its scheme: sftp, ftp, fish,
        // rclone - and rcmd's own lists, disks and proc and trash
        let kind = match row.kind {
            crate::app::VfsKind::Remote => row.label.split("://").next().unwrap_or("vfs"),
            crate::app::VfsKind::Archive => "arch",
            crate::app::VfsKind::Mount => "disk",
        };
        // a long path keeps its end, where the name is
        let name = match row.label.chars().count() > name_w {
            true => tail(&row.label, name_w),
            false => format!("{:<name_w$}", row.label),
        };
        let text = format!(
            " {:<6} {used:<5}  {name} {}",
            fit(kind, 6, false),
            row.detail
        );
        frame.render_widget(
            Line::from(format!("{text:<width$}")).style(if i == selected { sel } else { base }),
            area,
        );
    }
}

/// The named filter sets, and which the panel is under. Several at
/// once is ordinary: the list is a set of switches, not a menu.
pub(super) fn draw_filters(
    frame: &mut Frame,
    sets: &[crate::config::FilterSet],
    d: &crate::app::FiltersDialog,
) -> Option<crate::app::DialogRows> {
    let base = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let shown = sets
        .len()
        .min(frame.area().height.saturating_sub(4) as usize)
        .max(1);
    let inner = popup(
        frame,
        centered(64, shown as u16 + 2, frame.area()),
        match d.panel {
            Side::Left => " Filter sets (left panel) ",
            Side::Right => " Filter sets (right panel) ",
        },
        base,
    );
    let name_width = 20.min((inner.width as usize).saturating_sub(30));
    for (i, set) in sets.iter().take(shown).enumerate() {
        let row = Rect {
            y: inner.y + i as u16,
            height: 1,
            ..inner
        };
        let text = format!(
            " [{}] {}  {}",
            if d.on.get(i).copied().unwrap_or(false) {
                "x"
            } else {
                " "
            },
            fit(&set.name, name_width, false),
            set.mask,
        );
        frame.render_widget(
            Line::from(format!(
                "{text:<w$}",
                w = (inner.width as usize).saturating_sub(1)
            ))
            .style(if i == d.row { sel } else { base }),
            row,
        );
    }
    Some(crate::app::DialogRows {
        area: Rect {
            height: shown as u16,
            ..inner
        },
        rows: (0..shown).map(Some).collect(),
    })
}

/// The sort groups dialog: whether this panel keeps to the groups, a
/// switch per group with what it matches and whether it goes ahead of
/// the listing or after it, the keys that are this dialog's own, and
/// OK and Cancel.
pub(super) fn draw_sort_groups(
    frame: &mut Frame,
    d: &crate::app::SortGroupsDialog,
    hits: &mut Vec<(Rect, FormHit)>,
) {
    let base = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let hint = base.add_modifier(Modifier::DIM);
    // the switch, a rule, the list, a rule, the keys, the buttons
    let room = frame.area().height.saturating_sub(8) as usize;
    let shown = d.rows.len().min(room).max(1);
    let inner = popup(
        frame,
        centered(66, shown as u16 + 7, frame.area()),
        " Group by kind of file ",
        base,
    );
    let line = |y: u16| Rect {
        y: inner.y + y,
        height: 1,
        ..inner
    };
    let width = (inner.width as usize).saturating_sub(1);
    let row_text = |text: String, focused: bool| {
        Line::from(format!("{text:<width$}")).style(if focused { sel } else { base })
    };
    let side = match d.panel {
        Side::Left => "left",
        Side::Right => "right",
    };
    frame.render_widget(
        row_text(
            format!(
                " [{}] Sort the {side} panel by these groups",
                if d.use_here { "x" } else { " " }
            ),
            d.row == 0,
        ),
        line(0),
    );
    hits.push((line(0), FormHit::Row(0)));
    let rule = "\u{2500}".repeat(inner.width as usize);
    frame.render_widget(Line::from(rule.clone()).style(base), line(1));
    // the focused group stays in view in a list longer than the screen
    let focused = d.group().unwrap_or(0);
    let offset = (focused + 1).saturating_sub(shown);
    let name_width = 14.min(width.saturating_sub(30));
    let masks_width = width.saturating_sub(name_width + 16);
    for (i, row) in d.rows.iter().enumerate().skip(offset).take(shown) {
        let at = line(2 + (i - offset) as u16);
        let matches = row.rule.pattern.as_deref().or(row.rule.kind.as_deref());
        let text = format!(
            " [{}] {}  {}  {}",
            if row.on { "x" } else { " " },
            fit(&row.rule.label(), name_width, false),
            fit(matches.unwrap_or_default(), masks_width, false),
            if row.rule.is_last() { "last " } else { "first" },
        );
        frame.render_widget(row_text(text, d.group() == Some(i)), at);
        hits.push((at, FormHit::Row(i + 1)));
    }
    let below = 2 + shown as u16;
    frame.render_widget(Line::from(rule).style(base), line(below));
    frame.render_widget(
        Line::from(" Space tick  M-Up/Down order  l first/last  + cursor's type").style(hint),
        line(below + 1),
    );
    let buttons = line(below + 2);
    for (i, rect) in button_rects(&["OK", "Cancel"], buttons)
        .into_iter()
        .enumerate()
    {
        hits.push((rect, FormHit::Button(i)));
    }
    let on_buttons = d.row == d.buttons_row();
    frame.render_widget(
        buttons_line(
            &["OK", "Cancel"],
            match on_buttons {
                true => usize::from(!d.ok),
                false => usize::MAX,
            },
            base,
            sel,
        ),
        buttons,
    );
}

/// The synchronize plan: one row per difference, the arrow saying
/// which way it would be copied and the note saying why it is here.
pub(super) fn draw_sync(
    frame: &mut Frame,
    d: &crate::app::SyncDialog,
) -> Option<crate::app::DialogRows> {
    let base = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    // a row switched off is still readable, just not shouting
    let off = Style::new()
        .fg(th().dialog_fg)
        .bg(th().dialog_bg)
        .add_modifier(Modifier::DIM);
    let width = frame.area().width.saturating_sub(6).clamp(40, 90);
    let shown = d
        .rows
        .len()
        .min(frame.area().height.saturating_sub(8) as usize)
        .max(1);
    let area = centered(width, shown as u16 + 4, frame.area());
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .title(" Synchronize directories ")
        .title_bottom(
            Line::from(
                " Space skip · ←/→ way · m mirror · +/- mask · F3 diff · a all · Enter run ",
            )
            .centered(),
        )
        .style(base);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let on = d.rows.iter().filter(|r| r.on).count();
    // the two directories and how much of the plan is switched on, in
    // the room that is left after the counts
    let mirror = match d.mirror {
        crate::app::Mirror::Off => "",
        crate::app::Mirror::Right => "  mirror -->",
        crate::app::Mirror::Left => "  mirror <--",
    };
    let room = (inner.width as usize).saturating_sub(24 + mirror.len()) / 2;
    let header = match &d.mask {
        Some((field, on)) => format!(
            " {} rows matching: {}",
            if *on { "switch on" } else { "switch off" },
            field.value
        ),
        None => format!(
            " {on} of {} on{mirror}   {} --> <-- {}",
            d.rows.len(),
            fit(&d.left, room, false).trim_end(),
            fit(&d.right, room, false).trim_end(),
        ),
    };
    frame.render_widget(Line::from(header).style(base), Rect { height: 1, ..inner });
    if let Some((field, on)) = &d.mask {
        let label = if *on {
            " switch on rows matching: "
        } else {
            " switch off rows matching: "
        };
        let x = inner.x + (label.chars().count() + field.cursor) as u16;
        frame.set_cursor_position((x.min(inner.right().saturating_sub(1)), inner.y));
    }
    // keep the cursor row inside the window whatever `top` says
    let top = d
        .top
        .min(d.cursor)
        .max((d.cursor + 1).saturating_sub(shown));
    // the notes are the reason for each row: they get the room they
    // need, and the path the rest
    let note_width = d
        .rows
        .iter()
        .map(|r| r.note.len())
        .max()
        .unwrap_or(0)
        .min(44);
    let name_width = (inner.width as usize)
        .saturating_sub(13 + note_width)
        .max(10);
    for i in 0..shown {
        let Some(row) = d.rows.get(top + i) else {
            break;
        };
        let line = Rect {
            y: inner.y + 2 + i as u16,
            height: 1,
            ..inner
        };
        let style = match (top + i == d.cursor, row.on) {
            (true, _) => sel,
            (false, true) => base,
            (false, false) => off,
        };
        let way = match row.step {
            rcmd_core::fsops::SyncStep::ToRight => "-->",
            rcmd_core::fsops::SyncStep::ToLeft => "<--",
            rcmd_core::fsops::SyncStep::DeleteLeft => "del <",
            rcmd_core::fsops::SyncStep::DeleteRight => "> del",
        };
        let dir = if row.left.or(row.right) == Some(true) {
            "/"
        } else {
            ""
        };
        let text = format!(
            " [{}] {} {way:<5} {}",
            if row.on { "x" } else { " " },
            fit(&format!("{}{dir}", row.rel.display()), name_width, false),
            row.note,
        );
        frame.render_widget(
            Line::from(format!(
                "{text:<w$}",
                w = (inner.width as usize).saturating_sub(1)
            ))
            .style(style),
            line,
        );
    }
    Some(crate::app::DialogRows {
        area: Rect {
            y: inner.y + 2,
            height: shown as u16,
            ..inner
        },
        rows: (0..shown).map(|i| Some(top + i)).collect(),
    })
}

pub(super) fn draw_jobs(
    frame: &mut Frame,
    jobs: &[Job],
    selected: usize,
) -> Option<crate::app::DialogRows> {
    let base = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let rows = jobs.len().max(1) as u16;
    let area = centered(70, (rows + 2).min(16), frame.area());
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .title(" Jobs ")
        .title_bottom(Line::from(" Enter foreground · p pause · c cancel · Esc close ").centered())
        .style(base);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if jobs.is_empty() {
        frame.render_widget(Line::from(" nothing running ").centered(), inner);
        return None;
    }
    let selected = selected.min(jobs.len() - 1);
    for (i, job) in jobs.iter().enumerate() {
        if i as u16 >= inner.height {
            break;
        }
        let row = Rect {
            y: inner.y + i as u16,
            height: 1,
            ..inner
        };
        let pct = (job.bytes_done * 100)
            .checked_div(job.total_bytes)
            .or_else(|| (job.files_done * 100).checked_div(job.total_files))
            .map(|p| format!("{p:>3}%"))
            .unwrap_or_else(|| "  …%".into());
        let counts = format!("{}/{}", job.files_done, job.total_files);
        let state = if job.handle.is_held() {
            "queued  "
        } else if job.handle.is_paused() {
            "paused  "
        } else {
            ""
        };
        let text = tail(
            &format!(" {pct} {counts:>9}  {state}{}", job.title.trim()),
            inner.width as usize,
        );
        frame.render_widget(
            Line::from(format!("{text:<w$}", w = inner.width as usize)).style(if i == selected {
                sel
            } else {
                base
            }),
            row,
        );
    }
    let shown = jobs.len().min(inner.height as usize);
    Some(crate::app::DialogRows {
        area: Rect {
            height: shown as u16,
            ..inner
        },
        rows: (0..shown).map(Some).collect(),
    })
}

/// "2:05", or "1:02:05" once it runs past an hour. Anything longer than
/// a day is not a number worth printing.
pub(super) fn human_time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 || seconds > 86_400.0 {
        return "--:--".into();
    }
    let total = seconds.round() as u64;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Throughput, in the same units the panels use for sizes.
pub(super) fn human_rate(bytes_per_second: f64) -> String {
    if !bytes_per_second.is_finite() || bytes_per_second < 1.0 {
        return String::new();
    }
    format!("{}/s", human_size(bytes_per_second as u64))
}

pub(super) fn draw_job(frame: &mut Frame, job: &Job) {
    let style = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let area = centered(64, 9, frame.area());
    let inner = popup(frame, area, &job.title, style);
    let width = inner.width.saturating_sub(2) as usize;

    let row = |offset: u16| Rect {
        x: inner.x + 1,
        y: inner.y + offset,
        width: inner.width.saturating_sub(2),
        height: 1,
    };

    frame.render_widget(
        Line::from(tail(&job.current.display().to_string(), width)),
        row(1),
    );
    let counts = if job.total_files > 0 {
        format!("{}/{} item(s)", job.files_done, job.total_files)
    } else {
        format!("{} item(s)", job.files_done)
    };
    // rate and time left share the counts row, pushed to the right
    let rate = human_rate(job.rate());
    let eta = job
        .eta()
        .map(|left| format!("eta {}", human_time(left)))
        .unwrap_or_default();
    let right = format!("{rate}   {eta}");
    let gap = width.saturating_sub(counts.chars().count() + right.chars().count());
    frame.render_widget(
        Line::from(format!("{counts}{}{right}", " ".repeat(gap))),
        row(2),
    );
    let bar = |ratio: f64| {
        Gauge::default()
            .ratio(ratio.clamp(0.0, 1.0))
            .gauge_style(Style::new().fg(th().panel_bg).bg(th().dialog_bg))
    };
    if job.total_bytes > 0 {
        frame.render_widget(bar(job.bytes_done as f64 / job.total_bytes as f64), row(3));
    }
    // the file in hand gets its own bar - on one big file the total bar
    // barely moves, which looks like a hang
    if job.file_total > 0 {
        frame.render_widget(bar(job.file_done as f64 / job.file_total as f64), row(4));
    }
    frame.render_widget(
        Line::from(match job.handle.is_paused() {
            true => "paused - p goes on   Esc - cancel",
            false => "Esc - cancel   b - background   p - pause",
        })
        .centered()
        .style(style),
        row(5),
    );
}

pub(super) fn draw_ask(frame: &mut Frame, ask: &Ask, button: usize) {
    let style = Style::new().fg(th().error_fg).bg(th().error_bg);
    let sel = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let rows = ask.button_rows();
    // path + the two facts lines (or the message) + a blank + the buttons
    let height = 3 + rows.len() as u16 + 3;
    let area = centered(68, height, frame.area());
    let width = area.width.saturating_sub(4) as usize;

    let facts = |label: &str, f: &FileFacts| {
        let when = f.mtime.map(format_time).unwrap_or_else(|| "unknown".into());
        format!("{label} {:>9}  {when}", human_size(f.size))
    };
    let (title, lines) = match ask {
        // MC puts both files on screen, because "overwrite?" is not a
        // question anyone can answer without knowing which is which
        Ask::Overwrite { path, src, dst, .. } => (
            " File exists ",
            vec![
                tail(&path.display().to_string(), width),
                facts("source", src),
                facts("target", dst),
            ],
        ),
        Ask::Error { path, message } => (
            " Error ",
            vec![
                tail(&path.display().to_string(), width),
                tail(message, width),
            ],
        ),
    };
    let inner = popup(frame, area, title, style);
    let row_at = |offset: u16| Rect {
        x: inner.x + 1,
        y: inner.y + offset,
        width: inner.width.saturating_sub(2),
        height: 1,
    };
    for (i, text) in lines.iter().enumerate() {
        frame.render_widget(Line::from(text.as_str()).centered(), row_at(i as u16));
    }
    let mut first = 0;
    for (r, len) in rows.iter().enumerate() {
        let labels = &ask.buttons()[first..first + len];
        // the selected button is only in this row when the index is
        let selected = button.checked_sub(first).filter(|i| *i < *len);
        frame.render_widget(
            buttons_line(labels, selected.unwrap_or(usize::MAX), style, sel),
            row_at(lines.len() as u16 + 1 + r as u16),
        );
        first += len;
    }
}
