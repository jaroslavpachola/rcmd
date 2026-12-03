//! The mouse: clicks on the panels, their headers and scroll bars,
//! the menu bar and the screens, the wheel, drags, and paths dropped
//! onto the window.

use super::*;

/// Two clicks on one cell within this are a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(500);

impl App {
    pub fn on_mouse(&mut self, mouse: MouseEvent) {
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let now = Instant::now();
                let double = self.last_click.is_some_and(|(at, x, y)| {
                    x == mouse.column && y == mouse.row && now.duration_since(at) < DOUBLE_CLICK
                });
                self.last_click = if double {
                    None
                } else {
                    Some((now, mouse.column, mouse.row))
                };
                self.on_click(mouse.column, mouse.row, double);
            }
            MouseEventKind::Down(MouseButton::Right) => {
                self.on_right_click(mouse.column, mouse.row);
            }
            MouseEventKind::Drag(MouseButton::Left) => self.on_drag(mouse.column, mouse.row),
            MouseEventKind::ScrollUp => self.on_wheel(mouse.column, mouse.row, -3),
            MouseEventKind::ScrollDown => self.on_wheel(mouse.column, mouse.row, 3),
            _ => {}
        }
    }

    /// Where in the editor's text a cell is, if it is on the text: the
    /// gutter counts as column 0, and a wrapped line is walked down to.
    fn editor_pos_at(&self, x: u16, y: u16) -> Option<rcmd_edit::Pos> {
        let st = self.editor()?;
        let x = (x as usize).saturating_sub(st.gutter) as u16;
        if st.prompt.is_some() || y < 1 || (y as usize) > st.rows {
            return None;
        }
        let (line, col) = if st.wrap {
            // walk visual rows down from the top to this row
            let cols = st.wrap_width();
            let (mut line, mut seg) = (st.top, st.top_seg);
            for _ in 0..(y as usize - 1) {
                seg += 1;
                if seg >= ui::ed_line_segs(&st.ed, line, cols) {
                    if line + 1 >= st.ed.line_count() {
                        break;
                    }
                    line += 1;
                    seg = 0;
                }
            }
            let line = line.min(st.ed.line_count().saturating_sub(1));
            (
                line,
                col_at_screen(&st.ed.line(line), seg * cols + x as usize),
            )
        } else {
            let line = (st.top + y as usize - 1).min(st.ed.line_count().saturating_sub(1));
            (line, col_at_screen(&st.ed.line(line), st.left + x as usize))
        };
        Some(rcmd_edit::Pos { line, col })
    }

    /// The left button held and moved: in the editor, a selection from
    /// where it went down to where it is now.
    fn on_drag(&mut self, x: u16, y: u16) {
        if self.dialog.is_some() || self.help.is_some() || self.menu.is_some() {
            return;
        }
        // dragging a panel's scrollbar walks the cursor with it
        for (side, area) in [(0, self.areas.left), (1, self.areas.right)] {
            if let Some(index) = self.scrollbar_entry(side, area, x, y) {
                self.active = side;
                self.panels[side].cursor = index;
                return;
            }
        }
        if let Some(pos) = self.editor_pos_at(x, y)
            && let Some(st) = self.editor_mut()
        {
            st.ed.goto(pos, true);
        }
    }

    /// Files dropped on the window at a cell: the copy form, from them
    /// to the panel they landed on (the active one, if neither).
    pub fn drop_paths(&mut self, paths: Vec<PathBuf>, x: u16, y: u16) {
        let pos = Position { x, y };
        let side = [0, 1]
            .into_iter()
            .find(|&side| match side {
                0 => self.areas.left.contains(pos),
                _ => self.areas.right.contains(pos),
            })
            .unwrap_or(self.active);
        let target = self.panels[side].display_path();
        self.open_transfer_of(Carry::Copy, paths);
        if let Some(Dialog::Transfer(d)) = self.dialog.as_mut() {
            d.dest.set(target);
        }
        self.dirty = true;
    }

    /// An image the screen shows as a file's bytes - the viewer on one,
    /// or the quick view - and the cells it takes. The window paints the
    /// picture there; a terminal has no way to, and shows what it can.
    pub fn image_on_screen(&self) -> Option<(PathBuf, Rect)> {
        let screen = self.areas.screen;
        if let Some(v) = self.viewer() {
            let ruler = u16::from(v.ruler);
            return (!v.hex && is_image(&v.path)).then(|| {
                (
                    v.path.clone(),
                    Rect {
                        x: 0,
                        y: 1 + ruler,
                        width: screen.width,
                        height: screen.height.saturating_sub(2 + ruler),
                    },
                )
            });
        }
        if self.current.is_some() || self.dialog.is_some() {
            return None;
        }
        let Some(Pane::Quick(q)) = &self.pane else {
            return None;
        };
        let (path, _) = q.view.as_ref()?;
        if q.hex || !is_image(path) {
            return None;
        }
        let area = if q.side == 0 {
            self.areas.left
        } else {
            self.areas.right
        };
        Some((
            path.clone(),
            Rect {
                x: area.x + 1,
                y: area.y + 1,
                width: area.width.saturating_sub(2),
                height: area.height.saturating_sub(2),
            },
        ))
    }

    fn on_click(&mut self, x: u16, y: u16, double: bool) {
        // the help covers whatever F1 was pressed over, dialogs too: a
        // click on a link follows it, and nothing reaches underneath
        if let Some(help) = self.help.as_mut() {
            let hit = help
                .drawn
                .iter()
                .find(|&&(row, from, to, _)| row == y && (from..to).contains(&x))
                .map(|&(.., link)| link);
            if let Some(link) = hit {
                help.link = Some(link);
                help.follow();
            }
            return;
        }
        // A form dialog takes a click on a field, a switch or a button;
        // a list dialog on one of its rows.
        if self.dialog.is_some() {
            if !self.click_form(x, y) {
                self.click_dialog_row(x, y, double);
            }
            return;
        }
        // Other prompts stay keyboard-only; the menu is the exception.
        if self.fg_job().is_some()
            || self.connect.is_some()
            || self.find.is_some()
            || self.help.is_some()
            || self.viewer().is_some()
        {
            return;
        }
        if self.editor().is_some() {
            if let Some(pos) = self.editor_pos_at(x, y)
                && let Some(st) = self.editor_mut()
            {
                st.ed.goto(pos, false);
            }
            return;
        }
        if self.menu.is_some() {
            self.menu_click(x, y);
            return;
        }
        self.quick_search = None;
        self.prefix_cx = false;
        let pos = Position { x, y };
        if self.areas.menubar.height > 0 && self.areas.menubar.contains(pos) {
            self.menu = Some(MenuState {
                menu: 0,
                item: first_menu_item(&self.menus()[0].1),
            });
            self.menu_click(x, y);
            return;
        }
        if self.areas.keybar.contains(pos) {
            // ten boxes across the width → F1..F10
            let rel = x - self.areas.keybar.x;
            let n = (1..=10)
                .find(|&i| rel < crate::ui::keybar_box(self.areas.keybar.width, i))
                .unwrap_or(10) as u8;
            self.on_key(KeyEvent::new(KeyCode::F(n), KeyModifiers::NONE));
            return;
        }
        for side in [0, 1] {
            let area = if side == 0 {
                self.areas.left
            } else {
                self.areas.right
            };
            if area.contains(pos) {
                self.panel_click(side, area, x, y, double);
                return;
            }
        }
    }

    /// Whether panel `side` carries the framed row above its bottom
    /// edge: every panel with the mini status on, else the active one
    /// when the status line is - that row *is* the status line, drawn
    /// where mc draws its mini status rather than loose under the
    /// panels.
    pub fn panel_mini(&self, side: usize) -> bool {
        self.config.show_mini_status || (self.config.show_status && self.active == side)
    }

    /// The entry a point on panel `side`'s scrollbar stands for: the
    /// top of the bar is the first entry, the bottom the last.
    fn scrollbar_entry(&self, side: usize, area: Rect, x: u16, y: u16) -> Option<usize> {
        if !self.config.scrollbars || self.panels[side].list_mode == ListMode::Tree {
            return None;
        }
        let track = crate::ui::panel_scroll_track(area, self.panel_mini(side))?;
        let len = self.panels[side].entries.len();
        if x != track.x || y < track.y || y >= track.y + track.height || len < 2 {
            return None;
        }
        let at = (y - track.y) as usize;
        let span = track.height.saturating_sub(1).max(1) as usize;
        Some((at * (len - 1) + span / 2) / span)
    }

    fn panel_click(&mut self, side: usize, area: Rect, x: u16, y: u16, double: bool) {
        self.active = side;
        if self.pane.as_ref().is_some_and(|p| p.side() == side) {
            return;
        }
        if let Some(index) = self.scrollbar_entry(side, area, x, y) {
            self.panels[side].cursor = index;
            return;
        }
        // The tree has no header row and scrolls itself, so a click in
        // one maps through the figure's own visible window.
        if self.panels[side].list_mode == ListMode::Tree {
            let top = area.y + 1;
            let height = area
                .height
                .saturating_sub(2 + crate::ui::MINI_STATUS_ROWS * u16::from(self.panel_mini(side)));
            if y < top || y >= top + height {
                return;
            }
            let row = (y - top) as usize;
            if let Some(tree) = self.trees[side].as_mut() {
                let first = tree.first_visible(height as usize);
                tree.select_row(first + row);
            }
            if double {
                self.tree_enter();
            }
            return;
        }
        if y == area.y + 1 {
            self.header_click(side, area, x);
            return;
        }
        if let Some(index) = self.entry_at(side, area, x, y) {
            self.panels[side].cursor = index;
            if double {
                self.enter_or_open();
            }
        }
    }

    /// Which entry of panel `side` is drawn at (x, y), for a listing
    /// (the tree maps its own clicks).
    fn entry_at(&self, side: usize, area: Rect, x: u16, y: u16) -> Option<usize> {
        // 2 border+header rows on top, 1 border row at the bottom
        let content_y = area.y + 2;
        if y < content_y || y + 1 >= area.y + area.height {
            return None;
        }
        let row = (y - content_y) as usize;
        let offset = self.table_states[side].offset();
        // a brief listing fills column by column, so the x tells us
        // which column was clicked
        let columns = match self.panels[side].list_mode {
            ListMode::User => self.listing_format.repeat.max(1),
            _ => self.config.columns(),
        };
        let index = if matches!(
            self.panels[side].list_mode,
            ListMode::Brief | ListMode::User
        ) && columns > 1
        {
            let inner_w = area.width.saturating_sub(2).max(1);
            let col_w = (inner_w / columns).max(1);
            let col = (x.saturating_sub(area.x + 1) / col_w).min(columns - 1) as usize;
            let rows = area
                .height
                .saturating_sub(3 + crate::ui::MINI_STATUS_ROWS * u16::from(self.panel_mini(side)))
                .max(1) as usize;
            offset + col * rows + row
        } else {
            offset + row
        };
        (index < self.panels[side].entries.len()).then_some(index)
    }

    /// The right button marks what it is on, as mc's does - the cursor
    /// goes there too, so what was marked is plain to see.
    fn on_right_click(&mut self, x: u16, y: u16) {
        if !self.on_panels() {
            return;
        }
        let pos = Position { x, y };
        for side in [0, 1] {
            let area = if side == 0 {
                self.areas.left
            } else {
                self.areas.right
            };
            if !area.contains(pos) || self.panels[side].list_mode == ListMode::Tree {
                continue;
            }
            if let Some(index) = self.entry_at(side, area, x, y) {
                self.active = side;
                self.panels[side].cursor = index;
                self.panels[side].toggle_mark();
            }
        }
    }

    /// Click on the column-header row: sort by that column, a second
    /// click reverses - mirroring the F9 > Sort menu. Column x-ranges
    /// re-derive the table layout (fixed widths + 1 spacing).
    fn header_click(&mut self, side: usize, area: Rect, x: u16) {
        let inner_w = area.width.saturating_sub(2) as usize;
        let rel = x.saturating_sub(area.x + 1) as usize;
        if rel >= inner_w {
            return;
        }
        // a user-defined format sorts by whichever field was clicked,
        // through the same layout the renderer used
        if self.panels[side].list_mode == ListMode::User && !self.panels[side].is_disks() {
            let sets = self.listing_format.repeat.max(1);
            let set_width = (area.width.saturating_sub(2) / sets).max(1);
            let mut x = rel as u16 % set_width.max(1);
            let mut key = None;
            for (item, width) in self.listing_format.layout(set_width) {
                if x < width {
                    key = match item {
                        Item::Field(Field::Name, _) => Some(SortKey::Name),
                        Item::Field(Field::Size | Field::BSize, _) => Some(SortKey::Size),
                        Item::Field(Field::Mtime, _) => Some(SortKey::Mtime),
                        Item::Field(Field::Atime, _) => Some(SortKey::Atime),
                        Item::Field(Field::Ctime, _) => Some(SortKey::Ctime),
                        Item::Field(Field::Owner, _) => Some(SortKey::Owner),
                        Item::Field(Field::Group, _) => Some(SortKey::Group),
                        _ => None,
                    };
                    break;
                }
                // +1 for the gap the renderer puts between columns
                x = x.saturating_sub(width + 1);
            }
            if let Some(key) = key {
                self.panels[side].set_sort(key);
            }
            return;
        }
        let panel = &mut self.panels[side];
        let key = match panel.list_mode {
            // the tree draws no header row, and a user format was
            // handled above; neither reaches here
            ListMode::Tree => None,
            ListMode::Brief => Some(SortKey::Name),
            ListMode::Full if panel.is_processes() => {
                // [Name (fill), User 8, CPU% 5, Memory 7, Started 12]
                let name_w = inner_w.saturating_sub(36);
                [
                    (name_w, SortKey::Name),
                    (name_w + 9, SortKey::Owner),
                    (name_w + 15, SortKey::Cpu),
                    (name_w + 23, SortKey::Size),
                ]
                .iter()
                .find(|(end, _)| rel < *end)
                .map(|(_, key)| *key)
                .or(Some(SortKey::Mtime))
            }
            ListMode::Full | ListMode::Long | ListMode::User if panel.is_disks() => {
                // [Mount point (fill), Type 8, Size 7, Free 7, Use 13]:
                // the point is the name, and a size is a size
                let name_w = inner_w.saturating_sub(39);
                match rel < name_w + 9 {
                    true => Some(SortKey::Name),
                    false => Some(SortKey::Size),
                }
            }
            ListMode::Full => {
                // [Name (fill), Size 7, Modify time 12], spacing 1; a
                // Kind column sits left of Size, and sorts as the name
                let name_w = inner_w.saturating_sub(21);
                if rel < name_w {
                    Some(SortKey::Name)
                } else if rel < name_w + 8 {
                    Some(SortKey::Size)
                } else {
                    Some(SortKey::Mtime)
                }
            }
            ListMode::Long => {
                // [Perms 10, Owner 8, Group 8, Size 7, Name (fill)]
                if rel < 29 {
                    None // perms/owner/group have no sort key
                } else if rel < 37 {
                    Some(SortKey::Size)
                } else {
                    Some(SortKey::Name)
                }
            }
            // a user format was handled above, but for the disks'
            ListMode::User => None,
        };
        if let Some(key) = key {
            panel.set_sort(key);
        }
    }

    fn menu_click(&mut self, x: u16, y: u16) {
        let menus = self.menus();
        let Some(ms) = self.menu.as_mut() else { return };
        let (titles, dropdown) =
            crate::ui::menu_layout(&menu_bar(&menus), ms.menu, self.areas.screen);
        if y == self.areas.screen.y {
            match titles.iter().position(|(tx, tw)| x >= *tx && x < tx + tw) {
                Some(menu) => {
                    ms.menu = menu;
                    ms.item = first_menu_item(&menus[menu].1);
                }
                None => self.menu = None,
            }
            return;
        }
        let inner = Rect {
            x: dropdown.x + 1,
            y: dropdown.y + 1,
            width: dropdown.width.saturating_sub(2),
            height: dropdown.height.saturating_sub(2),
        };
        if inner.contains(Position { x, y }) {
            let idx = (y - inner.y) as usize;
            // a separator click keeps the menu open
            if let Some(Some((_, _, action))) = menus[ms.menu].1.get(idx) {
                let (action, menu) = (*action, ms.menu);
                self.menu = None;
                self.run_menu_action(menu, action);
            }
            return;
        }
        self.menu = None;
    }

    fn on_wheel(&mut self, x: u16, y: u16, delta: isize) {
        // a list dialog scrolls under the wheel as under the arrows
        let list = self.dialog_rows.is_some()
            || matches!(
                self.dialog,
                Some(
                    Dialog::FindResults(_)
                        | Dialog::Fuzzy(_)
                        | Dialog::History(_)
                        | Dialog::Undo(_)
                )
            );
        if self.dialog.is_some() && list && self.fg_job().is_none() && self.connect.is_none() {
            let code = if delta < 0 {
                KeyCode::Up
            } else {
                KeyCode::Down
            };
            for _ in 0..delta.unsigned_abs() {
                self.on_dialog_key(KeyEvent::new(code, KeyModifiers::NONE));
            }
            return;
        }
        if self.fg_job().is_some()
            || self.connect.is_some()
            || self.find.is_some()
            || self.dialog.is_some()
            || self.menu.is_some()
        {
            return;
        }
        if let Some(help) = self.help.as_mut() {
            help.scroll(delta);
            return;
        }
        if let Some(st) = self.editor_mut() {
            if st.prompt.is_none() {
                st.ed.move_vert(delta, false);
                self.ensure_editor_visible();
            }
            return;
        }
        if let Some(v) = self.viewer_mut() {
            let rows = v.rows.max(1);
            viewer_scroll(v, delta, rows);
            return;
        }
        let pos = Position { x, y };
        for side in [0, 1] {
            let area = if side == 0 {
                self.areas.left
            } else {
                self.areas.right
            };
            if !area.contains(pos) {
                continue;
            }
            if let Some(Pane::Quick(qv)) = self.pane.as_mut()
                && qv.side == side
            {
                if delta < 0 {
                    qv.top = qv.top.saturating_sub(delta.unsigned_abs());
                } else if let Some((_, fv)) = qv.view.as_mut() {
                    let want = qv.top + delta as usize;
                    let _ = fv.ensure_lines(want + 1);
                    qv.top = want.min(fv.known_lines().saturating_sub(1));
                }
                return;
            }
            if self.info_side() == Some(side) {
                return;
            }
            // a tree panel scrolls its figure, not the listing beneath
            if self.panels[side].list_mode == ListMode::Tree {
                if let Some(tree) = self.trees[side].as_mut() {
                    for _ in 0..delta.unsigned_abs() {
                        if delta < 0 {
                            tree.up();
                        } else {
                            tree.down();
                        }
                    }
                }
                return;
            }
            // scroll the hovered panel's cursor without stealing focus
            let panel = &mut self.panels[side];
            for _ in 0..delta.unsigned_abs() {
                if delta < 0 {
                    panel.move_up();
                } else {
                    panel.move_down();
                }
            }
            return;
        }
    }
}
