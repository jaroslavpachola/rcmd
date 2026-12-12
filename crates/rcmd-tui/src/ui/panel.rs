//! A panel and what is drawn about it: the listing in its formats, the
//! frame and its titles, the info and quick view panes, the mini
//! status, quick search and the command line.

use super::*;

/// Everything drawn around a panel's listing: which side is focused,
/// its git status, free space and whether the mini status is on.
pub(super) struct Chrome<'a> {
    pub(super) active: bool,
    pub(super) git: Option<&'a GitStatus>,
    pub(super) disk: Option<(u64, u64)>,
    /// The framed row above the bottom edge, when this panel has one.
    pub(super) mini: Option<Line<'static>>,
    /// Name columns in a brief listing (MC shows two).
    pub(super) columns: u16,
    /// The figure to draw instead of the listing, in tree mode.
    pub(super) tree: Option<&'a Tree>,
    /// The parsed `listing_format`, drawn in user mode.
    pub(super) format: &'a Format,
    /// Disk usage mode: the Full listing's date column is a bar.
    pub(super) usage: bool,
}

/// The column a panel's scrollbar runs down: its right border, beside
/// the listing's rows. `None` for a panel too short to have one.
pub fn panel_scroll_track(area: Rect, mini: bool) -> Option<Rect> {
    let rows = area
        .height
        .saturating_sub(3 + MINI_STATUS_ROWS * u16::from(mini));
    (rows >= 2 && area.width >= 3).then(|| Rect {
        x: area.x + area.width - 1,
        y: area.y + 2,
        width: 1,
        height: rows,
    })
}

/// The bar, only while there is more listing than fits.
pub(super) fn draw_scrollbar(frame: &mut Frame, track: Rect, panel: &Panel, columns: u16) {
    use ratatui::widgets::{Scrollbar, ScrollbarOrientation, ScrollbarState};
    let per_screen = track.height as usize
        * match panel.list_mode {
            ListMode::Brief => columns.max(1) as usize,
            _ => 1,
        };
    let len = panel.entries.len();
    if len <= per_screen {
        return;
    }
    let mut state = ScrollbarState::new(len)
        .position(panel.cursor)
        .viewport_content_length(per_screen);
    let bar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
        .begin_symbol(None)
        .end_symbol(None)
        .track_symbol(Some("│"))
        .thumb_symbol("█")
        .style(Style::new().fg(th().panel_fg).bg(th().panel_bg));
    frame.render_stateful_widget(bar, track, &mut state);
}

/// Draw a panel's frame, and on its bottom border the `middle` title -
/// the marked files' summary, the loading spinner - centred in the room
/// the titles at the two ends leave, `ends` wide. ratatui centres on the
/// whole border and draws the ends over it (0.30) or it over the ends
/// (0.29): either way, with the free space at the right, one of the two
/// lost its tail. Hands back the frame's inside.
pub(super) fn render_panel_frame(
    frame: &mut Frame,
    block: Block<'_>,
    area: Rect,
    middle: &Line<'_>,
    ends: (usize, usize),
) -> Rect {
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let width = middle.width();
    if width == 0 || area.height < 2 || area.width < 3 {
        return inner;
    }
    // inside the corners, and a cell of border kept beside each end
    let border = usize::from(area.width - 2);
    let gap = |w: usize| if w > 0 { w + 1 } else { 0 };
    let start = gap(ends.0);
    let room = border.saturating_sub(start + gap(ends.1));
    let at = match width <= room {
        true => start + (room - width) / 2,
        // too wide to fit between: centred on the border, as before
        false => border.saturating_sub(width) / 2,
    };
    let x = area.x + 1 + at as u16;
    let line_area = Rect {
        x,
        y: area.bottom() - 1,
        width: (width as u16).min(area.right() - 1 - x),
        height: 1,
    };
    frame.render_widget(middle, line_area);
    inner
}

pub(super) fn draw_panel(
    frame: &mut Frame,
    area: Rect,
    panel: &Panel,
    state: &mut TableState,
    chrome: Chrome<'_>,
) {
    let Chrome {
        active,
        git,
        disk,
        ref mini,
        ..
    } = chrome;
    let title_style = if active {
        Style::new().fg(th().select_fg).bg(th().select_bg)
    } else {
        Style::new().fg(th().panel_fg).bg(th().panel_bg)
    };
    // the codepage rides in the title when there is one: a panel read
    // in the wrong one looks like a directory full of broken names,
    // and nothing else on screen would say why
    let codepage = match panel.charset {
        None => String::new(),
        Some(enc) => format!(" [{}]", rcmd_core::charset::label_of(enc)),
    };
    let mut block = Block::bordered()
        .style(Style::new().fg(th().panel_fg).bg(th().panel_bg))
        .title(Span::styled(
            format!(" {}{codepage} ", panel.display_path()),
            title_style,
        ));
    if let Some(branch) = git.map(|g| g.branch.as_str()).filter(|b| !b.is_empty()) {
        block = block.title_top(
            Line::from(Span::styled(
                format!(" [{branch}] "),
                Style::new().fg(th().header_fg).bg(th().panel_bg),
            ))
            .right_aligned(),
        );
    }
    // the bottom border's middle - the marked files, the spinner - is
    // placed by render_panel_frame, between the titles at its ends
    let mut middle: Vec<Span> = Vec::new();
    let (marked_count, marked_bytes) = panel.marked_stats();
    if marked_count > 0 {
        middle.push(Span::styled(
            format!(" {marked_bytes} bytes in {marked_count} file(s) "),
            Style::new().fg(th().mark_fg).add_modifier(Modifier::BOLD),
        ));
    }
    let right = match (&panel.filter, disk) {
        (Some(filter), _) => Some(format!(" filter: {filter} ")),
        (None, Some((free, total))) => Some(format!(
            " {} / {} free ",
            human_size(free),
            human_size(total)
        )),
        (None, None) => None,
    };
    let mut ends = (0, 0);
    if let Some(right) = right {
        ends.1 = Line::from(right.as_str()).width();
        block = block.title_bottom(
            Line::from(Span::styled(right, Style::new().fg(th().header_fg))).right_aligned(),
        );
    }
    if let Some(label) = &panel.panelized {
        let label = format!(" {} ", tail(label, 40));
        ends.0 = Line::from(label.as_str()).width();
        block = block.title_bottom(Span::styled(
            label,
            Style::new().fg(th().header_fg).add_modifier(Modifier::BOLD),
        ));
    }
    if panel.is_loading() {
        const FRAMES: [char; 4] = ['|', '/', '-', '\\'];
        let tick = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            / 150;
        let frame_ch = FRAMES[(tick % FRAMES.len() as u128) as usize];
        middle.push(Span::styled(
            format!(" {frame_ch} loading - Esc cancels "),
            Style::new().fg(th().mark_fg).add_modifier(Modifier::BOLD),
        ));
    }
    let middle = Line::from(middle);

    // Tree mode draws a figure of directories instead of the listing,
    // so it takes the whole inside of the frame.
    if panel.list_mode == ListMode::Tree {
        let inner = render_panel_frame(frame, block, area, &middle, ends);
        let Some(tree) = chrome.tree else { return };
        let body = Rect {
            height: inner
                .height
                .saturating_sub(MINI_STATUS_ROWS * u16::from(mini.is_some())),
            ..inner
        };
        let base = Style::new().fg(th().panel_fg).bg(th().panel_bg);
        let sel = if active {
            Style::new().fg(th().select_fg).bg(th().select_bg)
        } else {
            base
        };
        draw_tree_rows(frame, body, tree, base, sel);
        if let Some(line) = mini.clone() {
            draw_mini_status(frame, inner, line);
        }
        return;
    }
    // a drive has no permissions, owner or group worth a column: the
    // disks list as themselves in every listing but the brief one
    if panel.list_mode == ListMode::User && !panel.is_disks() {
        let inner = render_panel_frame(frame, block, area, &middle, ends);
        draw_user_columns(frame, inner, panel, state, &chrome, git);
        return;
    }
    if panel.list_mode == ListMode::Brief && chrome.columns > 1 {
        let inner = render_panel_frame(frame, block, area, &middle, ends);
        draw_brief_columns(frame, inner, panel, state, &chrome, git);
        return;
    }
    // the sort groups' names, in a column of their own where the name
    // keeps room enough beside it; a narrower panel says the cursor's
    // on the line under it instead
    let kind = panel.list_mode == ListMode::Full
        && !panel.is_processes()
        && !panel.is_disks()
        && !chrome.usage
        && panel.shows_group_names()
        && block.inner(area).width >= KIND_MIN_WIDTH;
    let (labels, constraints): (&[&str], Vec<Constraint>) = match panel.list_mode {
        // brief columns, the tree and a user format have renderers
        // of their own; they never reach the table
        ListMode::Brief | ListMode::Tree => (&["Name"], vec![Constraint::Fill(1)]),
        ListMode::Full if panel.is_processes() => (
            &["Name", "User", "CPU%", "Memory", "Started"],
            vec![
                Constraint::Fill(1),
                Constraint::Length(8),
                Constraint::Length(5),
                Constraint::Length(7),
                Constraint::Length(12),
            ],
        ),
        ListMode::Full | ListMode::Long | ListMode::User if panel.is_disks() => (
            &["Mount point", "Type", "Size", "Free", "Use"],
            vec![
                Constraint::Fill(1),
                Constraint::Length(8),
                Constraint::Length(7),
                Constraint::Length(7),
                Constraint::Length(13),
            ],
        ),
        ListMode::Full if chrome.usage => (
            &["Name", "Size", "Usage"],
            vec![
                Constraint::Fill(1),
                Constraint::Length(7),
                Constraint::Length(12),
            ],
        ),
        ListMode::Full if kind => (
            &["Name", "Kind", "Size", "Modify time"],
            vec![
                Constraint::Fill(1),
                Constraint::Length(KIND_WIDTH),
                Constraint::Length(7),
                Constraint::Length(12),
            ],
        ),
        ListMode::Full => (
            &["Name", "Size", "Modify time"],
            vec![
                Constraint::Fill(1),
                Constraint::Length(7),
                Constraint::Length(12),
            ],
        ),
        ListMode::Long => (
            &["Perms", "Owner", "Group", "Size", "Name"],
            vec![
                Constraint::Length(10),
                Constraint::Length(8),
                Constraint::Length(8),
                Constraint::Length(7),
                Constraint::Fill(1),
            ],
        ),
        // a user format has a renderer of its own, but for the disks'
        ListMode::User => (&["Name"], vec![Constraint::Fill(1)]),
    };
    let header = Row::new(labels.iter().map(|l| Cell::from(Line::from(*l).centered())))
        .style(Style::new().fg(th().header_fg));

    // The frame is drawn first so the table can be given a smaller area
    // when the mini status claims the last row inside it.
    let inner = render_panel_frame(frame, block, area, &middle, ends);
    let listing = Rect {
        height: inner
            .height
            .saturating_sub(MINI_STATUS_ROWS * u16::from(mini.is_some())),
        ..inner
    };

    // Only the rows on screen are built: a row formats a date, looks up
    // an owner and matches the highlight rules, and a directory of a
    // hundred thousand entries shows forty of them. The scroll is kept
    // the way the table would keep it - the cursor stays in view, and
    // moves the window only when it would leave it.
    let shown = (listing.height as usize).saturating_sub(1).max(1);
    let len = panel.entries.len();
    let mut offset = state.offset();
    if panel.cursor < offset {
        offset = panel.cursor;
    } else if panel.cursor >= offset + shown {
        offset = panel.cursor + 1 - shown;
    }
    offset = offset.min(len.saturating_sub(shown));
    // the name column is what the fixed ones leave, one cell of space
    // between each two
    let fixed: u16 = constraints
        .iter()
        .map(|c| match c {
            Constraint::Length(n) => *n,
            _ => 0,
        })
        .sum();
    let gaps = constraints.len().saturating_sub(1) as u16;
    let look = Look {
        name_width: listing.width.saturating_sub(fixed + gaps) as usize,
        mode: panel.list_mode,
        remote: !panel.owners_are_local(),
        charset: panel.charset,
    };
    let processes = panel.is_processes() && panel.list_mode == ListMode::Full;
    let disks = panel.is_disks() && panel.list_mode != ListMode::Brief;
    // ncdu's bar: each entry against the biggest one here
    let biggest = match chrome.usage {
        true => panel
            .entries
            .iter()
            .filter(|e| !e.is_parent())
            .map(|e| e.size)
            .max()
            .filter(|&max| max > 0),
        false => None,
    };
    let rows = panel
        .entries
        .iter()
        .enumerate()
        .skip(offset)
        .take(shown)
        .map(|(i, entry)| {
            if processes {
                return process_row(entry, panel.is_marked(entry), active && i == panel.cursor);
            }
            if disks {
                return disk_row(entry, panel.is_marked(entry), active && i == panel.cursor);
            }
            let git_mark = git.map(|g| g.marks.get(&entry.name).copied());
            let usage = biggest.filter(|_| !entry.is_parent()).map(|max| {
                let filled = ((entry.size as f64 / max as f64) * 10.0).round() as usize;
                let filled = filled.min(10);
                format!("[{}{}]", "#".repeat(filled), " ".repeat(10 - filled))
            });
            let group = kind.then(|| panel.group_name_of(entry).unwrap_or_default().to_string());
            entry_row(
                entry,
                panel.is_marked(entry),
                active && i == panel.cursor,
                &look,
                Beside {
                    git: git_mark,
                    usage,
                    group,
                },
            )
        });

    let table = Table::new(rows, constraints)
        .header(header)
        .column_spacing(1)
        .style(Style::new().fg(th().panel_fg).bg(th().panel_bg));
    let mut window = TableState::default()
        .with_selected(panel.cursor.checked_sub(offset))
        .with_offset(0);
    frame.render_stateful_widget(table, listing, &mut window);
    // what the mouse and the next frame read the scroll from
    *state.offset_mut() = offset;
    state.select(Some(panel.cursor));

    if let Some(line) = mini.clone() {
        draw_mini_status(frame, inner, line);
    }
}

/// One field's text for one entry. `mark` is the panel's tag state and
/// `remote` decides whether uid/gid can be resolved to names.
fn field_text(
    field: Field,
    entry: &Entry,
    marked: bool,
    remote: bool,
    charset: Option<&'static rcmd_core::charset::Encoding>,
) -> String {
    let time = |t: Option<std::time::SystemTime>| t.map(format_time).unwrap_or_default();
    let number = |n: Option<u64>| n.map(|n| n.to_string()).unwrap_or_default();
    match field {
        Field::Name => rcmd_core::charset::decode_name(&entry.name, charset),
        Field::Size => format_size(entry.size),
        // mc's bsize: directories say what they are instead of a byte count
        Field::BSize => {
            if entry.is_parent() {
                "UP--DIR".into()
            } else if entry.is_dir() {
                "SUB-DIR".into()
            } else {
                format_size(entry.size)
            }
        }
        Field::Type => entry_style(entry).0.to_string(),
        Field::Mark => if marked { "*" } else { " " }.into(),
        Field::Mtime => time(entry.mtime),
        Field::Atime => time(entry.extra.atime),
        Field::Ctime => time(entry.extra.ctime),
        Field::Perm => entry.perm_string(),
        // mc's mode is the plain octal, no zero padding - so a
        // `mode:3` column shows 755 rather than a clipped 075
        Field::Mode => format!("{:o}", entry.mode & 0o7777),
        Field::Nlink => number(entry.extra.nlink),
        Field::Ngid => number(entry.extra.gid.map(u64::from)),
        Field::Nuid => number(entry.extra.uid.map(u64::from)),
        Field::Owner => owner_label(entry.extra.uid, remote, true),
        Field::Group => owner_label(entry.extra.gid, remote, false),
        Field::Inode => number(entry.extra.inode),
        // the panel's groups decide it, which draw_user_columns has
        Field::SortGroup => String::new(),
    }
}

/// Clip or pad `text` to exactly `width` columns, on the side the field
/// wants it.
/// `text` in exactly `width` cells: cut, or padded on the left or the
/// right. Cells, not characters - a CJK name takes two a character,
/// and a column that counted characters would push the next one over.
pub(super) fn fit(text: &str, width: usize, right: bool) -> String {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    let len = text.width();
    if len > width {
        let mut out = String::new();
        let mut used = 0;
        for c in text.chars() {
            let w = c.width().unwrap_or(0);
            if used + w > width {
                break;
            }
            used += w;
            out.push(c);
        }
        // a wide character that would straddle the edge leaves a blank
        out.push_str(&" ".repeat(width - used));
        return out;
    }
    let pad = " ".repeat(width - len);
    if right {
        format!("{pad}{text}")
    } else {
        format!("{text}{pad}")
    }
}

/// A name in at most `width` cells: whole if it fits, else its start
/// and its end with a `~` between, as mc draws one - the end is where
/// names that start alike differ (a date, a number, the extension),
/// and cutting it off made them read the same. Cells, not characters.
pub(super) fn squeeze(name: &str, width: usize) -> String {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    if name.width() <= width {
        return name.to_string();
    }
    if width < 2 {
        return fit(name, width, false);
    }
    // the end gets half of what is left after the `~`, the start the rest
    let tail_room = (width - 1) / 2;
    let head_room = width - 1 - tail_room;
    let mut tail: Vec<char> = Vec::new();
    let mut used = 0;
    for c in name.chars().rev() {
        let w = c.width().unwrap_or(0);
        if used + w > tail_room {
            break;
        }
        used += w;
        tail.push(c);
    }
    let mut head = String::new();
    let mut used = 0;
    for c in name.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > head_room {
            break;
        }
        used += w;
        head.push(c);
    }
    head.push('~');
    head.extend(tail.into_iter().rev());
    head
}

/// MC's user-defined listing: the panel draws whatever `listing_format`
/// asks for. A repeat count lays the field set out several times side by
/// side, filled column by column like the brief listing, so Down is
/// still "the next file".
fn draw_user_columns(
    frame: &mut Frame,
    inner: Rect,
    panel: &Panel,
    state: &mut TableState,
    chrome: &Chrome<'_>,
    git: Option<&GitStatus>,
) {
    let format = chrome.format;
    let sets = format.repeat.max(1);
    let body_height = inner
        .height
        .saturating_sub(1 + MINI_STATUS_ROWS * u16::from(chrome.mini.is_some()));
    let rows = body_height.max(1) as usize;
    let per_page = rows * sets as usize;
    let set_width = (inner.width / sets).max(1);
    let layout = format.layout(set_width);
    let remote = !panel.owners_are_local();

    // keep the cursor on screen, scrolling a whole column at a time
    let mut start = state.offset();
    if !start.is_multiple_of(rows) {
        start -= start % rows;
    }
    while panel.cursor < start {
        start = start.saturating_sub(rows);
    }
    while panel.cursor >= start + per_page {
        start += rows;
    }
    *state.offset_mut() = start;
    state.select(None); // cells are highlighted, not whole rows

    let header: Vec<Span> = (0..sets)
        .flat_map(|_| {
            layout.iter().map(|(item, width)| {
                let width = *width as usize;
                let text = match item {
                    Item::Field(field, _) => format!("{:^width$}", field.label()),
                    Item::Space => " ".repeat(width),
                    Item::Bar => "│".into(),
                };
                Span::styled(fit(&text, width, false), Style::new().fg(th().header_fg))
            })
        })
        .collect();
    frame.render_widget(
        Line::from(spaced(header, layout.len(), sets)).style(base_style()),
        Rect { height: 1, ..inner },
    );

    for row in 0..rows {
        let mut spans: Vec<Span> = Vec::new();
        for col in 0..sets as usize {
            let index = start + col * rows + row;
            let entry = panel.entries.get(index);
            let marked = entry.is_some_and(|e| panel.is_marked(e));
            let under_cursor = chrome.active && entry.is_some() && index == panel.cursor;
            let style = match entry {
                Some(entry) => cell_style(marked, under_cursor, entry_style(entry).1),
                None => base_style(),
            };
            for (item, width) in &layout {
                let width = *width as usize;
                let text = match (item, entry) {
                    (Item::Space, _) | (_, None) => " ".repeat(width),
                    (Item::Bar, _) => fit("│", width, false),
                    (Item::Field(field, _), Some(entry)) => {
                        let mut text = match field {
                            Field::SortGroup => {
                                panel.group_name_of(entry).unwrap_or_default().to_string()
                            }
                            _ => field_text(*field, entry, marked, remote, panel.charset),
                        };
                        // the git column only exists inside a work tree,
                        // and rides on the name like the other listings
                        if *field == Field::Name
                            && let Some(status) = git
                        {
                            let mark = status.marks.get(&entry.name).copied();
                            text = format!("{}{text}", mark.unwrap_or(' '));
                        }
                        if *field == Field::Name {
                            text = squeeze(&text, width);
                        }
                        fit(&text, width, field.right_aligned())
                    }
                };
                spans.push(Span::styled(text, style));
            }
        }
        let area = Rect {
            x: inner.x,
            y: inner.y + 1 + row as u16,
            width: inner.width,
            height: 1,
        };
        frame.render_widget(
            Line::from(spaced(spans, layout.len(), sets)).style(base_style()),
            area,
        );
    }

    if let Some(line) = chrome.mini.clone() {
        draw_mini_status(frame, inner, line);
    }
}

/// The theme's own base colours. A terminal resolves `Color::Reset`
/// against whatever the user's terminal is set to; a window has no such
/// default, so `rcmd-egui` paints these behind the grid instead.
pub fn base_colors() -> (Color, Color) {
    (th().panel_fg, th().panel_bg)
}

fn base_style() -> Style {
    Style::new().fg(th().panel_fg).bg(th().panel_bg)
}

/// How many rows of a panel the mini status takes: its separator line
/// and the row itself, closed off from the listing the way mc does it.
pub const MINI_STATUS_ROWS: u16 = 2;

/// mc's mini status: a `├───┤` rule across the panel, then one line
/// about the cursor entry (or, in the active panel, whatever the status
/// line has to say), in the two rows above the bottom frame.
fn draw_mini_status(frame: &mut Frame, inner: Rect, line: Line<'static>) {
    if inner.height < MINI_STATUS_ROWS + 1 {
        return;
    }
    let rule = Rect {
        x: inner.x.saturating_sub(1),
        y: inner.y + inner.height - 2,
        width: inner.width + 2,
        height: 1,
    };
    frame.render_widget(
        Line::from(format!("├{}┤", "─".repeat(inner.width as usize))).style(base_style()),
        rule,
    );
    let row = Rect {
        x: inner.x,
        y: inner.y + inner.height - 1,
        width: inner.width,
        height: 1,
    };
    frame.render_widget(line, row);
}

/// Put the one-column gap the built-in listings have between fields -
/// between columns of one set, not between the sets themselves.
fn spaced(spans: Vec<Span<'_>>, per_set: usize, sets: u16) -> Vec<Span<'_>> {
    let mut out = Vec::with_capacity(spans.len() * 2);
    for (i, span) in spans.into_iter().enumerate() {
        let last_of_set = per_set > 0 && (i + 1) % per_set == 0;
        let last = i + 1 == per_set * sets as usize;
        out.push(span);
        if !last_of_set && !last {
            out.push(Span::raw(" "));
        }
    }
    out
}

/// MC's brief listing: names only, in several columns. Filled column by
/// column, so Down still lands on the file drawn underneath - the whole
/// point of the layout. The visible window starts at a column boundary,
/// which is what makes paging feel like MC's. A line runs between the
/// columns, as mc draws one: without it a column of `/dir` names ran
/// into the next with a space between. It takes the last cell of each
/// column but the last, so a column is as wide as before and a click
/// still lands where it did.
fn draw_brief_columns(
    frame: &mut Frame,
    inner: Rect,
    panel: &Panel,
    state: &mut TableState,
    chrome: &Chrome<'_>,
    git: Option<&GitStatus>,
) {
    let cols = chrome.columns.max(1);
    let body_height = inner
        .height
        .saturating_sub(1 + MINI_STATUS_ROWS * u16::from(chrome.mini.is_some()));
    let rows = body_height.max(1) as usize;
    let per_page = rows * cols as usize;
    let width = (inner.width / cols).max(1) as usize;

    // keep the cursor on screen, scrolling a whole column at a time
    let mut start = state.offset();
    if !start.is_multiple_of(rows) {
        start -= start % rows;
    }
    while panel.cursor < start {
        start = start.saturating_sub(rows);
    }
    while panel.cursor >= start + per_page {
        start += rows;
    }
    *state.offset_mut() = start;
    state.select(None); // cells are highlighted, not whole rows

    // the name's cells in a column: all of them in the last, the rest
    // give one to the line
    let cell = |col: usize| match col + 1 < cols as usize {
        true => width.saturating_sub(1),
        false => width,
    };
    let line = |col: usize| (col + 1 < cols as usize).then(|| Span::raw("│"));

    // header: one "Name" per column, like the single-column listing
    let header: Vec<Span> = (0..cols as usize)
        .flat_map(|col| {
            let w = cell(col);
            let name = Span::styled(format!("{:^w$}", "Name"), Style::new().fg(th().header_fg));
            std::iter::once(name).chain(line(col))
        })
        .collect();
    frame.render_widget(
        Line::from(header).style(Style::new().fg(th().panel_fg).bg(th().panel_bg)),
        Rect { height: 1, ..inner },
    );

    for row in 0..rows {
        let mut spans: Vec<Span> = Vec::new();
        for col in 0..cols as usize {
            let index = start + col * rows + row;
            let width = cell(col);
            match panel.entries.get(index) {
                None => spans.push(Span::raw(" ".repeat(width))),
                Some(entry) => {
                    let marked = panel.is_marked(entry);
                    let under_cursor = chrome.active && index == panel.cursor;
                    let mark = git.map(|g| g.marks.get(&entry.name).copied());
                    let (marker, base) = entry_style(entry);
                    let style = cell_style(marked, under_cursor, base);
                    // the git column only exists inside a work tree
                    let name = panel.name_of(entry);
                    let text = match mark {
                        Some(mark) => format!("{}{marker}{name}", mark.unwrap_or(' ')),
                        None => format!("{marker}{name}"),
                    };
                    let text = squeeze(&text, width);
                    spans.push(Span::styled(fit(&text, width, false), style));
                }
            }
            spans.extend(line(col));
        }
        let area = Rect {
            x: inner.x,
            y: inner.y + 1 + row as u16,
            width: inner.width,
            height: 1,
        };
        frame.render_widget(
            Line::from(spans).style(Style::new().fg(th().panel_fg).bg(th().panel_bg)),
            area,
        );
    }

    if let Some(line) = chrome.mini.clone() {
        draw_mini_status(frame, inner, line);
    }
}

/// The one-line description of a panel's cursor entry: what the status
/// line shows for the active panel, and what the mini status shows for
/// each panel of its own.
fn entry_summary(panel: &Panel) -> String {
    match panel.selected().map(|e| (e, e.extra.volume.as_deref())) {
        Some((e, _)) if e.is_parent() => "UP--DIR".to_string(),
        // a volume: where, from what, as what, and its inodes
        Some((_, Some(v))) => {
            let inodes = v.inodes_total.saturating_sub(v.inodes_free);
            let inodes = match v.inodes_total {
                0 => String::new(),
                all => format!("  inodes {}% used", (inodes * 100).div_ceil(all)),
            };
            format!("{}  {}  {}{inodes}", v.point, v.source, v.fstype)
        }
        Some((e, None)) => {
            let link = e
                .link_target
                .as_ref()
                .map(|t| format!(" -> {}", t.display()))
                .or_else(|| {
                    // the trash says where a thing came from
                    let note = panel.fs.note(&panel.cwd.join(&e.name))?;
                    Some(format!("  {note}"))
                })
                .unwrap_or_default();
            // the sort group it is in, for a panel with no Kind column
            let group = panel
                .group_name_of(e)
                .map(|name| format!("  [{name}]"))
                .unwrap_or_default();
            format!(
                "{} {:>9} {}{}{}",
                e.perm_string(),
                e.size,
                panel.name_of(e),
                link,
                group
            )
        }
        None => String::new(),
    }
}

/// The Ctrl+X Q preview pane: renders the head of the file under the
/// other panel's cursor through the viewer's chunked line access.
pub(super) fn draw_quick_view(frame: &mut Frame, area: Rect, qv: &mut QuickView, active: bool) {
    let title_style = if active {
        Style::new().fg(th().select_fg).bg(th().select_bg)
    } else {
        Style::new().fg(th().panel_fg).bg(th().panel_bg)
    };
    let title = match &qv.view {
        Some((path, _)) => format!(
            " Quick view: {} ",
            tail(
                &path.display().to_string(),
                (area.width as usize).saturating_sub(16),
            )
        ),
        None => " Quick view ".to_string(),
    };
    let block = Block::bordered()
        .style(Style::new().fg(th().panel_fg).bg(th().panel_bg))
        .title(Span::styled(title, title_style));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    qv.rows = inner.height as usize;

    match qv.view.as_mut() {
        Some((_, fv)) if qv.hex => {
            for row in 0..inner.height {
                let offset = (qv.top + row as usize) as u64 * 16;
                if offset >= fv.size {
                    break;
                }
                let bytes = fv.read_at(offset, 16).unwrap_or_default();
                let text: String = hex_row(offset, &bytes)
                    .chars()
                    .take(inner.width as usize)
                    .collect();
                frame.render_widget(
                    Line::from(text),
                    Rect {
                        y: inner.y + row,
                        height: 1,
                        ..inner
                    },
                );
            }
        }
        Some((_, fv)) => {
            for row in 0..inner.height {
                let Ok(Some(line)) = fv.line(qv.top + row as usize) else {
                    break;
                };
                let text: String = expand_line(&line)
                    .chars()
                    .take(inner.width as usize)
                    .collect();
                frame.render_widget(
                    Line::from(text),
                    Rect {
                        y: inner.y + row,
                        height: 1,
                        ..inner
                    },
                );
            }
        }
        None if !qv.note.is_empty() => {
            frame.render_widget(
                Line::from(qv.note.as_str())
                    .style(Style::new().fg(th().header_fg))
                    .centered(),
                Rect {
                    y: inner.y + inner.height / 2,
                    height: 1,
                    ..inner
                },
            );
        }
        None => {}
    }
}

/// `git`: None = no git column at all; Some(mark) = the panel is inside
/// a work tree, render a one-cell status column (mark or blank).
/// The type marker and colour for an entry: `/` a directory, `*`
/// executable, `@` a symlink, and so on.
/// The marker character and colour for an entry: the built-in look for
/// its kind, then whatever `[[highlight]]` says on top - `..` included,
/// since to mc it is a directory like any other. Rules are the
/// exception, so the usual path costs one `is_empty`.
fn entry_style(entry: &Entry) -> (&'static str, Style) {
    let (marker, mut style) = kind_style(entry);
    let rules = HIGHLIGHT
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !rules.is_empty()
        && let Some(rule) = rules.iter().find(|rule| rule.matches(entry))
    {
        style = style.fg(rule.color);
        match rule.bold {
            Some(true) => style = style.add_modifier(Modifier::BOLD),
            Some(false) => style = style.remove_modifier(Modifier::BOLD),
            None => {}
        }
    }
    (marker, style)
}

fn kind_style(entry: &Entry) -> (&'static str, Style) {
    match entry.kind {
        EntryKind::Dir => (
            "/",
            Style::new().fg(th().dir_fg).add_modifier(Modifier::BOLD),
        ),
        EntryKind::SymlinkDir => (
            "~",
            Style::new().fg(th().dir_fg).add_modifier(Modifier::BOLD),
        ),
        EntryKind::SymlinkFile => ("@", Style::new().fg(th().panel_fg)),
        EntryKind::SymlinkBroken => ("!", Style::new().fg(th().broken_fg)),
        // mc's marks for a FIFO, a socket and the two kinds of device
        EntryKind::File if entry.extra.special.is_some() => (
            entry
                .extra
                .special
                .map_or(" ", rcmd_core::entry::Special::mark),
            Style::new().fg(th().panel_fg),
        ),
        EntryKind::File if entry.is_executable() => ("*", Style::new().fg(th().exec_fg)),
        EntryKind::File => (" ", Style::new().fg(th().panel_fg)),
    }
}

/// Marked / under the cursor / both, over the entry's own colour.
fn cell_style(marked: bool, under_cursor: bool, base: Style) -> Style {
    match (marked, under_cursor) {
        (true, true) => Style::new()
            .fg(th().mark_fg)
            .bg(th().select_bg)
            .add_modifier(Modifier::BOLD),
        (true, false) => Style::new().fg(th().mark_fg).add_modifier(Modifier::BOLD),
        (false, true) => Style::new().fg(th().select_fg).bg(th().select_bg),
        (false, false) => base,
    }
}

/// The Kind column: a sort group's name, cut to this.
const KIND_WIDTH: u16 = 8;
/// The inside of a Full panel that has room for it - what leaves the
/// name sixteen cells beside Kind, Size and the date.
const KIND_MIN_WIDTH: u16 = 16 + 1 + KIND_WIDTH + 1 + 7 + 1 + 12;

/// How a panel shows every row of its listing.
struct Look {
    mode: ListMode,
    /// Cells the name column has, for [`squeeze`].
    name_width: usize,
    /// Owners are numbers on another machine: shown as numbers.
    remote: bool,
    charset: Option<&'static rcmd_core::charset::Encoding>,
}

/// What one row shows beside the entry's own fields.
struct Beside {
    /// The git mark, where the panel is in a repository.
    git: Option<Option<char>>,
    /// Disk usage's bar.
    usage: Option<String>,
    /// The sort group's name, for the Kind column.
    group: Option<String>,
}

fn entry_row(
    entry: &Entry,
    marked: bool,
    under_cursor: bool,
    &Look {
        name_width,
        mode,
        remote,
        charset,
    }: &Look,
    Beside { git, usage, group }: Beside,
) -> Row<'static> {
    let (marker, base) = entry_style(entry);
    let style = cell_style(marked, under_cursor, base);

    let size = if entry.is_parent() {
        "UP--DIR".to_string()
    } else {
        format_size(entry.size)
    };
    let mtime = entry.mtime.map(format_time).unwrap_or_default();

    let name_text = format!(
        "{marker}{}",
        rcmd_core::charset::decode_name(&entry.name, charset)
    );
    // the git mark takes a cell of the column
    let name_text = squeeze(
        &name_text,
        name_width.saturating_sub(usize::from(git.is_some())),
    );
    let name_cell = match git {
        None => Cell::from(name_text),
        Some(mark) => {
            let mark_style = if under_cursor {
                style
            } else {
                match mark {
                    Some('U') => Style::new().fg(th().error_fg).add_modifier(Modifier::BOLD),
                    Some('M') => Style::new().fg(th().mark_fg).add_modifier(Modifier::BOLD),
                    Some('A' | 'S') => Style::new().fg(th().exec_fg).add_modifier(Modifier::BOLD),
                    // untracked and ignored are the common case in a
                    // working tree, so they whisper; a change shouts
                    Some('?' | '!') => style.add_modifier(Modifier::DIM),
                    _ => style,
                }
            };
            // dim ignored entries so build output fades into the background
            let name_style = if mark == Some('!') && !under_cursor && !marked {
                style.add_modifier(Modifier::DIM)
            } else {
                style
            };
            Cell::from(Line::from(vec![
                Span::styled(mark.unwrap_or(' ').to_string(), mark_style),
                Span::styled(name_text, name_style),
            ]))
        }
    };
    let size_cell = Cell::from(Line::from(size).right_aligned());
    match mode {
        // the tree and the user format have their own renderers; they
        // never build table rows
        ListMode::Brief | ListMode::Tree | ListMode::User => Row::new(vec![name_cell]),
        // disk usage mode trades the date for a bar; the sort groups'
        // names, when they have a column, come after the name
        ListMode::Full => Row::new(
            [Some(name_cell), group.map(Cell::from)]
                .into_iter()
                .flatten()
                .chain([size_cell, Cell::from(usage.unwrap_or(mtime))]),
        ),
        ListMode::Long => Row::new(vec![
            Cell::from(entry.perm_string()),
            Cell::from(owner_label(entry.extra.uid, remote, true)),
            Cell::from(owner_label(entry.extra.gid, remote, false)),
            size_cell,
            name_cell,
        ]),
    }
    .style(style)
}

/// A process in the Full listing of `proc://`: its name, its user, its
/// share of a CPU, its resident memory and when it started.
fn process_row(entry: &Entry, marked: bool, under_cursor: bool) -> Row<'static> {
    let (marker, base) = entry_style(entry);
    let style = cell_style(marked, under_cursor, base);
    let cpu = entry
        .extra
        .cpu
        .map(|c| format!("{}.{}", c / 10, c % 10))
        .unwrap_or_default();
    Row::new(vec![
        Cell::from(format!("{marker}{}", entry.name.to_string_lossy())),
        Cell::from(owner_label(entry.extra.uid, false, true)),
        Cell::from(Line::from(cpu).right_aligned()),
        Cell::from(Line::from(format_size(entry.size)).right_aligned()),
        Cell::from(entry.mtime.map(format_time).unwrap_or_default()),
    ])
    .style(style)
}

/// A volume in the Full listing of `disks://`: where it is mounted, as
/// what, how big, how much is free, and a bar of how full, as `df`
/// counts it.
fn disk_row(entry: &Entry, marked: bool, under_cursor: bool) -> Row<'static> {
    let (_, base) = entry_style(entry);
    let style = cell_style(marked, under_cursor, base);
    let Some(v) = entry.extra.volume.as_deref() else {
        return Row::new(vec![Cell::from(entry.name.to_string_lossy().into_owned())]).style(style);
    };
    // 913.8G, not 935681M: a disk's size is read, not compared digit
    // by digit with the file above it
    let known = |bytes: u64| match v.stalled {
        true => "?".to_string(),
        false => rcmd_core::disks::human_in(bytes, size_base()),
    };
    let usage = v
        .used_percent()
        .map(|pct| {
            let filled = ((pct as usize * 6) + 50) / 100;
            format!("[{:<6}] {pct:>3}%", "#".repeat(filled.min(6)))
        })
        .unwrap_or_default();
    Row::new(vec![
        Cell::from(format!(" {}", v.point)),
        Cell::from(v.fstype.clone()),
        Cell::from(Line::from(known(v.total)).right_aligned()),
        Cell::from(Line::from(known(v.free)).right_aligned()),
        Cell::from(usage),
    ])
    .style(style)
}

/// Owner/group column text: resolved name locally, the bare id on
/// remote panels (the server's ids mean nothing to our passwd).
pub fn owner_label(id: Option<u32>, remote: bool, user: bool) -> String {
    match id {
        None => String::new(),
        Some(id) if remote => id.to_string(),
        Some(id) if user => rcmd_core::users::user_name(id),
        Some(id) => rcmd_core::users::group_name(id),
    }
}

/// The Ctrl+X i info pane: full stat of the file under the other
/// panel's cursor, plus the filesystem's free space.
pub(super) fn draw_info(
    frame: &mut Frame,
    area: Rect,
    browse: &Panel,
    disk: Option<(u64, u64)>,
    active: bool,
) {
    let title_style = if active {
        Style::new().fg(th().select_fg).bg(th().select_bg)
    } else {
        Style::new().fg(th().panel_fg).bg(th().panel_bg)
    };
    let block = Block::bordered()
        .style(Style::new().fg(th().panel_fg).bg(th().panel_bg))
        .title(Span::styled(" Info ", title_style));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let time = |t: &Option<std::time::SystemTime>| {
        t.map(|t| {
            DateTime::<Local>::from(t)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "n/a".into())
    };
    let count = |n: &Option<u64>| n.map(|n| n.to_string()).unwrap_or_else(|| "n/a".into());
    let remote = browse.is_remote();

    let mut lines: Vec<String> = Vec::new();
    match browse.selected() {
        Some(e) if !e.is_parent() => {
            let kind = match e.kind {
                EntryKind::Dir => "directory".to_string(),
                EntryKind::File => e
                    .extra
                    .special
                    .map_or("regular file", rcmd_core::entry::Special::describe)
                    .to_string(),
                EntryKind::SymlinkBroken => "broken symlink".to_string(),
                EntryKind::SymlinkDir | EntryKind::SymlinkFile => format!(
                    "symlink -> {}",
                    e.link_target
                        .as_ref()
                        .map(|t| t.display().to_string())
                        // a server's listing leaves the target to be
                        // asked for, and says it here once it is known
                        .or_else(|| {
                            let note = browse.fs.note(&browse.cwd.join(&e.name))?;
                            note.strip_prefix("-> ").map(str::to_string)
                        })
                        .unwrap_or_default()
                ),
            };
            lines.push(format!("Name:      {}", browse.name_of(e)));
            lines.push(format!("Type:      {kind}"));
            lines.push(format!("Size:      {}  ({})", e.size, human_size(e.size)));
            lines.push(format!("Perms:     {}  ({:o})", e.perm_string(), e.mode));
            let owner = |id: &Option<u32>, user: bool| match id {
                None => "n/a".to_string(),
                Some(id) if remote => id.to_string(),
                Some(id) => format!(
                    "{} ({id})",
                    if user {
                        rcmd_core::users::user_name(*id)
                    } else {
                        rcmd_core::users::group_name(*id)
                    }
                ),
            };
            lines.push(format!("Owner:     {}", owner(&e.extra.uid, true)));
            lines.push(format!("Group:     {}", owner(&e.extra.gid, false)));
            lines.push(format!("Links:     {}", count(&e.extra.nlink)));
            lines.push(format!("Inode:     {}", count(&e.extra.inode)));
            lines.push(String::new());
            lines.push(format!("Modified:  {}", time(&e.mtime)));
            lines.push(format!("Accessed:  {}", time(&e.extra.atime)));
            lines.push(format!("Changed:   {}", time(&e.extra.ctime)));
            // what only a local file can say: its extended attributes,
            // its chattr flags, and the filesystem it is on
            if browse.is_local() {
                let path = browse.cwd.join(&e.name);
                let names = rcmd_core::attrs::xattr_names(&path);
                let acl = names.iter().any(|n| n.starts_with("system.posix_acl"));
                let xattrs: Vec<&str> = names
                    .iter()
                    .map(String::as_str)
                    .filter(|n| !n.starts_with("system.posix_acl"))
                    .collect();
                lines.push(String::new());
                lines.push(format!(
                    "Xattrs:    {}",
                    if xattrs.is_empty() {
                        "none".to_string()
                    } else {
                        xattrs.join(", ")
                    }
                ));
                lines.push(format!("ACL:       {}", if acl { "yes" } else { "no" }));
                if let Ok(flags) = rcmd_core::attrs::get(&path) {
                    lines.push(format!("Flags:     {}", rcmd_core::attrs::letters(flags)));
                }
                if let Some(fs) = rcmd_core::mounts::facts(&path) {
                    lines.push(String::new());
                    lines.push(format!("Device:    {} ({})", fs.device, fs.source));
                    lines.push(format!("Mounted:   {} ({})", fs.point, fs.fstype));
                    if fs.inodes_total > 0 {
                        lines.push(format!(
                            "Inodes:    {} of {} free",
                            fs.inodes_free, fs.inodes_total
                        ));
                    }
                }
            }
        }
        _ => lines.push("(parent directory)".into()),
    }
    if let Some((free, total)) = disk {
        let pct = (free * 100).checked_div(total).unwrap_or(0);
        lines.push(String::new());
        lines.push(format!(
            "Space:     {} of {} free ({pct}%)",
            human_size(free),
            human_size(total)
        ));
    }

    for (row, text) in lines.iter().enumerate() {
        if row as u16 >= inner.height {
            break;
        }
        let text: String = text.chars().take(inner.width as usize).collect();
        frame.render_widget(
            Line::from(text),
            Rect {
                y: inner.y + row as u16,
                height: 1,
                ..inner
            },
        );
    }
}

static SI_UNITS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static TIME_FORMATS: std::sync::RwLock<Option<(String, String)>> = std::sync::RwLock::new(None);

/// The listing's time formats and size base, from the config.
pub fn set_formats(time: &str, time_old: &str, si_units: bool) {
    SI_UNITS.store(si_units, std::sync::atomic::Ordering::Relaxed);
    *TIME_FORMATS
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Some((time.to_string(), time_old.to_string()));
}

/// 1000 with SI units on, 1024 without.
pub fn size_base() -> u64 {
    match SI_UNITS.load(std::sync::atomic::Ordering::Relaxed) {
        true => 1000,
        false => 1024,
    }
}

/// A time as the listing writes it: the recent format for the last six
/// months, the old one - with the year - for anything before that or
/// in the future, as `ls -l` and mc do.
pub fn format_time(t: std::time::SystemTime) -> String {
    const HALF_YEAR: std::time::Duration = std::time::Duration::from_secs(183 * 24 * 3600);
    let formats = TIME_FORMATS
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (recent, old) = match formats.as_ref() {
        Some((recent, old)) => (recent.as_str(), old.as_str()),
        None => ("%b %e %H:%M", "%b %e  %Y"),
    };
    let fresh = std::time::SystemTime::now()
        .duration_since(t)
        .is_ok_and(|age| age < HALF_YEAR);
    let format = if fresh { recent } else { old };
    let mut out = String::new();
    // a format chrono cannot read writes nothing rather than panicking
    if std::fmt::Write::write_fmt(
        &mut out,
        format_args!("{}", DateTime::<Local>::from(t).format(format)),
    )
    .is_err()
    {
        out.clear();
    }
    out
}

/// "58.2G"-style human size, one decimal below 100.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["K", "M", "G", "T"];
    if bytes < 1000 {
        return format!("{bytes}B");
    }
    let base = size_base() as f64;
    let mut val = bytes as f64;
    let mut unit = 0;
    val /= base;
    while val >= 1000.0 && unit + 1 < UNITS.len() {
        val /= base;
        unit += 1;
    }
    if val >= 100.0 {
        format!("{val:.0}{}", UNITS[unit])
    } else {
        format!("{val:.1}{}", UNITS[unit])
    }
}

/// Fits in 7 columns: plain bytes below 10M, then K/M/G like MC.
fn format_size(size: u64) -> String {
    if size < 10_000_000 {
        return size.to_string();
    }
    let base = size_base();
    let kb = size / base;
    if kb < 10_000_000 {
        return format!("{kb}K");
    }
    let mb = kb / base;
    if mb < 10_000_000 {
        return format!("{mb}M");
    }
    format!("{}G", mb / base)
}

/// mc's quick search field: a box of its own on the active panel's
/// bottom frame, rather than a line of status text that the next
/// message would push aside. Red text is a search that matches nothing:
/// the characters stay where they were typed, so what is on screen is
/// what the search is.
pub(super) fn draw_quick_search(frame: &mut Frame, panel: Rect, app: &App) {
    let Some(search) = &app.quick_search else {
        return;
    };
    if panel.width < 12 || panel.height < 2 {
        return;
    }
    let label = format!(" Search: {} ", search.text);
    // how to get to the next match is not something the field would
    // otherwise say - the tree walks on C-s alone, the arrows leave it
    let hint = match app.panels[app.active].list_mode {
        ListMode::Tree => " C-s next ",
        _ => " ↓↑ M-s next ",
    };
    let style = match search.miss {
        true => Style::new().fg(th().error_fg).bg(th().error_bg),
        false => Style::new().fg(th().select_fg).bg(th().select_bg),
    };
    let room = panel.width.saturating_sub(4);
    let wanted = (label.chars().count() + hint.chars().count()) as u16;
    // the hint is the first thing to go when the panel is narrow
    let line = match wanted <= room {
        true => Line::from(vec![
            Span::styled(label, style),
            Span::styled(hint, Style::new().fg(th().header_fg).bg(th().panel_bg)),
        ]),
        false => Line::from(label).style(style),
    };
    let area = Rect {
        x: panel.x + 2,
        y: panel.y + panel.height - 1,
        width: (line.width() as u16).min(room),
        height: 1,
    };
    frame.render_widget(Clear, area);
    frame.render_widget(line, area);
}

/// The framed row of panel `side`, if it has one: the active panel's
/// is the status line - a message, background progress, or the cursor
/// entry - and the other panel's describes its own cursor entry.
pub(super) fn mini_line(app: &App, side: Side) -> Option<Line<'static>> {
    if !app.panel_mini(side) {
        return None;
    }
    let plain = Style::new().fg(th().header_fg).bg(th().panel_bg);
    let tree_path = |side: Side| {
        app.trees[side]
            .as_ref()
            .and_then(|tree| tree.selected())
            .map(|row| abbrev_home(&row.path))
            .unwrap_or_default()
    };
    if side != app.active {
        let text = if app.panels[side].list_mode == ListMode::Tree {
            tree_path(side)
        } else {
            entry_summary(&app.panels[side])
        };
        return Some(Line::from(text).style(plain));
    }
    let line = if let Some(msg) = &app.status {
        Line::from(msg.clone()).style(Style::new().fg(th().error_fg).bg(th().error_bg))
    } else if !app.jobs.is_empty() && app.fg_job().is_none() {
        // background jobs: aggregate progress, C-x j for the list
        let (done, total) = app.jobs.iter().fold((0u64, 0u64), |(d, t), j| {
            (d + j.bytes_done, t + j.total_bytes)
        });
        let pct = (done * 100).checked_div(total).unwrap_or(0);
        Line::from(format!(
            " {} job(s) running - {pct}% - C-x j lists them ",
            app.jobs.len()
        ))
        .style(Style::new().fg(th().select_fg).bg(th().select_bg))
    } else if app.panels[side].list_mode == ListMode::Tree {
        // the listing is hidden, so its cursor entry would be a lie -
        // the tree's own selection is what the user is looking at
        Line::from(tree_path(side)).style(plain)
    } else {
        Line::from(entry_summary(&app.panels[side])).style(plain)
    };
    Some(line)
}

pub(super) fn draw_cmdline(frame: &mut Frame, area: Rect, app: &mut App) {
    use unicode_width::UnicodeWidthStr;
    // the shell's own prompt when it has one to show, mc's way;
    // otherwise where the panel is
    let prompt = app
        .subshell_prompt()
        .unwrap_or_else(|| format!("{}$ ", abbrev_home(&app.panels[app.active].local_cwd())));
    let prompt = tail(&prompt, (area.width / 2) as usize);
    let prompt_len = UnicodeWidthStr::width(prompt.as_str());
    let field_width = (area.width as usize).saturating_sub(prompt_len).max(1);

    let cl = &app.cmdline;
    let (visible, before) = cmdline_window(&cl.value, cl.cursor, field_width);

    frame.render_widget(
        Line::from(vec![
            Span::styled(prompt, Style::new().fg(th().prompt_fg)),
            Span::raw(visible),
        ]),
        area,
    );
    if app.dialog.is_none() && app.fg_job().is_none() {
        frame.set_cursor_position((area.x + (prompt_len + before) as u16, area.y));
    }
}

/// The part of the command line that fits `width` cells with the
/// cursor on screen, and how many cells come before the cursor. Cells,
/// not characters: a CJK character or an emoji takes two, and a cursor
/// placed by count sat left of where typing goes.
pub(super) fn cmdline_window(value: &str, cursor: usize, width: usize) -> (String, usize) {
    use unicode_segmentation::UnicodeSegmentation;
    use unicode_width::UnicodeWidthStr;
    // by grapheme, measured as the terminal draws it: an emoji family
    // is two cells, where its five code points one by one were ten
    let at = crate::field::byte_index(value, cursor);
    let (head, tail) = value.split_at(at);
    let mut start = head.len();
    let mut before = 0;
    for (i, g) in head.grapheme_indices(true).rev() {
        let w = UnicodeWidthStr::width(g);
        if before + w >= width {
            break;
        }
        start = i;
        before += w;
    }
    let mut used = before;
    let mut visible = head[start..].to_string();
    for g in tail.graphemes(true) {
        used += UnicodeWidthStr::width(g);
        if used > width {
            break;
        }
        visible.push_str(g);
    }
    (visible, before)
}

pub(crate) fn abbrev_home(path: &std::path::Path) -> String {
    if let Some(home) = std::env::var_os("HOME")
        && let Ok(rest) = path.strip_prefix(&home)
    {
        return if rest.as_os_str().is_empty() {
            "~".to_string()
        } else {
            format!("~/{}", rest.display())
        };
    }
    path.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    /// mc's squeeze: whole when it fits, else the start and the end with
    /// a `~` between, in exactly the cells given - wide characters
    /// counted as the two they take.
    #[test]
    fn squeeze_keeps_both_ends() {
        assert_eq!(squeeze("short.txt", 20), "short.txt");
        assert_eq!(squeeze("abcdefghij.zip", 9), "abcd~.zip");
        let wide = squeeze("日本語のファイル名.txt", 10);
        assert!(
            wide.width() <= 10 && wide.contains('~') && wide.ends_with(".txt"),
            "{wide}"
        );
        assert_eq!(squeeze("abc", 1), "a");
        assert_eq!(squeeze("abc", 0), "");
    }
}
