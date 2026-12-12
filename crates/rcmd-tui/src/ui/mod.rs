use chrono::{DateTime, Local};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Clear, Gauge, Row, Table, TableState};
use rcmd_core::entry::{Entry, EntryKind};
use rcmd_core::fsops::FileFacts;
use rcmd_core::panel::{ListMode, Panel};
use rcmd_core::tree::Tree;

use crate::format::{Field, Format, Item};

use crate::app::{
    App, Ask, ConfirmDialog, ConnectAsk, Dialog, EditPrompt, FindDialog, FormHit, InputDialog, Job,
    MenuState, OptionsDialog, QuickView, Side, VfsDialog, ViewSearch, menu_label,
};
use rcmd_core::view::SearchKind;

use crate::git::GitStatus;

mod dialogs;
mod diff;
mod editor;
mod menus;
mod panel;
mod theme;
mod viewer;

pub use dialogs::*;
use diff::*;
pub use editor::*;
pub use menus::*;
pub use panel::*;
pub use theme::*;
pub use viewer::*;

pub fn draw(frame: &mut Frame, app: &mut App) {
    // the whole screen, known before any screen returns early: a
    // viewer's picture in the window is placed from it
    app.areas.screen = frame.area();
    draw_screens(frame, app);
    // M-h's list sits over whatever form or prompt the field is in
    if let Some(popup) = &app.field_popup {
        let rows: Vec<&str> = popup.rows.iter().map(String::as_str).collect();
        draw_pick_list(frame, popup.title, &rows, popup.selected, 0);
    }
}

fn draw_screens(frame: &mut Frame, app: &mut App) {
    if app.help.is_some() {
        draw_help(frame, app);
        return;
    }
    if app.editor().is_some() {
        draw_editor(frame, app);
        draw_screen_list(frame, app);
        return;
    }
    if app.viewer().is_some() {
        draw_viewer(frame, app);
        draw_screen_list(frame, app);
        return;
    }
    if app.diff().is_some() {
        draw_diff(frame, app);
        draw_screen_list(frame, app);
        return;
    }
    // MC's Layout dialog: every bar is optional, so the vertical stack
    // is built from whatever is switched on.
    let cfg = &app.config;
    let bar = |on: bool| Constraint::Length(u16::from(on));
    // the status line is drawn inside the active panel's frame (see
    // `App::panel_mini`), so it takes no row of its own here
    // a front end with a menu bar of its own outside the grid (the
    // window) has no use for a second one inside it
    let [menubar, main, cmdline, keybar] = Layout::vertical([
        bar(cfg.show_menubar && !app.external_menubar()),
        Constraint::Min(3),
        bar(cfg.show_cmdline),
        bar(cfg.show_keybar),
    ])
    .areas(frame.area());

    // MC's one-panel view: a long listing needs the whole width, so while
    // the ACTIVE side shows one, only that panel is drawn, full-width (the
    // hidden side gets a zero area so mouse hit-testing skips it). Only the
    // active side counts: an off-side long panel renders squeezed in the
    // split rather than invisibly forcing fullscreen - the state stays
    // visible and Alt+T on either side always behaves predictably.
    let qv_side = app.quick_view_side();
    let info_side = app.info_side();
    // a user format asks for the full width itself, by starting with
    // `full` instead of `half`
    let full_width = app.listing_format.full;
    let listing_long = |i: Side| {
        qv_side != Some(i)
            && info_side != Some(i)
            && match app.panels[i].list_mode {
                ListMode::Long => true,
                ListMode::User => full_width,
                _ => false,
            }
    };
    // ...and the same shape when a panel is hidden outright (C-F1 /
    // C-F2), which is Volkov Commander's way of giving one panel the
    // screen without changing what it is showing
    let showing_one = app.hidden_panel().map(Side::other);
    let [left, right] =
        if let Some(at) = showing_one.or(listing_long(app.active).then_some(app.active)) {
            let hidden = Rect::new(main.x, main.y, 0, 0);
            if at == Side::Left {
                [main, hidden]
            } else {
                [hidden, main]
            }
        } else {
            let split = [
                Constraint::Percentage(app.config.ratio()),
                Constraint::Percentage(100 - app.config.ratio()),
            ];
            if app.config.horizontal_split() {
                Layout::vertical(split).areas(main)
            } else {
                Layout::horizontal(split).areas(main)
            }
        };

    // 2 border rows + 1 column-header row, in the ACTIVE panel: with a
    // horizontal split the two panels can differ in height.
    let active_area = [left, right][app.active];
    let visible_rows = active_area
        .height
        .saturating_sub(3 + MINI_STATUS_ROWS * u16::from(app.panel_mini(app.active)))
        as usize;
    // listings laid out in columns page by whole screens of names,
    // not by rows
    app.panel_rows = match app.panels[app.active].list_mode {
        ListMode::Brief => visible_rows * cfg.columns() as usize,
        ListMode::User => visible_rows * app.listing_format.repeat.max(1) as usize,
        _ => visible_rows,
    };
    app.areas = crate::app::Areas {
        screen: frame.area(),
        left,
        right,
        keybar,
        menubar,
    };

    for (i, area) in [(Side::Left, left), (Side::Right, right)] {
        if area.width == 0 {
            continue;
        }
        let disk = app.disk[i]
            .as_ref()
            .filter(|_| app.config.show_free_space)
            .filter(|(dir, ..)| dir == &app.panels[i].cwd)
            .and_then(|(_, _, space)| *space);
        if qv_side == Some(i) {
            let Some(crate::app::Pane::Quick(qv)) = app.pane.as_mut() else {
                unreachable!("side implies quick view")
            };
            draw_quick_view(frame, area, qv, app.active == i);
        } else if info_side == Some(i) {
            let browse = &app.panels[i.other()];
            let browse_disk = app.disk[i.other()]
                .as_ref()
                .filter(|(dir, ..)| dir == &browse.cwd)
                .and_then(|(_, _, space)| *space);
            draw_info(frame, area, browse, browse_disk, app.active == i);
        } else {
            let mini = mini_line(app, i);
            draw_panel(
                frame,
                area,
                &app.panels[i],
                &mut app.table_states[i],
                Chrome {
                    active: app.active == i,
                    git: app.git_info[i].as_ref().map(|(_, s)| s),
                    disk,
                    mini,
                    columns: app.config.columns(),
                    tree: app.trees[i].as_ref(),
                    format: &app.listing_format,
                    usage: app.du_mode[i].is_some(),
                },
            );
            if app.config.scrollbars
                && app.panels[i].list_mode != ListMode::Tree
                && let Some(track) = panel_scroll_track(area, app.panel_mini(i))
            {
                draw_scrollbar(frame, track, &app.panels[i], app.config.columns());
            }
        }
    }
    draw_quick_search(frame, active_area, app);
    // a message too long for the active panel's status row spills
    // across both panels' rows, which sit on one line in a vertical
    // split - a startup warning cut in half is no warning
    if let Some(msg) = &app.status
        && !app.config.horizontal_split()
        && app.panel_mini(app.active)
        && active_area.height > MINI_STATUS_ROWS
        && msg.chars().count() > active_area.width.saturating_sub(2) as usize
    {
        let row = Rect {
            x: main.x + 1,
            y: active_area.y + active_area.height - 2,
            width: main.width.saturating_sub(2),
            height: 1,
        };
        frame.render_widget(
            Line::from(tail(msg, row.width as usize))
                .style(Style::new().fg(th().error_fg).bg(th().error_bg)),
            row,
        );
    }
    if menubar.height > 0 {
        draw_menubar(frame, menubar, app.menu.as_ref().map(|m| m.menu));
    }
    if cmdline.height > 0 {
        draw_cmdline(frame, cmdline, app);
    }
    if keybar.height > 0 {
        draw_keybar(frame, keybar);
    }

    if let Some(menu) = &app.menu {
        let menus = app.menus();
        draw_menu(frame, menu, &crate::app::menu_bar(&menus));
    }
    // where the open dialog's rows landed, for the mouse; the list
    // dialogs fill it in, everything else leaves it empty
    let mut dialog_rows = None;
    let mut form_hits = Vec::new();
    if let Some(dialog) = &app.dialog {
        match dialog {
            Dialog::Input(d) => draw_input(frame, d),
            Dialog::Confirm(d) => draw_confirm(frame, d, &mut form_hits),
            Dialog::Tree(tree) => draw_tree_dialog(frame, tree),
            Dialog::Transfer(d) => draw_transfer(frame, d, &mut form_hits),
            Dialog::Chmod(d) => draw_chmod(frame, d, &mut form_hits),
            Dialog::Chattr(d) => draw_chattr(frame, d),
            Dialog::Chown(d) => draw_chown(frame, d, &mut form_hits),
            Dialog::Link(d) => draw_link(frame, d, &mut form_hits),
            Dialog::Hotlist(d) => dialog_rows = draw_hotlist(frame, app, d),
            Dialog::UserMenu(d) => dialog_rows = draw_user_menu(frame, d),
            Dialog::Find(d) => draw_find(frame, d, &mut form_hits),
            Dialog::Options(d) => draw_options(frame, d, &mut form_hits),
            Dialog::Pattern(d) => draw_pattern(frame, d, &mut form_hits),
            Dialog::FindResults(d) => draw_find_results(frame, d),
            Dialog::Panelize(d) => draw_panelize(frame, d, &app.config.panelize),
            Dialog::Compare(ask) => {
                let rows: Vec<&str> = crate::app::COMPARE_MODES
                    .iter()
                    .map(|(label, _)| *label)
                    .collect();
                // the same question either way; the title says which of
                // the two answers it is being asked for
                let title = match ask.to_sync {
                    true => " Synchronize: compare how? ",
                    false => " Compare directories ",
                };
                dialog_rows = draw_pick_list(frame, title, &rows, ask.row, 0);
            }
            Dialog::Sync(d) => dialog_rows = draw_sync(frame, d),
            Dialog::Filters(d) => {
                dialog_rows = draw_filters(frame, &app.config.filter, d);
            }
            Dialog::SortGroups(d) => draw_sort_groups(frame, d, &mut form_hits),
            Dialog::Charset(row) => {
                dialog_rows =
                    draw_pick_list(frame, " Character set ", &crate::app::CHARSET_ROWS, *row, 0);
            }
            Dialog::SortOrder(row) => {
                let labels = app.sort_row_labels();
                let rows: Vec<&str> = labels.iter().map(String::as_str).collect();
                dialog_rows = draw_pick_list(frame, " Sort order ", &rows, *row, 0);
            }
            Dialog::Branches(d) => {
                let rows: Vec<&str> = d.rows.iter().map(String::as_str).collect();
                dialog_rows = draw_pick_list(frame, " Switch branch ", &rows, d.row, 0);
            }
            Dialog::Learn(d) => draw_learn(frame, d),
            Dialog::Skin(row) => {
                let names = crate::theme::list();
                let rows: Vec<&str> = names.iter().map(String::as_str).collect();
                dialog_rows = draw_pick_list(frame, " Appearance ", &rows, *row, 0);
            }
            Dialog::RenamePreview(d) => draw_rename_preview(frame, d),
            Dialog::Jobs(selected) => dialog_rows = draw_jobs(frame, &app.jobs, *selected),
            Dialog::Vfs(d) => draw_vfs(frame, d),
            Dialog::Fuzzy(d) => dialog_rows = draw_fuzzy(frame, d),
            Dialog::Palette(d) => draw_palette(frame, d),
            Dialog::Connections(selected) => {
                let saved = app.saved_connections();
                let rows: Vec<String> = match saved.is_empty() {
                    true => vec!["(none yet - Insert adds one)".to_string()],
                    false => saved
                        .iter()
                        .rev()
                        .map(|c| {
                            format!(
                                "{:<14} {}{}{}",
                                c.name,
                                c.url,
                                c.key
                                    .as_deref()
                                    .map(|k| format!("  key {k}"))
                                    .unwrap_or_default(),
                                if c.keyring { "  [keyring]" } else { "" }
                            )
                        })
                        .collect(),
                };
                dialog_rows = draw_history(
                    frame,
                    " Connections - Enter · Ins add · F8 forget · k keyring ",
                    &rows,
                    *selected,
                    None,
                );
            }
            Dialog::RemoteMenu(d) => {
                // the history list draws newest first: hand it the items
                // back to front, and the menu reads top to bottom
                let items: Vec<String> = d.items.iter().rev().cloned().collect();
                dialog_rows =
                    draw_history(frame, &format!(" {} ", d.title), &items, d.selected, None);
            }
            Dialog::History(selected) => {
                dialog_rows = draw_history(
                    frame,
                    " Command history ",
                    app.cmdline.history(),
                    *selected,
                    None,
                );
            }
            Dialog::Undo(selected) => {
                // what a row does is at its start: cut the end, where
                // the history lists keep the end of a command
                let rows: Vec<String> = app
                    .undo_rows()
                    .into_iter()
                    .map(|row| match row.chars().count() > 61 {
                        true => row.chars().take(60).chain(['…']).collect(),
                        false => row,
                    })
                    .collect();
                dialog_rows = draw_history(frame, " Undo ", &rows, *selected, None);
            }
            Dialog::FileHistory(selected) => {
                dialog_rows = draw_history(
                    frame,
                    " Viewed and edited ",
                    app.file_history(),
                    *selected,
                    None,
                );
            }
            Dialog::DirHistory(selected) => {
                let (entries, pos) = app.panels[app.active].history_entries();
                dialog_rows =
                    draw_history(frame, " Directory history ", entries, *selected, Some(pos));
            }
        }
    }
    app.dialog_rows = dialog_rows;
    app.form_hits = form_hits;
    if let Some(job) = app.fg_job() {
        draw_job(frame, job);
        if let Some(ask) = &job.ask {
            draw_ask(frame, ask, job.button);
        }
    }
    if let Some(connect) = &app.connect
        && let Some(ask) = &connect.ask
    {
        draw_connect_ask(frame, ask);
    }
    draw_screen_list(frame, app);
}

/// mc's screen list (M-`): the panels, then every open editor and
/// viewer. It is drawn over whatever is current, because it is reached
/// from there.
fn draw_screen_list(frame: &mut Frame, app: &App) {
    let Some(row) = app.screen_list else { return };
    let base = Style::new().fg(th().dialog_fg).bg(th().dialog_bg);
    let sel = Style::new().fg(th().select_fg).bg(th().select_bg);
    let mut rows = vec![" Panels".to_string()];
    rows.extend(app.screens.iter().map(|s| format!(" {}", s.title())));
    let width = rows
        .iter()
        .map(|r| r.chars().count())
        .max()
        .unwrap_or(20)
        .clamp(24, frame.area().width.saturating_sub(4) as usize);
    let area = centered(width as u16 + 2, rows.len() as u16 + 2, frame.area());
    let inner = popup(frame, area, " Screens ", base);
    for (i, text) in rows.iter().enumerate() {
        if i as u16 >= inner.height {
            break;
        }
        let line = Rect {
            y: inner.y + i as u16,
            height: 1,
            ..inner
        };
        let style = if i == row { sel } else { base };
        frame.render_widget(
            Line::from(format!(
                "{:<w$}",
                tail(text, inner.width as usize),
                w = inner.width as usize
            ))
            .style(style),
            line,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The marked files' summary and the free space share the bottom
    /// border, and both are whole on it: the summary centred in what the
    /// free space leaves. With the free space drawn over a summary
    /// centred on the whole border, the summary lost its tail.
    #[test]
    fn the_bottom_border_holds_both_titles_whole() {
        use ratatui::backend::TestBackend;
        let mut terminal = ratatui::Terminal::new(TestBackend::new(60, 4)).unwrap();
        terminal
            .draw(|frame| {
                let free = " 13.7G / 15.4G free ";
                let block = Block::bordered().title_bottom(Line::from(free).right_aligned());
                let middle = Line::from(" 10 bytes in 2 file(s) ");
                render_panel_frame(frame, block, frame.area(), &middle, (0, free.len()));
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let bottom: String = (0..60).map(|x| buffer[(x, 3)].symbol()).collect();
        assert!(bottom.contains(" 10 bytes in 2 file(s) "), "{bottom}");
        assert!(bottom.contains(" 13.7G / 15.4G free "), "{bottom}");
        assert!(
            bottom.starts_with("└─") && bottom.ends_with(" ┘"),
            "{bottom}"
        );
    }

    #[test]
    fn the_syntax_theme_follows_the_background() {
        assert_eq!(auto_syntax_theme(&mc_theme()), Some("base16-eighties.dark"));
        assert_eq!(
            auto_syntax_theme(&dark_theme()),
            Some("base16-eighties.dark")
        );
        // bw has no colour to give, syntax included
        assert_eq!(auto_syntax_theme(&bw_theme()), None);
        let paper = Theme {
            panel_bg: Color::Rgb(0xfa, 0xfa, 0xf5),
            panel_fg: Color::Black,
            ..mc_theme()
        };
        assert_eq!(auto_syntax_theme(&paper), Some("InspiredGitHub"));
        assert!(is_light(Color::White) && is_light(Color::Indexed(255)));
        assert!(!is_light(Color::Indexed(232)) && !is_light(Color::Blue));
        assert!(is_light(Color::Indexed(231)) && !is_light(Color::Indexed(16)));
    }

    #[test]
    fn the_command_line_cursor_counts_cells() {
        // two wide characters, then the cursor: four cells in, not two
        assert_eq!(cmdline_window("日本", 2, 20), ("日本".to_string(), 4));
        assert_eq!(cmdline_window("ab", 1, 20), ("ab".to_string(), 1));
        // a line wider than the field scrolls so the cursor stays on it
        let (visible, before) = cmdline_window("一二三四五六", 6, 7);
        assert_eq!((visible.as_str(), before), ("四五六", 6));
        assert_eq!(cmdline_window("", 0, 5), (String::new(), 0));
        // an emoji family is two cells wide, as the terminal draws it
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}x";
        assert_eq!(cmdline_window(family, 5, 20).1, 2);
        // an accent takes no cell of its own
        assert_eq!(cmdline_window("e\u{301}", 2, 20).1, 1);
    }

    #[test]
    fn the_inspector_reads_both_ways() {
        let [le, be] = hex_inspect(&[0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x3f]);
        assert!(le.contains("u16 1 ") && le.contains("u32 1 "), "{le}");
        assert!(le.contains("f64 1"), "{le}");
        assert!(
            be.contains("u16 256 ") && be.contains("u32 16777216 "),
            "{be}"
        );
        // fewer bytes than a width asks for: that width is left out
        let [short, _] = hex_inspect(&[0xff, 0xff]);
        assert!(
            short.contains("i16 -1") && !short.contains("u32"),
            "{short}"
        );
    }

    #[test]
    fn fit_and_tail_count_cells_not_characters() {
        use unicode_width::UnicodeWidthStr;
        assert_eq!(fit("日本語", 6, false), "日本語");
        assert_eq!(fit("日本", 6, false).width(), 6);
        // cut through the middle of a wide character: a blank, not half
        assert_eq!(fit("日本語", 5, false), "日本 ");
        assert_eq!(tail("abc日本語", 5), "…本語");
        assert_eq!(tail("日本語", 6), "日本語");
    }

    #[test]
    fn an_old_time_shows_its_year_and_a_new_one_its_time() {
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        assert!(format_time(old).ends_with("2001"), "{}", format_time(old));
        let now = std::time::SystemTime::now();
        assert!(format_time(now).contains(':'), "{}", format_time(now));
    }
    use crate::config::HighlightRule;

    fn rule(pattern: Option<&str>, kind: Option<&str>, color: &str) -> HighlightRule {
        HighlightRule {
            pattern: pattern.map(str::to_string),
            kind: kind.map(str::to_string),
            color: color.into(),
            bold: None,
        }
    }

    fn entry(name: &str, kind: EntryKind, mode: u32) -> Entry {
        Entry {
            name: name.into(),
            kind,
            size: 0,
            mtime: None,
            mode,
            link_target: None,
            extra: Default::default(),
        }
    }

    #[test]
    fn time_left_reads_as_a_clock() {
        assert_eq!(human_time(0.0), "0:00");
        assert_eq!(human_time(9.4), "0:09");
        assert_eq!(human_time(125.0), "2:05");
        assert_eq!(human_time(3725.0), "1:02:05");
        // nothing useful to say about these
        assert_eq!(human_time(-1.0), "--:--");
        assert_eq!(human_time(f64::INFINITY), "--:--");
        assert_eq!(human_time(90_000.0), "--:--");
    }

    #[test]
    fn throughput_reads_in_the_panels_units() {
        assert!(human_rate(1_500_000.0).ends_with("/s"));
        // too slow to be worth a number, or not a number at all
        assert_eq!(human_rate(0.0), "");
        assert_eq!(human_rate(f64::NAN), "");
    }

    #[test]
    fn colours_come_from_mcs_vocabulary() {
        assert_eq!(parse_color("brightred"), Some(Color::LightRed));
        assert_eq!(parse_color("lightred"), Some(Color::LightRed));
        assert_eq!(parse_color("brown"), Some(Color::Yellow));
        // mc's gray is bright black; its lightgray is the plain one
        assert_eq!(parse_color("gray"), Some(Color::DarkGray));
        assert_eq!(parse_color("lightgray"), Some(Color::Gray));
        assert_eq!(parse_color("default"), Some(Color::Reset));
        assert_eq!(parse_color("#ff8000"), Some(Color::Rgb(0xff, 0x80, 0x00)));
        assert_eq!(parse_color("chartreuse"), None);
        assert_eq!(parse_color("#ff80"), None);
    }

    #[test]
    fn a_glob_rule_matches_by_name_and_a_type_rule_by_kind() {
        let (rules, warnings) = compile_highlight(&[
            rule(Some("*.tar.gz"), None, "brightred"),
            rule(None, Some("exe"), "magenta"),
        ]);
        assert!(warnings.is_empty(), "{warnings:?}");
        let tarball = entry("archive.tar.gz", EntryKind::File, 0o644);
        let script = entry("run.sh", EntryKind::File, 0o755);
        assert!(rules[0].matches(&tarball));
        assert!(!rules[0].matches(&script));
        assert!(rules[1].matches(&script));
        assert!(!rules[1].matches(&tarball));
    }

    #[test]
    fn a_highlight_rule_takes_the_dialogs_mask_list() {
        let (rules, warnings) =
            compile_highlight(&[rule(Some("*.c,*.h|*_test.*"), None, "brightgreen")]);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(rules[0].matches(&entry("parser.c", EntryKind::File, 0o644)));
        assert!(rules[0].matches(&entry("parser.h", EntryKind::File, 0o644)));
        assert!(!rules[0].matches(&entry("parser_test.c", EntryKind::File, 0o644)));
        assert!(!rules[0].matches(&entry("parser.rs", EntryKind::File, 0o644)));
        // a rule's mask is case-sensitive, as it was when it was one glob
        assert!(!rules[0].matches(&entry("PARSER.C", EntryKind::File, 0o644)));
    }

    #[test]
    fn unusable_rules_are_dropped_with_a_warning() {
        let (rules, warnings) = compile_highlight(&[
            rule(Some("*.a"), Some("dir"), "red"),
            rule(None, Some("sideways"), "red"),
            rule(None, None, "red"),
            rule(Some("*.b"), None, "chartreuse"),
            rule(Some("*.c"), None, "green"),
        ]);
        assert_eq!(rules.len(), 1, "only the last rule is usable");
        assert_eq!(warnings.len(), 4);
        assert!(warnings[0].contains("both match and type"), "{warnings:?}");
        assert!(warnings[1].contains("sideways"), "{warnings:?}");
        assert!(warnings[2].contains("neither"), "{warnings:?}");
        assert!(warnings[3].contains("chartreuse"), "{warnings:?}");
    }

    #[test]
    fn every_kind_has_a_name() {
        for (name, kind, mode) in [
            ("dir", EntryKind::Dir, 0o755),
            ("linkdir", EntryKind::SymlinkDir, 0o777),
            ("link", EntryKind::SymlinkFile, 0o777),
            ("broken", EntryKind::SymlinkBroken, 0o777),
            ("exe", EntryKind::File, 0o755),
            ("file", EntryKind::File, 0o644),
        ] {
            let (rules, warnings) = compile_highlight(&[rule(None, Some(name), "red")]);
            assert!(warnings.is_empty(), "{name}: {warnings:?}");
            assert!(
                rules[0].matches(&entry("x", kind, mode)),
                "{name} did not match its own kind"
            );
        }
    }
}
