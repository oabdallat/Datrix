//! View of the sidebar: header, filter and the rows of folders and connections.

use crate::app::{App, Msg};
use crate::connections::ConnectionsMsg;
use crate::drivers::DriversMsg;
use crate::icons::{Ico, Tone, icon, spinner};
use crate::menu::{MenuMsg, Target};
use crate::settings::SettingsMsg;
use crate::sessions::Session;
use crate::sidebar::folders::FOLDER_INPUT;
use crate::sidebar::{Drag, SidebarMsg, tree};
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, btn, guard_chips, input, meta, monogram, section, small};
use datrix_core::ConnectionConfig;
use iced::widget::text::{self};
use iced::widget::{Column, Space, button, column, container, mouse_area, row, scrollable};
use iced::{Center, Fill, Padding};

/// One tree row: selection fill inset 6px with a 2px accent bar on its left edge when active.
pub(super) fn tree_row<'a>(body: El<'a>, active: bool, over: bool, drop: bool) -> El<'a> {
    let bar = container(Space::new()).width(2).height(Fill).style(th::bar(active));
    container(container(row![bar, body].align_y(Center)).height(th::ROW).width(Fill).style(th::row_bg(active, over, drop))).padding([0, 6]).width(Fill).into()
}

/// Content of a tree row: indent, 10px chevron column, a leading icon / tile, the label, right-aligned meta.
pub(super) fn trow<'a>(indent: f32, chev: Option<bool>, lead: El<'a>, label: El<'a>, meta: Option<El<'a>>) -> El<'a> {
    let chev: El = match chev {
        Some(open) => icon(if open { Ico::Down } else { Ico::Right }, 10.0, Tone::Faint).into(),
        None => Space::new().width(10).into(),
    };
    let mut r = row![Space::new().width(indent), chev, lead, container(label).width(Fill).clip(true)].spacing(6).align_y(Center);
    if let Some(m) = meta {
        r = r.push(m);
    }
    r.push(Space::new().width(4)).into()
}

impl App {
    pub(crate) fn sidebar(&self) -> El<'_> {
        let active_sess = self.active_tab().session.as_deref();
        let head = container(
            row![
                section("Connections"),
                Space::new().width(Fill),
                small(Ico::FolderPlus, "New folder", Msg::Sidebar(SidebarMsg::NewFolder(String::new())), false),
                small(Ico::Plus, "New connection", Msg::Connections(ConnectionsMsg::NewConn), false),
                small(Ico::More, "More", Msg::Menu(MenuMsg::Open(Target::Blank)), false),
            ]
            .spacing(2)
            .align_y(Center),
        )
        .height(32)
        .width(Fill)
        .align_y(Center)
        .padding(Padding { top: 0.0, right: 8.0, bottom: 0.0, left: 14.0 });
        let filter = container(input("Filter connections", &self.sidebar.filter).on_input(|s| Msg::Sidebar(SidebarMsg::Filter(s)))).padding(Padding { top: 0.0, right: 8.0, bottom: 8.0, left: 8.0 });

        let mut col = Column::new().spacing(0);
        if self.saved.is_empty() && self.sidebar.layout.folders.is_empty() {
            col = col.push(
                container(
                    column![
                        text("No connections yet").size(12.5).font(th::semibold()),
                        text("Create one to browse tables, run queries and edit data. Right-click anything in this list for its actions.").size(12).style(th::t_dim),
                    ]
                    .spacing(4),
                )
                .padding(12),
            );
        }
        if let Some(e) = &self.sidebar.folder_edit {
            col = col.push(
                container(
                    row![
                        input(if e.target.is_some() { "New folder name" } else { "Folder name" }, &e.name).id(FOLDER_INPUT).on_input(|s| Msg::Sidebar(SidebarMsg::FolderName(s))).on_submit(Msg::Sidebar(SidebarMsg::FolderOk)),
                        btn("Save", Some(Msg::Sidebar(SidebarMsg::FolderOk)), th::primary),
                        btn("Cancel", Some(Msg::Sidebar(SidebarMsg::FolderCancel)), th::ghost),
                    ]
                    .spacing(4)
                    .align_y(Center),
                )
                .padding([0, 8]),
            );
        }
        if self.sidebar.filter.trim().is_empty() {
            col = self.tree(col, "", 0, active_sess);
        } else {
            // A filter flattens the tree: every matching connection and the matching tables of live ones.
            let needle = self.sidebar.filter.trim().to_lowercase();
            for c in self.saved.iter().filter(|c| self.sidebar.layout.label_of(&c.name).to_lowercase().contains(&needle) || self.found_in(&c.name, &needle)) {
                col = self.conn_row(col, c, 0, active_sess);
            }
        }

        // Dropping on empty space in the list (no row under the cursor) moves the item to the top
        // level, so the whole list lights up while that is the target.
        let root_on = self.sidebar.drag.as_ref().is_some_and(|d| d.live) && self.sidebar.hover.is_none() && self.over_list();
        let list = container(mouse_area(scrollable(col).style(th::scroll).width(Fill).height(Fill)).on_right_press(Msg::Menu(MenuMsg::Open(Target::Blank))))
            .width(Fill)
            .height(Fill)
            .style(th::row_bg(false, false, root_on));
        let nav = |ico: Ico, label: &'static str, m: Msg, on: bool| {
            button(row![icon(ico, 14.0, if on { Tone::Ink } else { Tone::Dim }), text(label).size(12)].spacing(6).align_y(Center)).on_press(m).padding([4, 8]).style(th::nav_btn(on))
        };
        let foot = container(
            row![
                nav(Ico::Plugins, "Drivers", Msg::Drivers(DriversMsg::Show), self.drivers.open),
                nav(Ico::Sliders, "Settings", Msg::Settings(SettingsMsg::Show), self.settings.open),
                Space::new().width(Fill),
                small(if self.settings.dark { Ico::Sun } else { Ico::Moon }, "Switch theme", Msg::Settings(SettingsMsg::ToggleTheme), false),
            ]
            .spacing(2)
            .align_y(Center),
        )
        .height(32)
        .padding([0, 6])
        .align_y(Center);
        let side = container(column![head, filter, list, th::hline(), foot]).width(self.sidebar.width - 4.0).height(Fill).style(th::sidebar);
        // A 4px grab strip with the hairline in its middle; the width stays within SIDEBAR_MIN..SIDEBAR_MAX.
        let handle = mouse_area(container(th::vline()).width(4).height(Fill).center_x(4)).on_press(Msg::Sidebar(SidebarMsg::SideStart)).interaction(iced::mouse::Interaction::ResizingHorizontally);
        row![side, handle].into()
    }

    /// The highlighted row: the one an open menu belongs to, else the one under the mouse.
    pub(super) fn lit_row(&self) -> Option<&str> {
        self.menu.as_ref().map_or(self.sidebar.hover.as_deref(), |m| m.row.as_deref())
    }

    /// One row of the tree wired for hover, click, right-click and drag.
    fn rowbox<'a>(&'a self, key: String, target: Target, body: El<'a>, active: bool, droppable: bool) -> El<'a> {
        let live = self.sidebar.drag.as_ref().is_some_and(|d| d.live);
        let over = self.lit_row();
        let hot = over == Some(key.as_str()) && !live;
        let drop = live && droppable && over == Some(key.as_str());
        mouse_area(tree_row(body, active, hot, drop))
            .on_press(Msg::Sidebar(SidebarMsg::RowDown(key.clone())))
            .on_right_press(Msg::Menu(MenuMsg::Open(target)))
            .on_enter(Msg::Sidebar(SidebarMsg::Hover(key.clone())))
            .on_exit(Msg::Sidebar(SidebarMsg::HoverOff(key)))
            .interaction(if live { iced::mouse::Interaction::Grabbing } else { iced::mouse::Interaction::Pointer })
            .into()
    }

    /// The sidebar filter matches something in an open database of this connection.
    fn found_in(&self, conn: &str, needle: &str) -> bool {
        let of = |s: &Session| s.name == conn || s.name.strip_prefix(conn).is_some_and(|r| r.starts_with(" / "));
        self.sessions.iter().any(|s| of(s) && self.filter_hits(s, needle))
    }

    /// Open databases of connection `conn` that its tree cannot show, because it is not open itself (it was lost).
    pub(crate) fn orphans(&self, conn: &str) -> impl Iterator<Item = &Session> {
        let nested = self.session(conn).is_none().then(|| format!("{conn} / "));
        self.sessions.iter().filter(move |s| nested.as_ref().is_some_and(|n| s.name.starts_with(n)))
    }

    /// A connection row and, when it is live and unfolded, its schema tree.
    fn conn_row<'a>(&'a self, mut col: Column<'a, Msg>, c: &'a ConnectionConfig, depth: u8, active_sess: Option<&str>) -> Column<'a, Msg> {
        let connected = self.session(&c.name);
        let is_active = active_sess == Some(c.name.as_str());
        let needle = self.sidebar.filter.trim().to_lowercase();
        let found = self.found_in(&c.name, &needle);
        let shut = self.sidebar.shut_conns.contains(&c.name) && !found;
        let count = |s: &Session| if found { tree::hits(&s.tables, &s.objects, self.sidebar.show_system, &needle) } else { tree::summary(&s.tables, &s.objects, self.sidebar.show_system, self.caps(&s.name)).0 };
        let chips = guard_chips(c);
        let chips_w = if chips.is_some() { 50.0 } else { 0.0 };
        let state: Option<El> = if self.connecting.contains(&c.name) { Some(spinner(12.0).into()) } else { connected.map(|s| meta(count(s).to_string())) };
        // A filtered list has no folders to tell two of the same name apart.
        let shown = if needle.is_empty() { self.sidebar.layout.label_of(&c.name).to_string() } else { self.conn_title(&c.name) };
        let body = trow(
            8.0 + f32::from(depth) * 14.0,
            connected.is_some().then_some(!shut),
            monogram(&self.pick(c), connected.is_some()), // a catalog JDBC or ODBC connection shows its database's logo
            text(shown.clone()).size(12.5).style(if connected.is_some() { th::t_ink } else { th::t_dim }).wrapping(text::Wrapping::None).into(),
            (chips.is_some() || state.is_some()).then(|| row![].push(chips).push(state).spacing(6).align_y(Center).into()),
        );
        let body = self.row_tip(body, &shown, self.sidebar.width - f32::from(depth) * 14.0 - 100.0 - chips_w);
        col = col.push(self.rowbox(format!("c:{}", c.name), Target::Conn(c.name.clone()), body, is_active, false));
        if let Some(s) = connected.filter(|_| !shut) {
            col = self.session_rows(col, s, &c.name, depth, false);
        }
        for s in self.orphans(&c.name) {
            let shut = self.sidebar.shut_conns.contains(&s.name) && !self.filter_hits(s, &needle);
            let db = s.name[c.name.len() + 3..].to_string();
            let body = trow(
                8.0 + f32::from(depth + 1) * 14.0,
                Some(!shut),
                icon(Ico::Database, 14.0, Tone::Ink).into(),
                text(db).size(12.5).wrapping(text::Wrapping::None).into(),
                Some(meta(count(s).to_string())),
            );
            col = col.push(self.rowbox(format!("c:{}", s.name), Target::Conn(s.name.clone()), body, active_sess == Some(s.name.as_str()), false));
            if !shut {
                col = self.session_rows(col, s, &c.name, depth + 1, true);
            }
        }
        col
    }

    /// One folder level: subfolders first (collapsible), then the connections placed in it.
    /// Rows are drag sources; folders are drop targets. Everything else lives in the right-click menu.
    pub(crate) fn tree<'a>(&'a self, mut col: Column<'a, Msg>, folder: &str, depth: u8, active_sess: Option<&str>) -> Column<'a, Msg> {
        for sub in self.sidebar.layout.children(folder) {
            let name = sub.rsplit('/').next().unwrap_or(sub).to_string();
            let shut = self.sidebar.collapsed.contains(sub);
            let body = trow(
                8.0 + f32::from(depth) * 14.0,
                Some(!shut),
                icon(if shut { Ico::Folder } else { Ico::FolderOpen }, 14.0, Tone::Dim).into(),
                text(name).size(12.5).font(th::medium()).into(),
                None,
            );
            col = col.push(self.rowbox(format!("f:{sub}"), Target::Folder(sub.to_string()), body, false, true));
            if !shut {
                col = self.tree(col, sub, depth + 1, active_sess);
            }
        }
        for c in self.saved.iter().filter(|c| self.sidebar.layout.folder_of(&c.name) == folder) {
            col = self.conn_row(col, c, depth, active_sess);
        }
        col
    }

    /// The pill that follows the cursor while a sidebar row is being dragged.
    pub(crate) fn ghost_layer<'a>(&'a self, d: &Drag) -> El<'a> {
        let (ico, name) = match d.key.split_once(':') {
            Some(("f", p)) => (Ico::Folder, p.rsplit('/').next().unwrap_or(p).to_string()),
            Some((_, n)) => (Ico::Database, self.conn_title(n)),
            None => (Ico::Database, d.key.clone()),
        };
        let pill = container(row![icon(ico, 14.0, Tone::Accent), text(name).size(12)].spacing(6).align_y(Center)).padding([4, 10]).style(th::ghost_pill);
        container(pill).padding(Padding { top: self.window.cursor.y + 12.0, right: 0.0, bottom: 0.0, left: self.window.cursor.x + 14.0 }).width(Fill).height(Fill).into()
    }
}
