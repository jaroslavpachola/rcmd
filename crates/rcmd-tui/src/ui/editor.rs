//! The editor's screen: lines with their gutter and marks, the
//! cursor, the selection, and its options form.

use super::*;

/// Screen column of character `col` in `text`, with 8-wide tab stops -
/// must match how [`draw_editor`] expands lines.
pub fn screen_col(text: &str, col: usize) -> usize {
    rcmd_edit::screen_col(text, col, tab_size())
}

/// How wide a tab is in the editor, from the editor options. A global
/// like the theme, for the same reason: the line renderers are free
/// functions and every one of them has to agree.
static TAB_SIZE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(8);

/// Tabs and trailing blanks drawn as `→` and `·`, and the right
/// margin's column (0 = none): editor looks, global as the tab size is.
static SHOW_WHITESPACE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static MARGIN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The editor's looks from the options: tab width, whitespace, margin.
pub fn set_editor_look(config: &crate::config::Config) {
    set_tab_size(config.edit_tab_size as usize);
    SHOW_WHITESPACE.store(
        config.edit_show_whitespace,
        std::sync::atomic::Ordering::Relaxed,
    );
    MARGIN.store(
        config.edit_margin as usize,
        std::sync::atomic::Ordering::Relaxed,
    );
}

fn show_whitespace() -> bool {
    SHOW_WHITESPACE.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_tab_size(size: usize) {
    TAB_SIZE.store(size.clamp(1, 16), std::sync::atomic::Ordering::Relaxed);
}

pub fn tab_size() -> usize {
    TAB_SIZE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Wrapped-segment count of an editor line at `cols` wide (always ≥ 1;
/// an exact-multiple width gets an extra row so the cursor can sit at
/// the line end).
pub fn ed_line_segs(ed: &rcmd_edit::Editor, line: usize, cols: usize) -> usize {
    screen_col(&ed.line(line), ed.line_len(line)) / cols.max(1) + 1
}

/// One row of the editor's line-number gutter. `None` on a wrapped
/// continuation row, which belongs to the line above and so is not
/// numbered again.
/// The bottom bar of a full-screen view: what the keys do, and the
/// note pushed to the right. The note is what the program just said, so
/// it gets the room it needs and the key list is what gets cut - the
/// other way round the message vanishes exactly when it matters.
fn gutter_line(line: Option<usize>, marked: bool, change: u8, width: usize) -> Line<'static> {
    use crate::app::change::{ADDED, CHANGED, DELETED_BELOW};
    let style = Style::new().fg(th().header_fg).bg(th().panel_bg);
    let mark = Style::new().fg(th().mark_fg).bg(th().panel_bg);
    let num = match line {
        Some(idx) => (idx + 1).to_string(),
        None => String::new(),
    };
    let pad = width.saturating_sub(2);
    // the last column says how the line stands next to the saved text:
    // + new, ~ changed, _ saved lines gone from below it
    let changed = match change {
        c if c & ADDED != 0 => "+",
        c if c & CHANGED != 0 => "~",
        c if c & DELETED_BELOW != 0 => "_",
        _ => " ",
    };
    Line::from(vec![
        Span::styled(format!("{num:>pad$}"), style),
        // the bookmark sits next to its number rather than in the text,
        // where it would move the line sideways
        Span::styled(if marked { "*" } else { " " }, mark),
        Span::styled(changed, mark),
    ])
}

/// One editor line as styled spans: syntax colors, selection overlay,
/// tab expansion and horizontal clipping in a single pass.
#[allow(clippy::too_many_arguments)]
fn editor_line(
    text: &str,
    spans: &[(usize, usize, [u8; 3])],
    sel: Option<(usize, usize)>,
    left: usize,
    cols: usize,
    base: Style,
    sel_style: Style,
) -> Line<'static> {
    let mut out: Vec<Span> = Vec::new();
    let mut run = String::new();
    let mut run_style = base;
    let mut span_i = 0usize;
    let mut scol = 0usize;
    let flush = |run: &mut String, style: Style, out: &mut Vec<Span>| {
        if !run.is_empty() {
            out.push(Span::styled(std::mem::take(run), style));
        }
    };
    // where the trailing blanks start, for showing them
    let show_ws = show_whitespace();
    let trailing_from = text.trim_end_matches([' ', '\t']).chars().count();
    let line_chars = text.chars().count();
    for (idx, c) in text.chars().chain(std::iter::once(' ')).enumerate() {
        // the trailing space stands in for the newline cell so a
        // selection that spans lines shows on the line end
        if scol >= left + cols {
            break;
        }
        while span_i < spans.len() && spans[span_i].1 <= idx {
            span_i += 1;
        }
        let mut style = base;
        if let Some(&(a, b, rgb)) = spans.get(span_i)
            && idx >= a
            && idx < b
        {
            style = base.fg(Color::Rgb(rgb[0], rgb[1], rgb[2]));
        }
        if let Some((a, b)) = sel
            && idx >= a
            && idx < b
        {
            style = sel_style;
        }
        if style != run_style {
            flush(&mut run, run_style, &mut out);
            run_style = style;
        }
        let width = rcmd_edit::cell_width(c, scol, tab_size());
        let visible = |at: usize| at >= left && at < left + cols;
        match c {
            // a tab shown: an arrow in its first cell
            '\t' if show_ws => run.extend(
                (0..width)
                    .filter(|k| visible(scol + k))
                    .map(|k| if k == 0 { '\u{2192}' } else { ' ' }),
            ),
            ' ' if show_ws && idx >= trailing_from && idx < line_chars => {
                if visible(scol) {
                    run.push('\u{b7}');
                }
            }
            '\t' => run.extend((0..width).filter(|k| visible(scol + k)).map(|_| ' ')),
            c if (c as u32) < 0x20 => {
                if visible(scol) {
                    run.push('\u{b7}');
                }
            }
            // a combining mark rides on the cell before it
            _ if width == 0 => {
                if scol > left && scol <= left + cols {
                    run.push(c);
                }
            }
            // a wide character cut by either edge shows as the half
            // that is on screen: blank cells, so nothing after it moves
            c if (0..width).all(|k| visible(scol + k)) => run.push(c),
            _ => run.extend((0..width).filter(|k| visible(scol + k)).map(|_| ' ')),
        }
        scol += width;
    }
    flush(&mut run, run_style, &mut out);
    Line::from(out)
}

/// The editor's key bar. A const rather than a literal in the middle
/// of the drawing code: it is one line too long to sit there without
/// being wrapped, and a wrapped string literal keeps its indentation.
const EDITOR_KEYBAR: [&str; 10] = [
    "", "Save", "Mark", "Replac", "Copy", "Move", "Search", "DelLn", "PullDn", "Quit",
];

pub(super) fn draw_editor(frame: &mut Frame, app: &mut App) {
    let Some(st) = app.editor_mut() else {
        return;
    };
    let [title_area, content, bottom] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    // mc's line state column: the numbers, and a mark for a bookmarked
    // line so the bookmarks are visible rather than only jumpable
    let gutter_w = if st.line_numbers {
        st.ed.line_count().to_string().chars().count().max(3) + 2
    } else {
        0
    };
    let [gutter, content] =
        Layout::horizontal([Constraint::Length(gutter_w as u16), Constraint::Min(1)])
            .areas(content);
    st.gutter = gutter.width as usize;
    if gutter.width > 0 {
        st.refresh_marks();
    }
    st.rows = content.height as usize;
    st.cols = content.width as usize;

    let base = Style::new().fg(th().panel_fg).bg(th().panel_bg);
    let bar = Style::new().fg(th().select_fg).bg(th().select_bg);
    let sel_style = Style::new().fg(th().select_fg).bg(th().select_bg);

    let modified = if st.ed.modified() { " [+]" } else { "" };
    let charset = match st.ed.charset {
        None => String::new(),
        Some(enc) => format!("  [{}]", rcmd_core::charset::label_of(enc)),
    };
    let pos = format!(
        "{charset} {}:{}  {} lines  {} ",
        st.ed.cursor.line + 1,
        st.ed.cursor.col + 1,
        st.ed.line_count(),
        st.ed.line_ending(),
    );
    // a note (saved, search wrapped, ...) follows the title, where the
    // eye already is; the button bar below is mc's and stays put
    let title = match &st.note {
        Some(note) => format!(" {}{modified}  {}", st.title, note.trim()),
        None => format!(" {}{modified}", st.title),
    };
    frame.render_widget(
        Line::from(format!(
            "{title}{pos:>w$}",
            w = (title_area.width as usize).saturating_sub(title.chars().count())
        ))
        .style(bar),
        title_area,
    );

    frame.render_widget(ratatui::widgets::Block::new().style(base), content);
    let rows = st.rows;
    let all_spans = match st.hl.as_mut() {
        Some(hl) => hl.range_spans(&mut st.ed, st.top, rows),
        None => vec![Vec::new(); rows],
    };
    if st.wrap {
        // soft-wrap: walk (line, segment) pairs from the top row; each
        // segment reuses the clipping renderer with its own left edge
        let cols = st.wrap_width();
        let empty: Vec<(usize, usize, [u8; 3])> = Vec::new();
        let mut line_idx = st.top;
        let mut seg = st.top_seg;
        for row in 0..rows {
            if line_idx >= st.ed.line_count() {
                break;
            }
            let row_area = Rect {
                y: content.y + row as u16,
                height: 1,
                ..content
            };
            let text = st.ed.line(line_idx);
            if gutter.width > 0 {
                frame.render_widget(
                    gutter_line(
                        (seg == 0).then_some(line_idx),
                        seg == 0 && st.bookmarks.binary_search(&line_idx).is_ok(),
                        match seg {
                            0 => st.marks.1.get(line_idx).copied().unwrap_or(0),
                            _ => 0,
                        },
                        gutter.width as usize,
                    ),
                    Rect {
                        y: content.y + row as u16,
                        height: 1,
                        ..gutter
                    },
                );
            }
            let spans = all_spans.get(line_idx - st.top).unwrap_or(&empty);
            let line = editor_line(
                &text,
                spans,
                st.ed.sel_on_line(line_idx),
                seg * cols,
                cols,
                base,
                sel_style,
            );
            frame.render_widget(line, row_area);
            if line_idx == st.ed.cursor.line {
                let scol = screen_col(&text, st.ed.cursor.col);
                if scol / cols == seg {
                    frame.set_cursor_position((
                        content.x + (scol % cols) as u16,
                        content.y + row as u16,
                    ));
                }
            }
            seg += 1;
            if seg >= ed_line_segs(&st.ed, line_idx, cols) {
                line_idx += 1;
                seg = 0;
            }
        }
    } else {
        for (row, spans) in all_spans.iter().enumerate().take(rows) {
            let idx = st.top + row;
            if idx >= st.ed.line_count() {
                break;
            }
            let row_area = Rect {
                y: content.y + row as u16,
                height: 1,
                ..content
            };
            let text = st.ed.line(idx);
            if gutter.width > 0 {
                frame.render_widget(
                    gutter_line(
                        Some(idx),
                        st.bookmarks.binary_search(&idx).is_ok(),
                        st.marks.1.get(idx).copied().unwrap_or(0),
                        gutter.width as usize,
                    ),
                    Rect {
                        y: content.y + row as u16,
                        height: 1,
                        ..gutter
                    },
                );
            }
            let line = editor_line(
                &text,
                spans,
                st.ed.sel_on_line(idx),
                st.left,
                st.cols,
                base,
                sel_style,
            );
            frame.render_widget(line, row_area);
        }
        // hardware cursor on the edit position
        let cur_line = st.ed.line(st.ed.cursor.line);
        let scol = screen_col(&cur_line, st.ed.cursor.col);
        if st.ed.cursor.line >= st.top
            && st.ed.cursor.line < st.top + rows
            && scol >= st.left
            && scol < st.left + st.cols
        {
            frame.set_cursor_position((
                content.x + (scol - st.left) as u16,
                content.y + (st.ed.cursor.line - st.top) as u16,
            ));
        }
    }

    // the right margin: a tinted column at its place, where the text
    // is not wrapped (wrapped text has no one column to mark)
    let margin = MARGIN.load(std::sync::atomic::Ordering::Relaxed);
    if margin > 0 && !st.wrap && margin >= st.left && margin - st.left < content.width as usize {
        let x = content.x + (margin - st.left) as u16;
        let buf = frame.buffer_mut();
        for y in content.y..content.y + content.height {
            buf[(x, y)].set_bg(th().header_fg);
        }
    }

    draw_keybar_labels(frame, bottom, &EDITOR_KEYBAR);

    match &st.prompt {
        None => {}
        Some(EditPrompt::Search(dialog)) => draw_view_search(frame, dialog),
        Some(EditPrompt::ReplaceFind(field)) => {
            let style = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
            let inner = popup(
                frame,
                centered(50, 5, frame.area()),
                " Replace (regex) ",
                style,
            );
            draw_field(frame, inner, &field.value, field.cursor);
        }
        Some(EditPrompt::ReplaceWith { field, .. }) => {
            let style = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
            let inner = popup(
                frame,
                centered(50, 5, frame.area()),
                " Replace with ",
                style,
            );
            draw_field(frame, inner, &field.value, field.cursor);
        }
        Some(EditPrompt::ConfirmReplace { count, button, .. }) => {
            let style = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
            let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
            let inner = popup(frame, centered(56, 6, frame.area()), " Replace? ", style);
            let row = |offset: u16| Rect {
                x: inner.x + 1,
                y: inner.y + offset,
                width: inner.width.saturating_sub(2),
                height: 1,
            };
            frame.render_widget(
                Line::from(format!("{count} replaced so far")).centered(),
                row(1),
            );
            frame.render_widget(
                buttons_line(&["Replace", "Skip", "All", "Quit"], *button, style, sel),
                row(3),
            );
        }
        Some(EditPrompt::Goto { value, cursor }) => {
            let style = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
            let inner = popup(frame, centered(40, 5, frame.area()), " Go to line ", style);
            draw_field(frame, inner, value, *cursor);
        }
        Some(EditPrompt::Syntax { row, top }) => {
            draw_pick_list(frame, " Syntax ", &crate::app::syntax_rows(), *row, *top);
        }
        Some(EditPrompt::Charset(row)) => {
            draw_pick_list(frame, " Codepage ", &crate::app::CHARSET_ROWS, *row, 0);
        }
        Some(EditPrompt::Options(d)) => draw_edit_options(frame, d),
        Some(EditPrompt::SaveAs(field)) => {
            let style = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
            let inner = popup(frame, centered(64, 5, frame.area()), " Save as ", style);
            draw_field(frame, inner, &field.value, field.cursor);
        }
        Some(EditPrompt::Clobber { button }) => {
            let style = Style::new().fg(th().error_fg).bg(th().error_bg);
            let sel = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
            let inner = popup(
                frame,
                centered(60, 7, frame.area()),
                " Changed on disk ",
                style,
            );
            let row = |offset: u16| Rect {
                x: inner.x + 1,
                y: inner.y + offset,
                width: inner.width.saturating_sub(2),
                height: 1,
            };
            frame.render_widget(
                Line::from("The file was changed on disk since it was opened.").centered(),
                row(1),
            );
            frame.render_widget(
                Line::from("Saving now throws that change away.").centered(),
                row(2),
            );
            frame.render_widget(
                buttons_line(&["Overwrite", "Cancel"], *button, style, sel),
                row(4),
            );
        }
        Some(EditPrompt::Complete {
            words, selected, ..
        }) => {
            let rows: Vec<&str> = words.iter().map(String::as_str).collect();
            draw_pick_list(frame, " Complete ", &rows, *selected, 0);
        }
        Some(EditPrompt::ConfirmQuit { button }) => {
            let style = Style::new().fg(th().error_fg).bg(th().error_bg);
            let sel = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
            let inner = popup(
                frame,
                centered(56, 6, frame.area()),
                " Unsaved changes ",
                style,
            );
            let row = |offset: u16| Rect {
                x: inner.x + 1,
                y: inner.y + offset,
                width: inner.width.saturating_sub(2),
                height: 1,
            };
            frame.render_widget(
                Line::from("The file was modified. Save it?").centered(),
                row(1),
            );
            frame.render_widget(
                buttons_line(&["Save", "Discard", "Cancel"], *button, style, sel),
                row(3),
            );
        }
    }

    // the menu bar goes over the title row, as it does in mc: it is
    // only there while it is open
    if let Some(ms) = &st.menu {
        draw_menu_of(frame, ms, crate::app::EDIT_MENUS);
    }
}

/// mc's editor options, as a form: two numbers nudged with Left/Right
/// and three switches ticked with Space.
fn draw_edit_options(frame: &mut Frame, d: &crate::app::EditOptions) {
    use crate::app::{EDIT_OPTION_ROWS, EditOpt};
    let base = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let rows = EDIT_OPTION_ROWS.len() as u16;
    let inner = popup(
        frame,
        centered(48, rows + 4, frame.area()),
        " Editor options ",
        base,
    );
    let check = |on: bool| if on { "[x]" } else { "[ ]" };
    for (i, (opt, label)) in EDIT_OPTION_ROWS.iter().enumerate() {
        let row = Rect {
            x: inner.x + 1,
            y: inner.y + i as u16,
            width: inner.width.saturating_sub(2),
            height: 1,
        };
        let width = row.width as usize;
        let text = match opt {
            EditOpt::TabSize | EditOpt::WrapColumn => {
                format!(" {label:<26}{}  (Left/Right)", d.value(*opt))
            }
            other => format!(" {} {label}", check(d.get(*other))),
        };
        let style = if d.cursor == i { sel } else { base };
        frame.render_widget(Line::from(format!("{text:<width$}")).style(style), row);
    }
    let buttons = Rect {
        x: inner.x,
        y: inner.y + rows + 1,
        width: inner.width,
        height: 1,
    };
    let selected = if d.cursor == EDIT_OPTION_ROWS.len() {
        usize::from(!d.ok)
    } else {
        usize::MAX
    };
    frame.render_widget(
        buttons_line(&["OK", "Cancel"], selected, base, sel),
        buttons,
    );
}
