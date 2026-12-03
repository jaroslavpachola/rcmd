//! The bars and menus: the menu bar and its drop-downs, the key bar
//! and the help screen.

use super::*;

const KEYBAR: [(&str, &str); 10] = [
    ("1", "Help"),
    ("2", "Menu"),
    ("3", "View"),
    ("4", "Edit"),
    ("5", "Copy"),
    ("6", "RenMov"),
    ("7", "Mkdir"),
    ("8", "Delete"),
    ("9", "PullDn"),
    ("10", "Quit"),
];

/// MC's permanent menu bar. F9 opens the same menus either way; this is
/// the always-visible row of titles, clickable like MC's.
pub(super) fn draw_menubar(frame: &mut Frame, area: Rect, open: Option<usize>) {
    use crate::app::MENUS;
    let base = Style::new().fg(th().menu_fg).bg(th().menu_bg);
    let sel = Style::new().fg(th().menu_sel_fg).bg(th().menu_sel_bg);
    // Same "  title  " spacing as the open menu's own title row, which
    // is what `menu_layout` hit-tests clicks against: drawn any other
    // way, a click on this bar lands on the neighbouring menu.
    let mut spans = Vec::new();
    for (i, (title, _)) in MENUS.iter().enumerate() {
        let style = if open == Some(i) { sel } else { base };
        spans.push(Span::styled("  ", style));
        hot_spans(title, style, th().menu_hot_fg, &mut spans);
        spans.push(Span::styled("  ", style));
    }
    frame.render_widget(Line::from(spans).style(base), area);
}

pub(super) fn draw_keybar(frame: &mut Frame, area: Rect) {
    let labels: [&str; 10] = std::array::from_fn(|i| KEYBAR[i].1);
    draw_keybar_labels(frame, area, &labels);
}

/// mc's button bar, for any screen: ten numbered boxes, a label of up
/// to six letters in each, an empty one where the key does nothing.
/// The viewer and the editor draw the same row as the panels do, so
/// that F3 does not land you in what looks like another program.
pub(super) fn draw_keybar_labels(frame: &mut Frame, area: Rect, labels: &[&str; 10]) {
    let mut spans = Vec::with_capacity(labels.len() * 2);
    for (i, label) in labels.iter().enumerate() {
        // the ten boxes share the whole width, as mc's do: on a wide
        // terminal the bar grows with it instead of stopping at column 80
        let width = keybar_box(area.width, i + 1) - keybar_box(area.width, i);
        if width < 3 {
            continue;
        }
        spans.push(Span::styled(
            format!("{:>2}", i + 1),
            Style::new().fg(th().key_fg).bg(th().key_bg),
        ));
        let room = width as usize - 2;
        spans.push(Span::styled(
            format!("{:<room$}", tail(label, room)),
            Style::new().fg(th().label_fg).bg(th().label_bg),
        ));
    }
    frame.render_widget(Line::from(spans), area);
}

/// Where box `i` (0..=10) of the key bar starts across `width` cells;
/// the boundaries are proportional, so the boxes differ by at most one.
pub fn keybar_box(width: u16, i: usize) -> u16 {
    (u32::from(width) * i as u32 / 10) as u16
}

pub(super) fn draw_help(frame: &mut Frame, app: &mut App) {
    let Some(help) = app.help.as_mut() else {
        return;
    };
    let [title_area, content, bottom] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    help.rows = content.height as usize;
    help.top = help.top.min(help.max_top());
    help.pick_visible();
    let page = crate::help::topic(help.topic);

    let base = Style::new().fg(th().help_fg).bg(th().help_bg);
    let width = content.width as usize;
    let title = format!(
        concat!(" Help - rcmd ", env!("CARGO_PKG_VERSION"), " - {}"),
        page.title
    );
    frame.render_widget(
        Line::from(format!("{title:<width$}")).style(base.add_modifier(Modifier::BOLD)),
        title_area,
    );
    frame.render_widget(Block::new().style(base), content);
    // a link is drawn in the heading colour, underlined; the picked one
    // the other way round, as a cursor
    let link_style = base
        .fg(th().help_header_fg)
        .add_modifier(Modifier::UNDERLINED);
    let picked_style = Style::new()
        .fg(th().help_bg)
        .bg(th().help_header_fg)
        .add_modifier(Modifier::BOLD);
    let links = crate::help::links(help.topic);
    help.drawn.clear();
    for row in 0..content.height {
        let at = help.top + row as usize;
        let Some(text) = page.lines.get(at) else {
            break;
        };
        let y = content.y + row;
        let row_area = Rect {
            y,
            height: 1,
            ..content
        };
        if let Some(header) = text.strip_prefix("# ") {
            frame.render_widget(
                Line::from(format!(" {header}"))
                    .style(base.fg(th().help_header_fg).add_modifier(Modifier::BOLD)),
                row_area,
            );
            continue;
        }
        // the searched-for text lit where it occurs
        let hit = !help.query.is_empty()
            && crate::help::plain(text)
                .to_lowercase()
                .contains(&help.query.to_lowercase());
        let style = if hit {
            base.fg(th().mark_fg).add_modifier(Modifier::BOLD)
        } else {
            base
        };
        let first_link = links.iter().position(|l| l.line == at).unwrap_or(0);
        let mut col = 0u16;
        let mut spans = Vec::new();
        for piece in crate::help::pieces(text) {
            match piece {
                crate::help::Piece::Text(text) => {
                    col = col.saturating_add(text.chars().count() as u16);
                    spans.push(Span::styled(text.to_string(), style));
                }
                crate::help::Piece::Link(title, n) => {
                    let link = first_link + n;
                    let wide = title.chars().count() as u16;
                    let x = content.x.saturating_add(col);
                    help.drawn.push((y, x, x.saturating_add(wide), link));
                    col = col.saturating_add(wide);
                    let style = if help.link == Some(link) {
                        picked_style
                    } else {
                        link_style
                    };
                    spans.push(Span::styled(title.to_string(), style));
                }
            }
        }
        frame.render_widget(Line::from(spans).style(base), row_area);
    }
    let bottom_text = match (&help.typing, &help.note) {
        (Some(field), _) => format!(" /{}", field.value),
        (None, Some(note)) => note.clone(),
        (None, None) => {
            " Tab link  Enter follow  ← back  F2 contents  / search  n next  Esc close".into()
        }
    };
    frame.render_widget(
        Line::from(format!("{bottom_text:<width$}")).style(base),
        bottom,
    );
}

/// Rendered length of a menu label, without its `&` hotkey marker.
fn label_len(label: &str) -> usize {
    let (pre, hot, post) = menu_label(label);
    pre.chars().count() + usize::from(hot.is_some()) + post.chars().count()
}

/// The label as spans, hotkey letter highlighted MC-style: its own
/// colour, and underlined so it survives a theme where that colour is
/// the text's (bw).
fn hot_spans(label: &str, style: Style, hot_fg: Color, spans: &mut Vec<Span<'static>>) {
    let (pre, hot, post) = menu_label(label);
    spans.push(Span::styled(pre.to_string(), style));
    if let Some(c) = hot {
        spans.push(Span::styled(
            c.to_string(),
            style
                .fg(hot_fg)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        ));
    }
    spans.push(Span::styled(post.to_string(), style));
}

/// Menu-bar geometry: (x, width) of every title in the top bar plus the
/// dropdown rect of the open menu - shared by drawing and mouse clicks.
pub fn menu_layout(
    menus: crate::app::MenuBar<crate::app::Action>,
    menu: usize,
    area: Rect,
) -> (Vec<(u16, u16)>, Rect) {
    menu_layout_of(menus, menu, area)
}

/// The same geometry for any menu bar - the panel's and the editor's
/// differ only in what their entries do.
fn menu_layout_of<A>(
    menus: crate::app::MenuBar<A>,
    menu: usize,
    area: Rect,
) -> (Vec<(u16, u16)>, Rect) {
    let mut titles = Vec::new();
    let mut x = 0u16;
    for (title, _) in menus {
        let width = (label_len(title) + 4) as u16;
        titles.push((area.x + x, width));
        x += width;
    }
    let entries = menus[menu].1;
    let label_w = entries
        .iter()
        .flatten()
        .map(|(l, ..)| label_len(l))
        .max()
        .unwrap_or(0);
    let keys_w = entries
        .iter()
        .flatten()
        .map(|(_, k, _)| k.chars().count())
        .max()
        .unwrap_or(0);
    let width = (label_w + keys_w + 5) as u16;
    let dropdown = Rect {
        x: titles[menu].0.min(area.width.saturating_sub(width)),
        y: area.y + 1,
        width,
        height: (entries.len() as u16 + 2).min(area.height.saturating_sub(1)),
    };
    (titles, dropdown)
}

pub(super) fn draw_menu(
    frame: &mut Frame,
    ms: &MenuState,
    menus: crate::app::MenuBar<crate::app::Action>,
) {
    draw_menu_of(frame, ms, menus);
}

/// Draw an open menu bar and its dropdown. Generic over what the
/// entries do: the panel's menus run panel actions, the editor's run
/// editor ones, and neither of those is any of drawing's business.
pub(super) fn draw_menu_of<A>(frame: &mut Frame, ms: &MenuState, menus: crate::app::MenuBar<A>) {
    let area = frame.area();
    let base = Style::new().fg(th().menu_fg).bg(th().menu_bg);
    let sel = Style::new().fg(th().menu_sel_fg).bg(th().menu_sel_bg);
    let (titles, dropdown) = menu_layout_of(menus, ms.menu, area);

    let bar = Rect { height: 1, ..area };
    frame.render_widget(Clear, bar);
    let mut spans = Vec::new();
    for (i, (title, _)) in menus.iter().enumerate() {
        let style = if i == ms.menu { sel } else { base };
        spans.push(Span::styled("  ", style));
        hot_spans(title, style, th().menu_hot_fg, &mut spans);
        spans.push(Span::styled("  ", style));
    }
    let used = titles.last().map(|(x, w)| x + w).unwrap_or(0);
    spans.push(Span::styled(
        " ".repeat((bar.width as usize).saturating_sub(used as usize)),
        base,
    ));
    frame.render_widget(Line::from(spans), bar);

    let entries = menus[ms.menu].1;
    let label_w = entries
        .iter()
        .flatten()
        .map(|(l, ..)| label_len(l))
        .max()
        .unwrap_or(0);
    let keys_w = entries
        .iter()
        .flatten()
        .map(|(_, k, _)| k.chars().count())
        .max()
        .unwrap_or(0);
    frame.render_widget(Clear, dropdown);
    let block = Block::bordered().style(base);
    let inner = block.inner(dropdown);
    frame.render_widget(block, dropdown);
    for (i, entry) in entries.iter().enumerate() {
        if i as u16 >= inner.height {
            break;
        }
        let row = Rect {
            y: inner.y + i as u16,
            height: 1,
            ..inner
        };
        match entry {
            None => frame.render_widget(
                Line::from("─".repeat(inner.width as usize)).style(base),
                row,
            ),
            Some((label, keys, _)) => {
                let style = if i == ms.item { sel } else { base };
                let mut spans = vec![Span::styled(" ", style)];
                hot_spans(label, style, th().menu_hot_fg, &mut spans);
                let pad = label_w.saturating_sub(label_len(label));
                spans.push(Span::styled(format!("{:pad$} {keys:>keys_w$} ", ""), style));
                frame.render_widget(Line::from(spans), row);
            }
        }
    }
}
