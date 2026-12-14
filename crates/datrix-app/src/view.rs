//! View half of the Elm loop: pure functions from state to widgets.

use crate::icons::{icon, logo, spinner, Ico, Tone};
use crate::theme as th;
use crate::theme::txt as text;
use crate::*;
use iced::widget::{column, tooltip};
use iced::{Center, Length, Padding};

type El<'a> = Element<'a, Msg>;

/// Editor line height in px (design: 20px for the 12px editor font).
pub(crate) const EDITOR_LH: f32 = 20.0;

fn tipbox<'a>(s: &'static str) -> El<'a> {
    container(text(s).size(11)).padding([3, 8]).style(th::tip_box).into()
}

/// 22px icon-only button with a hover label.
pub(crate) fn small<'a>(i: Ico, tip: &'static str, m: Msg, danger: bool) -> El<'a> {
    let b = button(container(icon(i, 14.0, if danger { Tone::Danger } else { Tone::Dim })).center(22.0))
        .on_press(m)
        .padding(0)
        .style(if danger { th::danger_ghost } else { th::ghost });
    tooltip(b, tipbox(tip), tooltip::Position::Bottom).gap(4).into()
}

/// 24px toolbar button with a leading icon.
pub(crate) fn sbtn<'a>(i: Ico, tone: Tone, label: impl text::IntoFragment<'a>, m: Option<Msg>, style: fn(&Theme, button::Status) -> button::Style) -> button::Button<'a, Msg> {
    button(row![icon(i, 14.0, tone), text(label).size(12.5)].spacing(6).align_y(Center)).on_press_maybe(m).padding([4, 10]).style(style)
}

/// A connection name in a toolbar: one line, cut at `max` instead of wrapping when a half-screen
/// window runs out of room.
fn one_line<'a>(t: iced::widget::Text<'a, Theme>, max: f32) -> El<'a> {
    container(t.wrapping(text::Wrapping::None)).max_width(max).clip(true).into()
}

/// A small hint bubble under a control.
pub(crate) fn tip<'a>(content: impl Into<El<'a>>, hint: &'static str) -> El<'a> {
    tooltip(content, tipbox(hint), tooltip::Position::Bottom).gap(4).into()
}

/// 28px button with a leading icon (dialogs).
pub(crate) fn ibtn<'a>(i: Ico, tone: Tone, label: impl text::IntoFragment<'a>, m: Option<Msg>, style: fn(&Theme, button::Status) -> button::Style) -> button::Button<'a, Msg> {
    button(row![icon(i, 14.0, tone), text(label).size(12.5)].spacing(6).align_y(Center)).on_press_maybe(m).padding([6, 12]).style(style)
}

/// 24px text button (toolbars).
pub(crate) fn btn<'a>(label: impl text::IntoFragment<'a>, m: Option<Msg>, style: fn(&Theme, button::Status) -> button::Style) -> button::Button<'a, Msg> {
    button(text(label).size(12.5)).on_press_maybe(m).padding([4, 10]).style(style)
}

/// 28px text button (dialogs).
pub(crate) fn dbtn<'a>(label: impl text::IntoFragment<'a>, m: Option<Msg>, style: fn(&Theme, button::Status) -> button::Style) -> button::Button<'a, Msg> {
    button(text(label).size(12.5)).on_press_maybe(m).padding([6, 14]).style(style)
}

/// Section label: small caps look, 11px / 600 / text-3.
pub(crate) fn section<'a>(s: &str) -> text::Text<'a> {
    text(s.to_uppercase()).size(11).font(th::semibold()).style(th::t_faint)
}

/// Page heading, 15px / 600.
fn heading<'a>(s: impl text::IntoFragment<'a>) -> text::Text<'a> {
    text(s).size(15).font(th::semibold())
}

fn notice<'a>(m: impl text::IntoFragment<'a>, good: bool) -> El<'a> {
    container(row![icon(if good { Ico::Check } else { Ico::Alert }, 14.0, if good { Tone::Ok } else { Tone::Danger }), text(m).size(12.5).width(Fill)].spacing(8).align_y(Center))
        .padding([6, 10])
        .width(Fill)
        .style(th::banner(good))
        .into()
}

/// 24px input (toolbars, sidebar filter).
/// First field of the New row dialog, focused when it opens.
pub(crate) const INSERT_FIRST: &str = "datrix-insert-first";

/// The SQL editor, focused when a query tab opens.
pub(crate) const EDITOR_ID: &str = "datrix-sql-editor";
pub(crate) const TABS_ID: &str = "datrix-tab-strip";
pub(crate) const TAB_ON_ID: &str = "datrix-tab-on";

fn focused(kp: &text_editor::KeyPress) -> bool {
    matches!(kp.status, text_editor::Status::Focused { .. })
}

/// Keys the suggestion list takes from the editor while it is open (`listing`).
fn hint_key(k: Named, listing: bool) -> Option<Msg> {
    use crate::hints::HintKey as H;
    let key = match k {
        Named::Tab => H::Tab, // an indent without a list
        _ if !listing => return None,
        Named::Enter => H::Enter,
        Named::ArrowUp => H::Up,
        Named::ArrowDown => H::Down,
        Named::PageUp => H::PageUp,
        Named::PageDown => H::PageDown,
        Named::Escape => return Some(Msg::Noop), // the app's Escape closes the list; the editor keeps its focus
        _ => return None,
    };
    Some(Msg::HintKey(key))
}

pub(crate) fn input<'a>(placeholder: &str, value: &str) -> text_input::TextInput<'a, Msg> {
    text_input(placeholder, value).padding([4, 8]).size(12).font(th::ui()).style(th::input)
}

/// 28px input (dialogs).
pub(crate) fn dinput<'a>(placeholder: &str, value: &str) -> text_input::TextInput<'a, Msg> {
    text_input(placeholder, value).padding([6, 10]).size(12.5).font(th::ui()).style(th::input)
}

fn pick<'a, T: ToString + PartialEq + Clone + 'a>(opts: Vec<T>, sel: T, m: impl Fn(T) -> Msg + 'a) -> El<'a> {
    pick_list(opts, Some(sel), m).padding([6, 10]).text_size(12.5).font(th::ui()).style(th::pick).menu_style(th::pick_menu).width(Fill).into()
}

/// A modal over a dimmed window: header (40px), optional tab row, scrolling body, pinned footer on the chrome tone.
/// `foot_h` is the footer's height so the body gets the rest of the window.
fn dialog<'a>(head: impl Into<El<'a>>, sub: Option<El<'a>>, body: impl Into<El<'a>>, footer: impl Into<El<'a>>, width: f32, win_h: f32, foot_h: f32) -> El<'a> {
    let head = container(head).height(40).width(Fill).padding([0, 16]).align_y(Center);
    let sub_h = if sub.is_some() { 35.0 } else { 0.0 };
    let scroll = container(scrollable(container(body).padding(20).width(Fill)).style(th::scroll)).max_height((win_h - 48.0 - 41.0 - sub_h - foot_h).max(200.0));
    let foot = container(footer).padding([10, 16]).width(Fill).style(th::dialog_foot);
    let mut card = Column::new().push(head).push(th::hline());
    if let Some(s) = sub {
        card = card.push(container(s).padding([0, 16]).width(Fill).height(34)).push(th::hline());
    }
    let card = container(card.push(scroll).push(th::hline()).push(foot)).width(Fill).max_width(width).style(th::dialog);
    mouse_area(container(card).center(Fill).padding(24).style(th::scrim)).on_press(Msg::Noop).on_middle_press(Msg::Noop).into()
}

/// Dialog title: "New connection" 13/600 plus a muted step note.
fn dlg_title<'a>(title: impl text::IntoFragment<'a>, sub: impl text::IntoFragment<'a>, close: Msg) -> El<'a> {
    row![
        text(title).size(13).font(th::semibold()),
        text(sub).size(11.5).style(th::t_faint),
        Space::new().width(Fill),
        small(Ico::Close, "Close \u{b7} Esc", close, false),
    ]
    .spacing(10)
    .align_y(Center)
    .into()
}

fn empty<'a>(title: &'a str, hint: &'a str) -> El<'a> {
    container(column![icon(Ico::Database, 28.0, Tone::Faint), Space::new().height(4), text(title).size(13).font(th::semibold()), text(hint).size(12).style(th::t_dim)].spacing(4).align_x(Center))
        .center(Fill)
        .into()
}

/// One tree row: selection fill inset 6px with a 2px accent bar on its left edge when active.
fn tree_row<'a>(body: El<'a>, active: bool, over: bool, drop: bool) -> El<'a> {
    let bar = container(Space::new()).width(2).height(Fill).style(th::bar(active));
    container(container(row![bar, body].align_y(Center)).height(th::ROW).width(Fill).style(th::row_bg(active, over, drop))).padding([0, 6]).width(Fill).into()
}

/// Content of a tree row: indent, 10px chevron column, a leading icon / tile, the label, right-aligned meta.
fn trow<'a>(indent: f32, chev: Option<bool>, lead: El<'a>, label: El<'a>, meta: Option<El<'a>>) -> El<'a> {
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

/// Characters of a table's label in the tree (the schema is left off inside schema folders).
fn tab_label_len(name: &str, in_schema: bool) -> usize {
    if in_schema { name.split_once('.').map_or(name, |(_, n)| n).chars().count() } else { name.chars().count() }
}

/// What a multi-cell selection holds, spreadsheet style: the numbers add up in the status bar.
fn sel_info(tab: &Tab, rs: &ResultSet) -> Option<String> {
    let (r0, c0, r1, c1) = tab.span().filter(|&(r0, c0, r1, c1)| (r0, c0) != (r1, c1))?;
    let cells = (r1 - r0 + 1) * (c1 - c0 + 1);
    if cells > 200_000 {
        return Some(format!("{cells} cells"));
    }
    let last = r1.min(rs.rows.len().saturating_sub(1));
    let st = data_tools::stats(rs.rows.get(r0..=last).unwrap_or_default().iter().flat_map(|row| row.get(c0..=c1.min(row.len().saturating_sub(1))).unwrap_or_default().iter()));
    Some(if st.numbers > 0 {
        format!(
            "{cells} cells \u{b7} sum {} \u{b7} avg {} \u{b7} min {} \u{b7} max {}",
            data_tools::fmt_num(st.sum),
            data_tools::fmt_num(st.avg().unwrap_or(0.0)),
            data_tools::fmt_num(st.min),
            data_tools::fmt_num(st.max)
        )
    } else {
        format!("{cells} cells")
    })
}

/// "40K", "1.2M": bytes in the unit the sidebar can fit.
fn human_bytes(n: u64) -> String {
    const U: [&str; 5] = ["B", "K", "M", "G", "T"];
    let (mut v, mut i) = (n as f64, 0);
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 || v >= 10.0 { format!("{v:.0}{}", U[i]) } else { format!("{v:.1}{}", U[i]) }
}

/// A small bar (width relative to the biggest table) with the size beside it, like DBeaver's navigator.
fn size_bar<'a>(bytes: u64, biggest: u64, with_text: bool) -> El<'a> {
    // Narrow on purpose: the table name gets whatever the sidebar has left, so the bar must not eat it.
    let w = (24.0 * bytes as f32 / biggest as f32).clamp(2.0, 24.0);
    let bar = container(container(Space::new()).width(w).height(4).style(th::size_bar)).width(24).align_x(iced::Right);
    if !with_text {
        return bar.into();
    }
    row![bar, container(meta(human_bytes(bytes))).width(32).align_x(iced::Right)].spacing(3).align_y(Center).into()
}

fn meta<'a>(s: impl text::IntoFragment<'a>) -> El<'a> {
    text(s).size(11.5).style(th::t_faint).wrapping(text::Wrapping::None).into()
}

/// Driver monogram tile (18x16) with a green dot when the connection is live.
fn monogram<'a>(driver: &str, live: bool) -> El<'a> {
    let letters = letters(driver);
    let tile: El = match logo(driver, 14.0) {
        Some(l) => container(l).center_x(18).center_y(16).into(),
        None => container(text(letters).size(8.5).font(th::mono_bold())).center_x(18).center_y(16).style(th::mono_tile).into(),
    };
    if live {
        iced::widget::stack![tile, container(container(Space::new()).width(7).height(7).style(th::badge)).width(Fill).height(Fill).align_right(Fill).align_bottom(Fill)]
            .width(18)
            .height(16)
            .into()
    } else {
        tile
    }
}

impl App {
    /// Custom title bar: logo, breadcrumb pill, window buttons. Dragging it moves the window.
    /// Window title: the active connection and table with its host, as the old custom title bar showed them.
    pub(crate) fn title(&self) -> String {
        let t = self.active_tab();
        let Some(s) = (if self.home { None } else { t.session.as_deref() }) else { return "Datrix".into() };
        let mut title = s.to_string();
        if let Some(tb) = &t.table {
            title = format!("{tb} \u{b7} {title}");
        }
        if let Some(c) = self.saved_of(s) {
            match (c.options.get("host"), c.options.get("port")) {
                (Some(h), Some(p)) if !h.is_empty() && !p.is_empty() => title.push_str(&format!(" ({h}:{p})")),
                (Some(h), _) if !h.is_empty() => title.push_str(&format!(" ({h})")),
                _ => {}
            }
        }
        format!("{title} \u{2014} Datrix")
    }

    /// DBeaver-style main toolbar: connection and script actions, transaction control, the active connection.
    pub(crate) fn toolbar(&self) -> El<'_> {
        let sess = self.active_tab().session.clone().filter(|s| self.session(s).is_some());
        let live = sess.as_ref().and_then(|s| self.session(s));
        let (manual, pending) = live.map_or((false, false), |s| (s.manual, s.pending));
        let div = || container(Space::new()).width(1).height(16).style(th::divider);
        // A half-screen window (Snap): icon-only buttons (the tooltips still name them).
        let narrow = self.win.width < 900.0;
        let label = |l: &'static str| if narrow { "" } else { l };
        let mut t = row![
            tip(sbtn(Ico::Plus, Tone::Ink, label("Connection"), Some(Msg::NewConn), th::ghost), "New connection"),
            tip(sbtn(Ico::Script, Tone::Ink, label("SQL"), self.can_new_query().then_some(Msg::NewTab), th::ghost), "New SQL script \u{b7} Ctrl+T"),
            div(),
        ]
        .spacing(4)
        .align_y(Center);
        if let Some(s) = &sess {
            // ClickHouse and Redis have no transactions: Commit / Rollback / Manual would only fail there.
            if self.dialect(s) != Dialect::ClickHouse && self.caps(s).transactions {
                t = t
                    .push(tip(sbtn(Ico::Check, Tone::Ok, label("Commit"), pending.then(|| Msg::Commit(s.clone())), th::ghost), "Commit the open transaction"))
                    .push(tip(sbtn(Ico::Undo, Tone::Warn, label("Rollback"), pending.then(|| Msg::Rollback(s.clone())), th::ghost), "Roll back the open transaction"))
                    .push(tip(
                        segmented(&[(false, "Auto"), (true, "Manual")], manual, {
                            let s = s.clone();
                            move |m| Msg::TxMode(s.clone(), m)
                        }),
                        "Auto: every statement commits. Manual: statements stay in a transaction until Commit or Rollback",
                    ));
                if pending {
                    t = t.push(text("Transaction open").size(11.5).style(th::t_warn));
                }
                t = t.push(div());
            }
            t = t
                .push(container(Space::new()).width(7).height(7).style(th::dot(true)))
                .push(one_line(text(s.clone()).size(12).style(th::t_dim), if narrow { 120.0 } else { 200.0 }))
                .push(small(Ico::Refresh, "Refresh the schema", Msg::RefreshConn(s.clone()), false))
                .push(small(Ico::Er, "ER diagram", Msg::ShowEr(s.clone()), false))
                .push(small(Ico::Unplug, "Disconnect", Msg::Disconnect(s.clone()), true));
        } else {
            t = t.push(text("Not connected").size(12).style(th::t_faint));
        }
        t = t
            .push(Space::new().width(Fill))
            .push(small(Ico::Plugins, "Drivers & plugins", Msg::ShowPlugins, self.plugins.open))
            .push(small(Ico::Sliders, "Settings", Msg::ShowSettings, false));
        column![container(t).height(36).padding([0, 10]).width(Fill).align_y(Center).style(th::chrome), th::hline()].into()
    }

    /// Status bar (24px): connection state on the left, cursor / row info on the right.
    pub(crate) fn statusbar(&self) -> El<'_> {
        let t = self.active_tab();
        let sess = if self.home { None } else { t.session.as_deref() };
        let mut left = row![].spacing(8).align_y(Center);
        if let Some(s) = sess {
            left = left.push(container(Space::new()).width(7).height(7).style(th::dot(true))).push(text(s).size(11.5).style(th::t_dim));
            if let Some(c) = self.saved_of(s) {
                let name = datrix_core::KNOWN_DRIVERS.iter().find(|k| k.id == c.driver).map(|k| k.name.to_string()).unwrap_or_else(|| c.driver.clone());
                left = left.push(text(name).size(11.5).style(th::t_faint));
            }
        }
        let ready = self.status == "Ready";
        left = left.push(text(&self.status).size(11.5).style(if ready { th::t_ok } else { th::t_dim }));
        let right: El = if self.home || self.plugins.open || self.er.is_some() {
            Space::new().into()
        } else if t.show_sql {
            let c = t.editor.cursor().position;
            text(format!("Ln {}, Col {}", c.line + 1, c.column + 1)).size(11.5).style(th::t_dim).into()
        } else if let Some(Ok(rs)) = &t.result {
            let rows = text(format!("{} rows", rs.rows.len())).size(11.5).style(th::t_dim);
            match sel_info(t, rs) {
                Some(info) => row![text(info).size(11.5).style(th::t_accent), Space::new().width(16), rows].into(),
                None => rows.into(),
            }
        } else {
            Space::new().into()
        };
        column![th::hline(), container(row![left, Space::new().width(Fill), right].align_y(Center)).height(th::STATUS_H - 1.0).padding([0, 12]).width(Fill).style(th::chrome)].into()
    }

    pub(crate) fn sidebar(&self) -> El<'_> {
        let active_sess = self.active_tab().session.as_deref();
        let head = container(
            row![
                section("Connections"),
                Space::new().width(Fill),
                small(Ico::FolderPlus, "New folder", Msg::NewFolder(String::new()), false),
                small(Ico::Plus, "New connection", Msg::NewConn, false),
                small(Ico::More, "More", Msg::MenuOpen(Target::Blank), false),
            ]
            .spacing(2)
            .align_y(Center),
        )
        .height(32)
        .width(Fill)
        .padding(Padding { top: 0.0, right: 8.0, bottom: 0.0, left: 14.0 });
        let filter = container(input("Filter connections", &self.filter).on_input(Msg::Filter)).padding(Padding { top: 0.0, right: 8.0, bottom: 8.0, left: 8.0 });

        let mut col = Column::new().spacing(0);
        if self.saved.is_empty() && self.layout.folders.is_empty() {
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
        if let Some(e) = &self.folder_edit {
            col = col.push(
                container(
                    row![
                        input(if e.target.is_some() { "New folder name" } else { "Folder name" }, &e.name).id(FOLDER_INPUT).on_input(Msg::FolderName).on_submit(Msg::FolderOk),
                        btn("Save", Some(Msg::FolderOk), th::primary),
                        btn("Cancel", Some(Msg::FolderCancel), th::ghost),
                    ]
                    .spacing(4)
                    .align_y(Center),
                )
                .padding([0, 8]),
            );
        }
        if self.filter.trim().is_empty() {
            col = self.tree(col, "", 0, active_sess);
        } else {
            // A filter flattens the tree: every matching connection and the matching tables of live ones.
            let needle = self.filter.trim().to_lowercase();
            for c in self.saved.iter().filter(|c| c.name.to_lowercase().contains(&needle) || self.session(&c.name).is_some_and(|s| tree::user_tables(&s.tables, &s.objects).any(|t| t.name.to_lowercase().contains(&needle)))) {
                col = self.conn_row(col, c, 0, active_sess);
            }
        }

        // Dropping on empty space in the list (no row under the cursor) moves the item to the top
        // level, so the whole list lights up while that is the target.
        let root_on = self.drag.as_ref().is_some_and(|d| d.live) && self.hover.is_none() && self.over_list();
        let list = container(mouse_area(scrollable(col).style(th::scroll).width(Fill).height(Fill)).on_right_press(Msg::MenuOpen(Target::Blank)))
            .width(Fill)
            .height(Fill)
            .style(th::row_bg(false, false, root_on));
        let nav = |ico: Ico, label: &'static str, m: Msg, on: bool| {
            button(row![icon(ico, 14.0, if on { Tone::Ink } else { Tone::Dim }), text(label).size(12)].spacing(6).align_y(Center)).on_press(m).padding([4, 8]).style(th::nav_btn(on))
        };
        let foot = container(
            row![
                nav(Ico::Plugins, "Drivers", Msg::ShowPlugins, self.plugins.open),
                nav(Ico::Sliders, "Settings", Msg::ShowSettings, self.settings),
                Space::new().width(Fill),
                small(if self.dark { Ico::Sun } else { Ico::Moon }, "Switch theme", Msg::ToggleTheme, false),
            ]
            .spacing(2)
            .align_y(Center),
        )
        .height(32)
        .padding([0, 6])
        .align_y(Center);
        let side = container(column![head, filter, list, th::hline(), foot]).width(self.side_w - 4.0).height(Fill).style(th::sidebar);
        // A 4px grab strip with the hairline in its middle; the width stays within SIDEBAR_MIN..SIDEBAR_MAX.
        let handle = mouse_area(container(th::vline()).width(4).height(Fill).center_x(4)).on_press(Msg::SideStart).interaction(iced::mouse::Interaction::ResizingHorizontally);
        row![side, handle].into()
    }

    /// The highlighted row: the one an open menu belongs to, else the one under the mouse.
    fn lit_row(&self) -> Option<&str> {
        self.menu.as_ref().map_or(self.hover.as_deref(), |m| m.row.as_deref())
    }

    /// One row of the tree wired for hover, click, right-click and drag.
    fn rowbox<'a>(&'a self, key: String, target: Target, body: El<'a>, active: bool, droppable: bool) -> El<'a> {
        let live = self.drag.as_ref().is_some_and(|d| d.live);
        let over = self.lit_row();
        let hot = over == Some(key.as_str()) && !live;
        let drop = live && droppable && over == Some(key.as_str());
        mouse_area(tree_row(body, active, hot, drop))
            .on_press(Msg::RowDown(key.clone()))
            .on_right_press(Msg::MenuOpen(target))
            .on_enter(Msg::Hover(key.clone()))
            .on_exit(Msg::HoverOff(key))
            .interaction(if live { iced::mouse::Interaction::Grabbing } else { iced::mouse::Interaction::Pointer })
            .into()
    }

    /// A connection row and, when it is live and unfolded, its schema tree.
    fn conn_row<'a>(&'a self, mut col: Column<'a, Msg>, c: &'a ConnectionConfig, depth: u8, active_sess: Option<&str>) -> Column<'a, Msg> {
        let connected = self.session(&c.name);
        let is_active = active_sess == Some(c.name.as_str());
        let shut = self.shut_conns.contains(&c.name);
        let body = trow(
            8.0 + f32::from(depth) * 14.0,
            connected.is_some().then_some(!shut),
            monogram(&self.pick(c), connected.is_some()), // a catalog JDBC or ODBC connection shows its database's logo
            text(c.name.clone()).size(12.5).style(if connected.is_some() { th::t_ink } else { th::t_dim }).wrapping(text::Wrapping::None).into(),
            if self.connecting.contains(&c.name) { Some(spinner(12.0, self.spin).into()) } else { connected.map(|s| meta(tree::summary(&s.tables, &s.objects, self.show_system).0.to_string())) },
        );
        col = col.push(self.rowbox(format!("c:{}", c.name), Target::Conn(c.name.clone()), body, is_active, false));
        if let Some(s) = connected.filter(|_| !shut) {
            col = self.session_rows(col, s, &c.name, depth, false);
        }
        col
    }

    /// One folder level: subfolders first (collapsible), then the connections placed in it.
    /// Rows are drag sources; folders are drop targets. Everything else lives in the right-click menu.
    fn tree<'a>(&'a self, mut col: Column<'a, Msg>, folder: &str, depth: u8, active_sess: Option<&str>) -> Column<'a, Msg> {
        for sub in self.layout.children(folder) {
            let name = sub.rsplit('/').next().unwrap_or(sub).to_string();
            let shut = self.collapsed.contains(sub);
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
        for c in self.saved.iter().filter(|c| self.layout.folder_of(&c.name) == folder) {
            col = self.conn_row(col, c, depth, active_sess);
        }
        col
    }

    /// Rows of one session's tree. `base` is the saved connection's name, `extra` indents a tree
    /// nested under a database row, and `body` leaves out the Databases list.
    fn session_rows<'a>(&'a self, mut col: Column<'a, Msg>, s: &'a Session, base: &str, extra: u8, body: bool) -> Column<'a, Msg> {
        let live = self.drag.as_ref().is_some_and(|d| d.live);
        let over = self.lit_row();
        let needle = self.filter.trim().to_lowercase();
        let ind = |d: u8| 8.0 + f32::from(d + extra + 1) * 14.0;
        let click_menu = |m: Msg, key: String, b: El<'a>, active: bool, menu: Target| -> El<'a> {
            let hot = over == Some(key.as_str()) && !live;
            mouse_area(tree_row(b, active, hot, false))
                .on_press(m)
                .on_right_press(Msg::MenuOpen(menu))
                .on_enter(Msg::Hover(key.clone()))
                .on_exit(Msg::HoverOff(key))
                .interaction(iced::mouse::Interaction::Pointer)
                .into()
        };
        // Table sizes the driver reported (kind "tablesize"), drawn as a bar relative to the biggest table.
        let sizes: std::collections::HashMap<&str, u64> =
            s.objects.iter().filter(|o| o.kind == "tablesize").filter_map(|o| Some((o.name.as_str(), o.detail.parse::<u64>().ok()?))).collect();
        let biggest = sizes.values().copied().max().unwrap_or(0).max(1);
        for r in tree::rows(&s.tables, &s.objects, &s.nodes, !body, self.show_system) {
            // A key row is an object row shown under its own label (its name inside its `:` folder).
            let (r, key_label) = match r {
                tree::Row::Key { idx, depth, label } => (tree::Row::Item { idx, depth }, Some(label)),
                r => (r, None),
            };
            let (t, d) = match r {
                tree::Row::Key { .. } => continue, // turned into an Item above
                tree::Row::Table { idx, depth } => (&s.tables[idx], depth),
                tree::Row::Group { key, kind, label, count, depth, open } => {
                    let ico = match kind {
                        tree::Kind::Schema => Ico::Layers,
                        tree::Kind::Database => Ico::Database,
                        tree::Kind::Table => Ico::Table,
                        tree::Kind::View | tree::Kind::Matview => Ico::Eye,
                        tree::Kind::Sequence | tree::Kind::DataType => Ico::Hash,
                        tree::Kind::Synonym => Ico::Layers,
                        tree::Kind::ForeignTable | tree::Kind::ExternalTable | tree::Kind::Dictionary => Ico::Table,
                        tree::Kind::Aggregate | tree::Kind::Package => Ico::Func,
                        tree::Kind::DbTrigger => Ico::Zap,
                        tree::Kind::Login => Ico::Users,
                        tree::Kind::Security => Ico::Shield,
                        tree::Kind::Function => Ico::Func,
                        tree::Kind::Procedure | tree::Kind::Event => Ico::Script,
                        tree::Kind::Index => Ico::Index,
                        tree::Kind::Trigger => Ico::Zap,
                        tree::Kind::Role | tree::Kind::User => Ico::Users,
                        tree::Kind::Extension => Ico::Plug,
                        tree::Kind::EventTrigger => Ico::Zap,
                        tree::Kind::Publication => Ico::Upload,
                        tree::Kind::Subscription => Ico::Download,
                        tree::Kind::Storage => Ico::Drive,
                        tree::Kind::Job => Ico::Clock,
                        tree::Kind::Key => Ico::Key,
                        tree::Kind::DocIndex => Ico::Layers,
                        tree::Kind::Admin => Ico::Shield,
                        tree::Kind::SysInfo => Ico::Info,
                        tree::Kind::Sys => Ico::Folder,
                    };
                    let is_schema = kind == tree::Kind::Schema && count == 0; // a schema node, not the "Schemas" heading
                    let b = trow(
                        ind(depth),
                        Some(open),
                        icon(ico, 14.0, Tone::Dim).into(),
                        text(label.clone()).size(12.5).font(if is_schema { th::medium() } else { th::ui() }).style(if is_schema { th::t_ink } else { th::t_dim }).wrapping(text::Wrapping::None).into(),
                        (count > 0).then(|| meta(count.to_string())),
                    );
                    let menu = match tree::key_prefix(&key) {
                        Some(p) => Target::KeyGroup(s.name.clone(), p.to_string(), count),
                        None if is_schema => Target::Schema(s.name.clone(), label),
                        None => Target::Group(s.name.clone(), kind, tree::group_schema(&key).to_string()),
                    };
                    col = col.push(click_menu(Msg::ToggleNode(s.name.clone(), key.clone()), format!("g:{}/{key}", s.name), b, false, menu));
                    continue;
                }
                tree::Row::Item { idx, depth } if s.objects[idx].kind == "database" => {
                    let o = &s.objects[idx];
                    let cur = o.detail.contains("current");
                    let derived = format!("{base} / {}", o.name);
                    let nested = if cur { Some(s) } else { self.session(&derived) };
                    let unfolded = if cur { s.nodes.contains(&format!("d:{}", o.name)) } else { nested.is_some() && !self.shut_conns.contains(&derived) };
                    let key = format!("o:{}/{idx}", s.name);
                    let b = trow(
                        ind(depth),
                        Some(unfolded),
                        icon(Ico::Database, 14.0, if nested.is_some() { Tone::Ink } else { Tone::Dim }).into(),
                        text(o.name.clone()).size(12.5).font(if cur { th::medium() } else { th::ui() }).wrapping(text::Wrapping::None).into(),
                        Some(if self.connecting.contains(&derived) { spinner(12.0, self.spin).into() } else { meta(o.detail.clone()) }),
                    );
                    col = col.push(click_menu(Msg::OpenObject(s.name.clone(), idx), key, b, false, Target::Object(s.name.clone(), o.clone())));
                    if unfolded && let Some(n) = nested {
                        // Schemas, sequences, roles... of that database, under its row.
                        col = self.session_rows(col, n, base, extra + 2, true);
                    }
                    continue;
                }
                tree::Row::Item { idx, depth } => {
                    let o = &s.objects[idx];
                    let key = format!("o:{}/{idx}", s.name);
                    let ico = match o.kind.as_str() {
                        "database" => Ico::Database,
                        "matview" => Ico::Eye,
                        "sequence" | "datatype" => Ico::Hash,
                        "function" => Ico::Func,
                        "procedure" | "event" => Ico::Script,
                        "index" => Ico::Index,
                        "trigger" => Ico::Zap,
                        "role" | "user" | "login" => Ico::Users,
                        "foreigntable" | "externaltable" | "dictionary" => Ico::Table,
                        "aggregate" | "package" => Ico::Func,
                        "dbtrigger" => Ico::Zap,
                        "extension" => Ico::Plug,
                        "eventtrigger" => Ico::Zap,
                        "publication" => Ico::Upload,
                        "subscription" => Ico::Download,
                        "tablespace" => Ico::Drive,
                        "job" => Ico::Clock,
                        "key" => Ico::Key,
                        "docindex" => Ico::Layers,
                        "keypage" => Ico::More,
                        "sys" => Ico::Hash,
                        "tool" => match o.name.as_str() {
                            n if n.contains("Lock") => Ico::Lock,
                            n if n.contains("Session") || n.contains("Process") => Ico::Activity,
                            _ => Ico::Sliders,
                        },
                        _ => Ico::Layers,
                    };
                    let name = key_label.unwrap_or_else(|| o.name.clone());
                    // The name comes first, as for tables: the detail drops its leading parts ("string · 42m" ->
                    // "42m"), then goes, when it would not fit beside the name.
                    let avail = self.side_w - ind(depth) - 80.0;
                    let fits = |d: &str| (name.chars().count() as f32 * 6.8) + (d.chars().count() as f32 * 6.0) <= avail;
                    let tail = o.detail.rsplit(" \u{b7} ").next().unwrap_or_default();
                    let detail = if fits(&o.detail) { o.detail.clone() } else if fits(tail) { tail.to_string() } else { String::new() };
                    let b = trow(
                        ind(depth),
                        None,
                        icon(ico, 14.0, Tone::Dim).into(),
                        text(name).size(12.5).wrapping(text::Wrapping::None).into(),
                        (!detail.is_empty()).then(|| meta(detail)),
                    );
                    let active = self.picked.as_deref() == Some(key.as_str());
                    let menu = if o.kind == "key" { Target::Key(s.name.clone(), o.name.clone()) } else { Target::Object(s.name.clone(), o.clone()) };
                    col = col.push(click_menu(Msg::OpenObject(s.name.clone(), idx), key, b, active, menu));
                    continue;
                }
            };
            if !needle.is_empty() && !t.name.to_lowercase().contains(&needle) {
                continue;
            }
            let open = s.open.contains(&t.name);
            let key = format!("t:{}/{}", s.name, t.name);
            let hot = over == Some(key.as_str()) && !live;
            let b = trow(
                ind(d),
                Some(open),
                icon(if t.is_view { Ico::Eye } else { Ico::Table }, 14.0, Tone::Dim).into(),
                // Inside a schema folder the schema is already the parent: show just the table, like DBeaver.
                text(if tree::has_tree(&s.objects) { t.name.split_once('.').map_or(t.name.clone(), |(_, n)| n.to_string()) } else { t.name.clone() }).size(12.5).wrapping(text::Wrapping::None).into(),
                sizes.get(t.name.as_str()).and_then(|&n| {
                    // The name comes first: the bar (and then its number) only appear when they fit beside it.
                    let label_px = tab_label_len(&t.name, tree::has_tree(&s.objects)) as f32 * 6.8;
                    let avail = self.side_w - ind(d) - 80.0;
                    if label_px + 65.0 <= avail {
                        Some(size_bar(n, biggest, true))
                    } else if label_px + 30.0 <= avail {
                        Some(size_bar(n, biggest, false))
                    } else {
                        None
                    }
                }),
            );
            col = col.push(
                mouse_area(tree_row(b, self.picked.as_deref() == Some(key.as_str()), hot, false))
                    .on_press(Msg::ClickTable(s.name.clone(), t.name.clone()))
                    // The two presses toggle the column list twice (no net change); the double click opens the data.
                    .on_double_click(Msg::OpenTable(s.name.clone(), t.name.clone()))
                    .on_right_press(Msg::MenuOpen(Target::Table(s.name.clone(), t.name.clone())))
                    .on_enter(Msg::Hover(key.clone()))
                    .on_exit(Msg::HoverOff(key))
                    .interaction(iced::mouse::Interaction::Pointer),
            );
            if open {
                for ci in s.cols.get(&t.name).into_iter().flatten() {
                    let lead: El = if ci.primary_key { icon(Ico::Key, 12.0, Tone::Warn).into() } else { Space::new().width(12).into() };
                    let key = format!("k:{}/{}/{}", s.name, t.name, ci.name);
                    let hot = over == Some(key.as_str()) && !live;
                    let b = row![
                        Space::new().width(ind(d) + 16.0),
                        lead,
                        text(ci.name.clone()).size(12).style(if ci.primary_key { th::t_ink } else { th::t_dim }).wrapping(text::Wrapping::None),
                        Space::new().width(Fill),
                        text(ci.data_type.clone()).size(10.5).font(th::mono()).style(th::t_faint).wrapping(text::Wrapping::None),
                        Space::new().width(4),
                    ]
                    .spacing(6)
                    .align_y(Center);
                    col = col.push(
                        mouse_area(tree_row(b.into(), false, hot, false))
                            .on_right_press(Msg::MenuOpen(Target::TreeColumn(s.name.clone(), t.name.clone(), ci.name.clone())))
                            .on_enter(Msg::Hover(key.clone()))
                            .on_exit(Msg::HoverOff(key)),
                    );
                }
            }
        }

        col
    }

    /// Wizard step 1: choose the kind of database. Nothing is downloaded here.
    /// The step-1 tiles after the search box and kind filter: (id, name, installed, status line).
    pub(crate) fn pick_shown(&self, f: &Form) -> Vec<(String, String, bool, String)> {
        let catalog = self.plugins.catalog.as_ref().and_then(|c| c.as_ref().ok());
        // (id, name, installed, status line): one tile per database; its drivers are chosen on the next step.
        let mut opts: Vec<(String, String, bool, String)> = providers::PROVIDERS
            .iter()
            .map(|p| {
                let ready = providers::visible(p, "").any(|v| !self.pick_missing(v.pick));
                let status = if ready { "Ready".to_string() } else { providers::visible(p, "").map(|v| v.label).collect::<Vec<_>>().join(" \u{b7} ") };
                (p.id.to_string(), p.name.to_string(), ready, status)
            })
            .collect();
        // Anything else installed or in the catalog (a plugin or JDBC driver this build does not know by name).
        for id in self.registry.ids() {
            if providers::provider_of(id).is_none()
                && let Some(d) = self.registry.get(id)
            {
                opts.push((id.to_string(), d.display_name().to_string(), true, "Ready".into()));
            }
        }
        for e in catalog.into_iter().flat_map(|c| &c.plugins) {
            if providers::provider_of(&e.id).is_none() && !opts.iter().any(|o| o.0 == e.id) {
                opts.push((e.id.clone(), e.name.clone(), false, "Downloads on first use".into()));
            }
        }
        let listed: Vec<&plugins::JdbcDef> = catalog.map(|c| c.jdbc.iter().collect()).unwrap_or_default();
        for d in listed.iter().copied().chain(self.plugins.jdbc.iter().filter(|i| !listed.iter().any(|d| d.id == i.id))) {
            let pick = format!("jdbc:{}", d.id);
            if providers::provider_of(&pick).is_none() {
                let ready = !self.pick_missing(&pick);
                opts.push((pick, d.name.clone(), ready, if ready { "Ready".into() } else { format!("JDBC \u{b7} {}", mb(d.size())) }));
            }
        }
        let needle = f.ui.search.trim().to_lowercase();
        opts.retain(|o| (needle.is_empty() || o.1.to_lowercase().contains(&needle)) && (f.ui.kind == DriverKind::All || driver_kind(&o.0) == f.ui.kind));
        opts
    }

    fn pick_view<'a>(&'a self, f: &'a Form) -> El<'a> {
        let shown = self.pick_shown(f);

        let tile = |o: &(String, String, bool, String)| -> El<'a> {
            let on = f.ui.sel.as_deref() == Some(o.0.as_str());
            let big: El = match logo(&o.0, 20.0) {
                Some(l) => container(l).center(32).style(th::mono_tile).into(),
                None => container(text(letters(&o.0)).size(11).font(th::mono_bold())).center(32).style(th::mono_tile).into(),
            };
            let status = text(o.3.clone()).size(11).style(if o.2 { th::t_ok } else { th::t_faint }).wrapping(text::Wrapping::None);
            button(
                container(
                    row![big, column![container(text(o.1.clone()).size(12.5).font(th::medium()).wrapping(text::Wrapping::None)).width(Fill).clip(true), status].spacing(2).width(Fill)]
                        .spacing(10)
                        .align_y(Center),
                )
                .center_y(Fill),
            )
            .on_press(Msg::SelectDriver(o.0.clone()))
            .padding([0, 10])
            .height(58)
            .width(Fill)
            .style(th::choice(on))
            .into()
        };
        let mut grid = Column::new().spacing(8);
        for chunk in shown.chunks(3) {
            let mut r = iced::widget::Row::new().spacing(8);
            for o in chunk {
                r = r.push(tile(o));
            }
            for _ in chunk.len()..3 {
                r = r.push(Space::new().width(Fill));
            }
            grid = grid.push(r);
        }
        if shown.is_empty() {
            grid = grid.push(text("No driver matches.").size(12.5).style(th::t_faint));
        }
        let filters = segmented(
            &[(DriverKind::All, "All"), (DriverKind::Relational, "Relational"), (DriverKind::Analytics, "Analytics"), (DriverKind::Generic, "Generic")],
            f.ui.kind,
            Msg::DriverKind,
        );
        let body = column![
            row![
                dinput("Search drivers", &f.ui.search).id(DRIVER_SEARCH).on_input(Msg::DriverSearch).on_submit(Msg::ContinueDriver).width(Fill),
                filters,
            ]
            .spacing(10)
            .align_y(Center),
            grid,
        ]
        .spacing(14);
        let foot = row![
            text("Not listed? Use ODBC, or point Datrix at a JDBC jar.").size(11.5).style(th::t_faint),
            Space::new().width(Fill),
            dbtn("Cancel", Some(Msg::FormCancel), th::subtle),
            // With nothing picked, Continue (and Enter in the search box) takes the first match.
            dbtn("Continue", (!shown.is_empty()).then_some(Msg::ContinueDriver), th::primary),
        ]
        .spacing(8)
        .align_y(Center);
        dialog(dlg_title("New connection", "Step 1 \u{b7} Choose a database", Msg::FormCancel), None, body, foot, 720.0, self.win.height, 52.0)
    }

    pub(crate) fn form_view<'a>(&'a self, f: &'a Form) -> El<'a> {
        match f.step {
            Step::Pick => return self.pick_view(f),
            Step::Driver => return self.driver_view(f),
            Step::Fields => {}
        }
        let preset = jdbc_preset(&f.driver, &f.values);
        let cur_pick = providers::pick_of(&f.driver, &f.values);
        let provider = providers::provider_of(&cur_pick);
        let driver_name = provider
            .map(|p| p.name.to_string())
            .or_else(|| preset.and_then(|p| self.jdbc_def(p)).map(|d| d.name.clone()))
            .or_else(|| datrix_core::KNOWN_DRIVERS.iter().find(|k| k.id == f.driver).map(|k| k.name.to_string()))
            .or_else(|| self.registry.get(&f.driver).map(|d| d.display_name().to_string()))
            .or_else(|| {
                let cat = self.plugins.catalog.as_ref()?.as_ref().ok()?;
                cat.plugins.iter().find(|e| e.id == f.driver).map(|e| e.name.clone())
            })
            .unwrap_or_else(|| f.driver.clone());
        let installed = !self.driver_missing(&f.driver, &f.values);
        let folders: Vec<FolderOpt> = std::iter::once(String::new()).chain(self.layout.folders.iter().cloned()).map(FolderOpt).collect();
        let specs = self.fields_for(&f.driver, &f.values);
        // Overrides of a catalog JDBC driver live under Advanced, not in the main list.
        let adv_text = |k: &str| preset.is_some() && matches!(k, "url" | "driver_class" | "jars" | "java");
        let has = |k: &str| specs.iter().any(|s| s.key == k);
        let server = has("host") && has("port");
        let is_toggle = |s: &datrix_core::FieldSpec| s.kind == FieldKind::Toggle || s.key == "tls";
        let toggles: Vec<&datrix_core::FieldSpec> = specs.iter().filter(|s| is_toggle(s)).collect();
        let tls_on = toggles.iter().any(|s| f.values.get(s.key).map_or(s.default == "on", |v| v == "on"));
        let has_adv = specs.iter().any(|s| adv_text(s.key));

        // Header and tabs.
        let mut head = row![].spacing(10).align_y(Center);
        if f.original.is_none() {
            head = head.push(small(Ico::Left, "Back", Msg::FormBack, false));
        }
        head = head
            .push(monogram(provider.map_or(f.driver.as_str(), |p| p.id), false))
            .push(text(format!("{driver_name} connection")).size(13).font(th::semibold()))
            .push(text(if f.original.is_some() { "Editing" } else if providers::provider_of(&cur_pick).is_some() { "Step 3 of 3" } else { "Step 2 of 2" }).size(11.5).style(th::t_faint))
            .push(Space::new().width(Fill))
            .push(small(Ico::Close, "Close \u{b7} Esc", Msg::FormCancel, false));
        let tab = |t: FormTab, name: &'static str, badge: Option<&'static str>| -> El<'a> {
            let on = f.ui.tab == t;
            let mut r = row![text(name).size(12.5)].spacing(6).align_y(Center);
            if let Some(b) = badge {
                r = r.push(container(text(b).size(10).font(th::semibold())).padding([1, 5]).style(th::chip(th::ok)));
            }
            let inner = container(button(container(r).height(30).align_y(Center)).on_press(Msg::FormTab(t)).padding([0, 12]).style(th::utab(on))).style(th::dialog_surface);
            container(inner).padding(Padding { top: 0.0, right: 0.0, bottom: 2.0, left: 0.0 }).style(th::accent_band(on)).into()
        };
        let mut tabs = row![tab(FormTab::General, "General", None)].align_y(Center);
        if server {
            tabs = tabs.push(tab(FormTab::Ssh, "SSH tunnel", f.ssh_on.then_some("on")));
        }
        if !toggles.is_empty() {
            tabs = tabs.push(tab(FormTab::Tls, "TLS", tls_on.then_some("on")));
        }
        if has_adv {
            tabs = tabs.push(tab(FormTab::Advanced, "Advanced", None));
        }
        let cur = match f.ui.tab {
            FormTab::Ssh if server => FormTab::Ssh,
            FormTab::Tls if !toggles.is_empty() => FormTab::Tls,
            FormTab::Advanced if has_adv => FormTab::Advanced,
            _ => FormTab::General,
        };

        // Fields: 96px right-aligned labels, 28px inputs.
        let frow = |name: &str, field: El<'a>| -> El<'a> {
            row![container(text(name.to_string()).size(12).style(th::t_dim)).width(96).align_x(iced::alignment::Horizontal::Right), field].spacing(14).align_y(Center).into()
        };
        let text_input_for = |key: &'static str, kind: FieldKind, secure: bool| -> El<'a> {
            let val = f.values.get(key).cloned().unwrap_or_default();
            let inp = dinput("", &val).secure(secure).on_input(move |v| Msg::FormField(key.to_string(), v)).width(Fill);
            if kind == FieldKind::File { row![inp, dbtn("Browse", Some(Msg::Browse(key.to_string())), th::subtle)].spacing(6).into() } else { inp.into() }
        };
        let label_of = |key: &str| specs.iter().find(|s| s.key == key).map(|s| s.label).unwrap_or_default();
        let mut col = Column::new().spacing(10);
        match cur {
            FormTab::General => {
                col = col.push(frow("Name", dinput("e.g. Production DB", &f.name).id(CONN_NAME).on_input(Msg::FormName).width(Fill).into()));
                col = col.push(frow("Folder", pick(folders, FolderOpt(f.folder.clone()), Msg::FormFolder)));
                col = col.push(th::hline());
                if let Some(p) = provider.filter(|p| p.id != "sqlite" && f.original.is_some()) {
                    let vars: Vec<&providers::Variant> = providers::visible(p, &cur_pick).collect();
                    let cur = vars.iter().position(|v| v.pick == cur_pick).unwrap_or(0);
                    let rec = vars.len() > 1 && vars[cur].pick == providers::default_pick(p.id);
                    let note = format!("{}{} \u{b7} {}", if rec { "Recommended \u{b7} " } else { "" }, vars[cur].note, if installed { "installed" } else { "not installed" });
                    let note = text(note).size(11.5).style(if installed { th::t_ok } else { th::t_faint }).wrapping(text::Wrapping::None);
                    let picks: Vec<&'static str> = vars.iter().map(|v| v.pick).collect();
                    let choice: El = if picks.len() > 1 {
                        let items: Vec<(usize, &'static str)> = vars.iter().enumerate().map(|(i, v)| (i, v.label)).collect();
                        segmented(&items, cur, move |i| Msg::SetVariant(picks[i].to_string()))
                    } else {
                        text(vars[0].label).size(12.5).into()
                    };
                    col = col.push(frow("Driver", row![choice, note].spacing(10).align_y(Center).into()));
                }
                if preset.is_some() {
                    let p = &self.plugins;
                    let hint: El = if p.system_java || p.java.is_some() {
                        text("Runs through Java (found on this computer).").size(11.5).style(th::t_faint).into()
                    } else if p.busy.is_some() {
                        text("Installing the Java runtime...").size(11.5).style(th::t_dim).into()
                    } else {
                        let m = self.java_needed().map_or(Msg::ShowPlugins, |j| Msg::InstallJava(Box::new(j)));
                        row![text("Needs Java 11 or newer, and none was found.").size(11.5).style(th::t_dim), btn("Install Java", Some(m), th::subtle)].spacing(8).align_y(Center).into()
                    };
                    col = col.push(frow("", hint));
                }
                if server {
                    let port = f.values.get("port").cloned().unwrap_or_default();
                    let host = f.values.get("host").cloned().unwrap_or_default();
                    col = col.push(frow(
                        label_of("host"),
                        row![
                            dinput("", &host).on_input(|v| Msg::FormField("host".into(), v)).width(Fill),
                            container(dinput("", &port).font(th::mono()).on_input(|v| Msg::FormField("port".into(), v))).width(80),
                        ]
                        .spacing(8)
                        .into(),
                    ));
                }
                for spec in specs.iter().filter(|s| !is_toggle(s) && !adv_text(s.key) && !(server && (s.key == "host" || s.key == "port"))) {
                    let secure = spec.kind == FieldKind::Password;
                    let field = text_input_for(spec.key, spec.kind, secure);
                    let field: El = if secure {
                        let hint = match (&f.pw_note, f.clear_pw) {
                            (Some(n), _) => n.clone(),
                            (None, true) => "Password will be removed on Save".to_string(),
                            // Only a saved connection has a password to keep.
                            _ if f.original.is_some() => "Stored in the system keychain; blank keeps it".to_string(),
                            _ => "Stored in the system keychain".to_string(),
                        };
                        let mut r = row![field, text(hint).size(11.5).style(th::t_faint)].spacing(10).align_y(Center);
                        if f.original.is_some() && !f.clear_pw {
                            r = r.push(dbtn("Clear password", Some(Msg::FormClearPw), th::subtle));
                        }
                        r.into()
                    } else {
                        field
                    };
                    col = col.push(frow(spec.label, field));
                }
                if server {
                    let g = |k: &str| f.values.get(k).cloned().unwrap_or_default();
                    let scheme = match f.driver.as_str() {
                        "postgres" => "postgresql",
                        d => d,
                    };
                    let user = g("user");
                    // A JDBC connection connects to its real JDBC URL: the Advanced override, else the driver's template.
                    let url = if f.driver == "jdbc" {
                        let preset = jdbc_preset(&f.driver, &f.values).and_then(|p| self.jdbc_def(p).map(|d| (p, d)));
                        Some(g("url").trim().to_string()).filter(|u| !u.is_empty()).or_else(|| {
                            let (id, d) = preset?;
                            let base = plugins::jdbc::expand_url(&d.url_template, g("host").trim(), g("port").trim(), g("database").trim()).ok()?;
                            let tls = if g("tls") == "off" { plugins::jdbc::tls_off_suffix(id) } else { plugins::jdbc::tls_on_suffix(id) };
                            Some(base + tls.unwrap_or_default())
                        })
                    } else {
                        Some(format!("{scheme}://{}{}:{}/{}", if user.is_empty() { String::new() } else { format!("{user}@") }, g("host"), g("port"), g("database")))
                    };
                    if let Some(url) = url {
                        col = col.push(frow("URL", text(url).size(11.5).font(th::mono()).style(th::t_faint).wrapping(text::Wrapping::None).into()));
                    }
                }
            }
            FormTab::Ssh => {
                col = col.push(frow(
                    "Tunnel",
                    row![switch(f.ssh_on, Msg::FormSsh(!f.ssh_on)), text("Connect through an SSH tunnel").size(12.5)].spacing(10).align_y(Center).into(),
                ));
                if f.ssh_on {
                    col = col
                        .push(frow("SSH host", row![text_input_for("ssh_host", FieldKind::Text, false), container(text_input_for("ssh_port", FieldKind::Number, false)).width(80)].spacing(8).into()))
                        .push(frow("SSH user", text_input_for("ssh_user", FieldKind::Text, false)))
                        .push(frow("Key file", text_input_for("ssh_key", FieldKind::File, false)))
                        .push(frow("", text("Uses your system ssh with a key or agent login. Host and port on General are as seen from the SSH server. The tunnel ends at 127.0.0.1, so switch TLS off if the last hop is private.").size(11.5).style(th::t_faint).into()));
                } else {
                    col = col.push(frow("", text("Uses your system ssh with a key or agent login.").size(11.5).style(th::t_faint).into()));
                }
            }
            FormTab::Tls => {
                for s in &toggles {
                    let key = s.key.to_string();
                    let on = f.values.get(s.key).map_or(s.default == "on", |v| v == "on");
                    col = col.push(frow(
                        "Encryption",
                        row![switch(on, Msg::FormToggle(key, !on)), text(s.label).size(12.5)].spacing(10).align_y(Center).into(),
                    ));
                }
                // A separate certificate switch (Elasticsearch) is the one to turn off for a self-signed certificate.
                let hint = if toggles.iter().any(|s| s.key == "verify") {
                    "Turn off verification for a self-signed certificate (Elasticsearch 8 makes one on first start)."
                } else {
                    "Turn off only for local or private servers that have no TLS."
                };
                col = col.push(frow("", text(hint).size(11.5).style(th::t_faint).into()));
            }
            FormTab::Advanced => {
                for spec in specs.iter().filter(|s| adv_text(s.key)) {
                    col = col.push(frow(spec.label, text_input_for(spec.key, spec.kind, false)));
                }
            }
        }
        // Test result and the install prompt sit under the fields, indented to the field column.
        let indent = |e: El<'a>| -> El<'a> { container(e).padding(Padding { top: 4.0, right: 0.0, bottom: 0.0, left: 110.0 }).into() };
        if !installed {
            col = col.push(indent(self.install_prompt(f)));
        }
        if let Some(n) = &f.note {
            col = col.push(indent(match n {
                Ok(m) => notice(m.as_str(), true),
                Err(m) => notice(m.as_str(), false),
            }));
        }

        let foot = row![
            dbtn(if f.busy { "Testing..." } else { "Test connection" }, (!f.busy).then_some(Msg::FormTest), th::subtle),
            Space::new().width(Fill),
            dbtn("Cancel", Some(Msg::FormCancel), th::subtle),
            if f.original.is_some() { dbtn("Save", Some(Msg::FormSave), th::primary) } else { dbtn("Save and connect", Some(Msg::FormSaveConnect), th::primary) },
        ]
        .spacing(8)
        .align_y(Center);
        dialog(head, Some(tabs.into()), col, foot, 640.0, self.win.height, 52.0)
    }

    /// Wizard step 2: how to reach the chosen database (native, JDBC, ODBC), with install state.
    fn driver_view<'a>(&'a self, f: &'a Form) -> El<'a> {
        let cur_pick = providers::pick_of(&f.driver, &f.values);
        let Some(p) = providers::provider_of(&cur_pick) else { return self.pick_view(f) };
        let installed = !self.pick_missing(&cur_pick);
        let mut cards = Column::new().spacing(8);
        let vars: Vec<&providers::Variant> = providers::visible(p, &cur_pick).collect();
        let rec = providers::default_pick(p.id);
        for v in &vars {
            let on = v.pick == cur_pick;
            let ready = !self.pick_missing(v.pick);
            let mut title = row![text(v.label).size(13).font(th::semibold())].spacing(8).align_y(Center);
            if v.pick == rec && vars.len() > 1 {
                title = title.push(container(text("Recommended").size(10).font(th::semibold())).padding([1, 6]).style(th::chip(th::ok)));
            }
            let status = text(if ready { "Installed" } else { "Not installed" }).size(11.5).style(if ready { th::t_ok } else { th::t_faint });
            let card = row![column![title, text(v.note).size(12).style(th::t_dim)].spacing(3).width(Fill), status].spacing(10).align_y(Center);
            cards = cards.push(
                button(container(card).center_y(Fill))
                    .on_press(Msg::SetVariant(v.pick.to_string()))
                    .padding([0, 14])
                    .height(58)
                    .width(Fill)
                    .style(th::choice(on)),
            );
        }
        let mut body = Column::new().spacing(14).push(cards);
        if !installed {
            body = body.push(self.install_prompt(f));
        }
        let foot = row![
            dbtn("Back", Some(Msg::FormBack), th::subtle),
            Space::new().width(Fill),
            dbtn("Cancel", Some(Msg::FormCancel), th::subtle),
            dbtn("Continue", Some(Msg::ConfirmDriver), th::primary),
        ]
        .spacing(8)
        .align_y(Center);
        dialog(dlg_title(format!("{} \u{b7} Choose a driver", p.name), "Step 2 of 3", Msg::FormCancel), None, body, foot, 640.0, self.win.height, 52.0)
    }

    /// Shown above the buttons when Test or Save found the chosen driver missing.
    fn install_prompt<'a>(&'a self, f: &'a Form) -> El<'a> {
        let p = &self.plugins;
        if let Some(id) = jdbc_preset(&f.driver, &f.values) {
            return self.jdbc_install_prompt(id);
        }
        let mut col = Column::new().spacing(10);
        match &p.catalog {
            None => col = col.push(text("Looking up the driver...").size(13).style(th::t_dim)),
            Some(Err(e)) => {
                col = col.push(notice(format!("Cannot look up drivers: {e}"), false));
                col = col.push(btn("Retry", Some(Msg::RetryCatalog), th::subtle));
            }
            Some(Ok(cat)) => match cat.plugins.iter().find(|e| e.id == f.driver) {
                None => col = col.push(notice(format!("The '{}' driver is not available in the catalog for this platform.", f.driver), false)),
                Some(e) => {
                    let busy = p.busy.as_deref() == Some(&e.id);
                    col = col
                        .push(text(format!("{} is not installed yet", e.name)).size(16).font(th::semibold()))
                        .push(text(format!("{} Version {}.", e.description, e.version)).size(13).style(th::t_dim))
                        .push(
                            text("Downloaded from the signed driver catalog, checked against its pinned hash, and run as a separate process.")
                                .size(12)
                                .style(th::t_faint),
                        )
                        .push(if busy { self.progress_row() } else { btn("Install driver", p.busy.is_none().then(|| Msg::InstallPlugin(e.clone())), th::primary).into() });
                }
            },
        }
        if let Some(Err(m)) = &p.note {
            col = col.push(notice(m.clone(), false));
        }
        col.into()
    }

    /// A download bar with Cancel; empty when nothing is installing.
    fn progress_row(&self) -> El<'_> {
        let Some(p) = &self.plugins.progress else { return Space::new().into() };
        let (done, total) = p.bytes();
        let status = if total > 0 { format!("Downloading {}: {} of {}", p.label(), mb(done), mb(total)) } else { format!("Installing {}: {}", p.label(), mb(done)) };
        let mut col = Column::new().spacing(6);
        if total > 0 {
            col = col.push(iced::widget::progress_bar(0.0..=1.0, (done as f32 / total as f32).min(1.0)).girth(6));
        }
        col.push(row![text(status).size(12).style(th::t_dim), Space::new().width(Fill), btn("Cancel", Some(Msg::CancelInstall), th::subtle)].align_y(Center)).into()
    }

    /// Install prompt for a catalog JDBC driver: its jars, plus the generic JDBC plugin when that is missing too.
    fn jdbc_install_prompt<'a>(&'a self, id: &str) -> El<'a> {
        let p = &self.plugins;
        let mut col = Column::new().spacing(10);
        match &p.catalog {
            None => col = col.push(text("Looking up the driver...").size(13).style(th::t_dim)),
            Some(Err(e)) => {
                col = col.push(notice(format!("Cannot look up drivers: {e}"), false));
                col = col.push(btn("Retry", Some(Msg::RetryCatalog), th::subtle));
            }
            Some(Ok(cat)) => match cat.jdbc.iter().find(|d| d.id == id) {
                None => col = col.push(notice(format!("The '{id}' JDBC driver is not in the catalog."), false)),
                Some(d) => {
                    let plugin = if self.registry.get("jdbc").is_none() { cat.plugins.iter().find(|e| e.id == "jdbc").cloned() } else { None };
                    if self.registry.get("jdbc").is_none() && plugin.is_none() {
                        col = col.push(notice("The generic JDBC plugin is not available in the catalog for this platform.", false));
                    } else {
                        let busy = p.busy.as_deref() == Some(&format!("jdbc:{}", d.id));
                        let host = d.jars.first().and_then(|j| j.url.split('/').nth(2)).unwrap_or("the catalog");
                        let java = self.java_needed();
                        let java_line = match (&java, p.system_java || p.java.is_some()) {
                            (Some(j), _) => format!("No Java found on this computer, so a Java {} runtime ({}) is downloaded too.", j.version.split('.').next().unwrap_or(""), mb(j.size)),
                            (None, true) => format!("Uses the Java already on this computer (Java {}+ required).", d.min_java.max(11)),
                            (None, false) => format!("Needs Java {}+ on this computer.", d.min_java.max(11)),
                        };
                        col = col
                            .push(text(format!("{} is not installed yet", d.name)).size(16).font(th::semibold()))
                            .push(text(format!("{} Version {} · {} download from {host}.", d.description, d.version, mb(d.size() + java.as_ref().map_or(0, |j| j.size)))).size(13).style(th::t_dim))
                            .push(
                                text(format!(
                                    "License: {}. Every file is checked against a hash pinned in the signed catalog. {java_line}",
                                    if d.license.is_empty() { "see the vendor" } else { &d.license },
                                ))
                                .size(12)
                                .style(th::t_faint),
                            );
                        col = if busy {
                            col.push(self.progress_row())
                        } else {
                            col.push(btn("Install driver", p.busy.is_none().then(|| Msg::InstallJdbc(Box::new(d.clone()), plugin, java.map(Box::new))), th::primary))
                        };
                    }
                }
            },
        }
        if let Some(Err(m)) = &p.note {
            col = col.push(notice(m.clone(), false));
        }
        col.into()
    }

    pub(crate) fn er_view<'a>(&'a self, e: &'a ErState) -> El<'a> {
        let mut col = Column::new().spacing(10).padding(16);
        col = col.push(row![heading(format!("ER diagram \u{b7} {}", e.session)), Space::new().width(Fill), btn("Close", Some(Msg::CloseEr), th::subtle)].align_y(Center));
        let body: El = match &e.data {
            None => text("Reading schema...").size(12.5).style(th::t_dim).into(),
            Some(Err(m)) => notice(m.clone(), false),
            Some(Ok(d)) => {
                let d = &d.0;
                let note = if d.nodes.is_empty() {
                    "No tables.".to_string()
                } else if d.fks.is_empty() {
                    "No foreign keys found (some drivers, like ODBC and JDBC, cannot report them).".to_string()
                } else {
                    format!("{} tables, {} relationships. Round end = foreign key column, square end = referenced column.", d.nodes.len(), d.fks.len())
                };
                let mut c = Column::new().spacing(10).push(text(note).size(12).style(th::t_dim));
                if d.skipped > 0 {
                    c = c.push(text(format!("{} more tables not shown (limit {}).", d.skipped, er::MAX_TABLES)).size(12).style(th::t_danger));
                }
                let canvas = iced::widget::canvas(er::View { er: d, cache: &e.cache })
                    .width(iced::Length::Fixed(d.size.width))
                    .height(iced::Length::Fixed(d.size.height));
                c.push(
                    container(
                        scrollable(canvas)
                            .style(th::scroll)
                            .direction(scrollable::Direction::Both { vertical: Default::default(), horizontal: Default::default() })
                            .width(Fill)
                            .height(Fill),
                    )
                    .style(th::panel)
                    .height(Fill),
                )
                .into()
            }
        };
        container(col.push(body)).style(th::canvas).width(Fill).height(Fill).into()
    }

    /// The Drivers page: one editor tab holding a table of every driver, runtime and JDBC jar set.
    pub(crate) fn plugins_view(&self) -> El<'_> {
        let p = &self.plugins;
        enum St {
            Installed,
            Update,
            Missing,
            NeedsJava,
        }
        struct DRow {
            id: String,
            name: String,
            desc: String,
            kind: &'static str,
            version: String,
            size: String,
            st: St,
            action: El<'static>,
        }
        let mut rows: Vec<DRow> = vec![];
        let mut listed = BTreeSet::new();
        if let Some(Ok(cat)) = &p.catalog {
            for e in &cat.plugins {
                listed.insert(e.id.clone());
                let have = p.installed.iter().find(|m| m.id == e.id);
                let (st, version, action): (St, String, El<'static>) = match have {
                    Some(m) if m.version == e.version => (St::Installed, m.version.clone(), btn("Remove", Some(Msg::RemovePlugin(e.id.clone())), th::subtle).into()),
                    Some(m) => (St::Update, format!("{} \u{2192} {}", m.version, e.version), btn("Update", p.busy.is_none().then(|| Msg::InstallPlugin(e.clone())), th::primary).into()),
                    None => (St::Missing, e.version.clone(), btn(if p.busy.as_deref() == Some(&e.id) { "Installing..." } else { "Install" }, p.busy.is_none().then(|| Msg::InstallPlugin(e.clone())), th::subtle).into()),
                };
                rows.push(DRow { id: e.id.clone(), name: e.name.clone(), desc: e.description.clone(), kind: "Native", version, size: "\u{2014}".into(), st, action });
            }
            let plugin = if self.registry.get("jdbc").is_none() { cat.plugins.iter().find(|e| e.id == "jdbc").cloned() } else { None };
            let java = self.java_needed();
            if let Some(j) = cat.java.first() {
                let (st, version, action): (St, String, El<'static>) = match (&p.java, p.system_java) {
                    (Some(h), _) => (St::Installed, h.version.clone(), btn("Remove", p.busy.is_none().then_some(Msg::RemoveJava), th::subtle).into()),
                    (None, true) => (St::Installed, "system".into(), Space::new().into()),
                    (None, false) => (St::Missing, j.version.clone(), btn("Install", p.busy.is_none().then(|| Msg::InstallJava(Box::new(j.clone()))), th::subtle).into()),
                };
                rows.push(DRow {
                    id: "java".into(),
                    name: "Java runtime".into(),
                    desc: format!("Eclipse Temurin {} JRE, used by JDBC drivers when the computer has no Java.", j.version),
                    kind: "Runtime",
                    version,
                    size: mb(j.size),
                    st,
                    action,
                });
            }
            for d in &cat.jdbc {
                let have = p.jdbc.iter().find(|i| i.id == d.id);
                let busy = p.busy.as_deref() == Some(&format!("jdbc:{}", d.id));
                let go = |label: &'static str, primary: bool| -> El<'static> {
                    let msg = p.busy.is_none().then(|| Msg::InstallJdbc(Box::new(d.clone()), plugin.clone(), java.clone().map(Box::new)));
                    btn(if busy { "Installing..." } else { label }, msg, if primary { th::primary } else { th::subtle }).into()
                };
                let (st, version, action): (St, String, El<'static>) = match have {
                    Some(h) if h.version == d.version => (St::Installed, h.version.clone(), btn("Remove", Some(Msg::RemoveJdbc(d.id.clone())), th::subtle).into()),
                    Some(h) => (St::Update, format!("{} \u{2192} {}", h.version, d.version), go("Update", true)),
                    None if java.is_some() || !(p.system_java || p.java.is_some()) => (St::NeedsJava, d.version.clone(), go("Install", false)),
                    None => (St::Missing, d.version.clone(), go("Install", false)),
                };
                rows.push(DRow { id: format!("jdbc:{}", d.id), name: d.name.clone(), desc: format!("{} License: {}.", d.description, if d.license.is_empty() { "see the vendor" } else { &d.license }), kind: "JDBC", version, size: mb(d.size()), st, action });
            }
            for i in p.jdbc.iter().filter(|i| !cat.jdbc.iter().any(|d| d.id == i.id)) {
                rows.push(DRow { id: format!("jdbc:{}", i.id), name: i.name.clone(), desc: "Installed, but not in the current catalog.".into(), kind: "JDBC", version: i.version.clone(), size: "\u{2014}".into(), st: St::Installed, action: btn("Remove", Some(Msg::RemoveJdbc(i.id.clone())), th::subtle).into() });
            }
        }
        for m in p.installed.iter().filter(|m| !listed.contains(&m.id)) {
            rows.push(DRow { id: m.id.clone(), name: m.name.clone(), desc: "Installed, but not in the current catalog.".into(), kind: "Native", version: m.version.clone(), size: "\u{2014}".into(), st: St::Installed, action: btn("Remove", Some(Msg::RemovePlugin(m.id.clone())), th::subtle).into() });
        }
        let n_all = rows.len();
        let n_inst = rows.iter().filter(|r| matches!(r.st, St::Installed | St::Update)).count();
        let n_upd = rows.iter().filter(|r| matches!(r.st, St::Update)).count();
        let needle = self.drv_search.trim().to_lowercase();
        rows.retain(|r| {
            (needle.is_empty() || r.name.to_lowercase().contains(&needle))
                && match self.drv_filter {
                    DrvFilter::All => true,
                    DrvFilter::Installed => matches!(r.st, St::Installed | St::Update),
                    DrvFilter::Updates => matches!(r.st, St::Update),
                }
        });

        let seg = |f: DrvFilter, name: &'static str, n: usize, accent: bool| -> El<'_> {
            let on = self.drv_filter == f;
            button(row![text(name).size(12), text(n.to_string()).size(12).style(if accent && n > 0 { th::t_accent } else { th::t_faint })].spacing(5))
                .on_press(Msg::DrvFilter(f))
                .padding([3, 10])
                .style(th::segment(on))
                .into()
        };
        let filters = container(row![seg(DrvFilter::All, "All", n_all, false), seg(DrvFilter::Installed, "Installed", n_inst, false), seg(DrvFilter::Updates, "Updates", n_upd, true)].spacing(1)).padding(1).style(th::segmented);
        let mut page = Column::new().spacing(12);
        page = page
            .push(column![heading("Drivers & plugins"), text("Drivers run as separate, isolated processes. Only the ones you install are loaded. SQLite is built in.").size(12).style(th::t_dim)].spacing(3))
            .push(row![filters, input("Filter drivers", &self.drv_search).on_input(Msg::DrvSearch).width(260)].spacing(10).align_y(Center));
        if p.progress.is_some() {
            page = page.push(container(self.progress_row()).padding(12).width(Fill).style(th::panel));
        }
        if let Some(n) = &p.note {
            page = page.push(match n {
                Ok(m) => notice(m.as_str(), true),
                Err(m) => notice(m.as_str(), false),
            });
        }
        match &p.catalog {
            None => {
                page = page.push(container(row![spinner(14.0, self.spin), text("Loading the driver catalog...").size(12.5).style(th::t_dim)].spacing(8).align_y(Center)).padding([6, 0]))
            }
            Some(Err(e)) => page = page.push(notice(e.clone(), false)),
            Some(Ok(_)) => {}
        }
        // Table: 28px header, 44px rows, columns Driver | Kind | Version | Size | Status | action.
        let cols = |a: El<'static>, b: El<'static>, c: El<'static>, d: El<'static>, e: El<'static>, f: El<'static>| -> El<'static> {
            row![
                container(a).width(Length::FillPortion(5)),
                container(b).width(80),
                container(c).width(150),
                container(d).width(80),
                container(e).width(140),
                container(f).width(96).align_x(iced::alignment::Horizontal::Right),
            ]
            .spacing(12)
            .align_y(Center)
            .into()
        };
        let hd = |s: &'static str| -> El<'static> { section(s).into() };
        let mut table = Column::new().push(
            container(cols(hd("Driver"), hd("Kind"), hd("Version"), hd("Size"), hd("Status"), Space::new().into())).height(28).padding([0, 14]).align_y(Center).style(th::strip),
        );
        if rows.is_empty() && p.catalog.is_some() {
            table = table.push(container(text("No drivers match.").size(12.5).style(th::t_faint)).padding(14));
        }
        // One group per database (PostgreSQL: Native + JDBC), the Java runtime last.
        let group = |id: &str| -> usize {
            if id == "java" { usize::MAX - 1 } else { providers::PROVIDERS.iter().position(|p| p.variants.iter().any(|v| v.pick == id)).unwrap_or(usize::MAX) }
        };
        rows.sort_by_key(|r| group(&r.id));
        let mut prev = None;
        for r in rows {
            let g = group(&r.id);
            if prev != Some(g) && g != usize::MAX {
                let (hid, hname) = providers::PROVIDERS.get(g).map_or(("java", "Runtimes"), |p| (p.id, p.name));
                table = table.push(th::hline()).push(
                    container(row![monogram(hid, false), text(hname).size(12.5).font(th::semibold())].spacing(10).align_y(Center)).height(32).padding([0, 14]).align_y(Center).width(Fill).style(th::strip),
                );
            }
            prev = Some(g);
            let (dot, label, style): (El<'static>, &'static str, fn(&Theme) -> text::Style) = match r.st {
                St::Installed => (container(Space::new()).width(7).height(7).style(th::dot_of(th::ok)).into(), "Installed", th::t_ink),
                St::Update => (container(Space::new()).width(7).height(7).style(th::dot_of(th::accent)).into(), "Update ready", th::t_ink),
                St::Missing => (container(Space::new()).width(7).height(7).style(th::dot_hollow).into(), "Not installed", th::t_dim),
                St::NeedsJava => (container(Space::new()).width(7).height(7).style(th::dot_of(th::warn)).into(), "Needs Java 11+", th::t_warn),
            };
            let lead: El<'static> = if g == usize::MAX { monogram(&r.id, false) } else { Space::new().width(28).into() };
            let name: El<'static> = row![
                lead,
                column![text(r.name).size(12.5).font(th::medium()).wrapping(text::Wrapping::None), text(r.desc).size(11.5).style(th::t_faint).wrapping(text::Wrapping::None)].spacing(1).width(Fill),
            ]
            .spacing(10)
            .align_y(Center)
            .into();
            let line = cols(
                container(name).clip(true).into(),
                text(r.kind).size(12).style(th::t_dim).into(),
                text(r.version).size(11.5).font(th::mono()).style(th::t_dim).wrapping(text::Wrapping::None).into(),
                text(r.size).size(11.5).style(th::t_dim).into(),
                row![dot, text(label).size(12).style(style)].spacing(7).align_y(Center).into(),
                r.action,
            );
            table = table.push(th::hline()).push(container(line).height(44).padding([0, 14]).align_y(Center));
        }
        page = page.push(container(table).style(th::panel).clip(true));
        container(scrollable(container(page.max_width(1000)).padding(20).center_x(Fill)).style(th::scroll)).style(th::canvas).width(Fill).height(Fill).into()
    }

    /// Settings as a modal: nav on the left, content on the right.
    fn settings_view<'a>(&'a self) -> El<'a> {
        let nav_item = |ico: Ico, name: &'static str, on: bool, m: Msg| -> El<'a> {
            let b = row![icon(ico, 14.0, if on { Tone::Ink } else { Tone::Dim }), text(name).size(12.5)].spacing(8).align_y(Center);
            let r = container(container(b).height(26).padding([0, 10]).align_y(Center).width(Fill).style(th::row_bg(on, false, false))).padding([0, 8]);
            mouse_area(r).on_press(m).interaction(iced::mouse::Interaction::Pointer).into()
        };
        let nav = container(
            column![
                Space::new().height(8),
                nav_item(Ico::Palette, "Appearance", true, Msg::Noop),
                nav_item(Ico::Plugins, "Drivers & plugins", false, Msg::ShowPlugins),
            ]
            .spacing(2),
        )
        .width(200)
        .height(Fill)
        .style(th::chrome);
        let frow = |name: &'static str, field: El<'a>| -> El<'a> { row![container(text(name).size(12.5).style(th::t_dim)).width(170), field].spacing(16).align_y(Center).into() };
        let swatches = row(th::Accent::ALL.map(|a| {
            let on = a == self.accent;
            let sw = container(container(Space::new()).width(20).height(20).style(th::swatch(a, self.dark, on))).padding(3).style(th::swatch_ring(a, self.dark, on));
            let b = button(sw).on_press(Msg::SetAccent(a)).padding(0).style(th::row_btn);
            tip(b, a.label())
        }))
        .spacing(6)
        .align_y(Center);
        let content = column![
            heading("Appearance"),
            Space::new().height(6),
            frow("Theme", segmented(&[(ThemeMode::System, "System"), (ThemeMode::Dark, "Dark"), (ThemeMode::Light, "Light")], self.mode, Msg::SetMode)),
            frow("Accent", swatches.into()),
            frow("Size", segmented(&[(1.0, "Small"), (1.15, "Medium"), (1.3, "Large")], self.scale, Msg::SetScale)),
            Space::new().height(10),
            section("About"),
            frow("Version", text(env!("CARGO_PKG_VERSION")).size(12).font(th::mono()).style(th::t_dim).into()),
        ]
        .spacing(16)
        .padding(24)
        .width(Fill);
        let head = container(row![text("Settings").size(13).font(th::semibold()), Space::new().width(Fill), small(Ico::Close, "Close \u{b7} Esc", Msg::CloseSettings, false)].align_y(Center))
            .height(40)
            .padding([0, 16])
            .align_y(Center);
        let foot = container(row![text("Changes apply immediately.").size(11.5).style(th::t_faint), Space::new().width(Fill), dbtn("Done", Some(Msg::CloseSettings), th::primary)].align_y(Center))
            .padding([10, 16])
            .width(Fill)
            .style(th::dialog_foot);
        let card = container(column![head, th::hline(), row![nav, th::vline(), scrollable(content).style(th::scroll).height(Fill).width(Fill)].height(Fill), th::hline(), foot])
            .width(Fill)
            .height(Fill)
            .max_width(840)
            .max_height(580)
            .style(th::dialog);
        mouse_area(container(card).center(Fill).padding(16).style(th::scrim)).on_press(Msg::Noop).on_middle_press(Msg::Noop).into()
    }

    /// One tab cell: 2px accent line on top when active, a type marker, the name, then a close button.
    fn strip_tab<'a>(&self, marker: El<'a>, title: String, on: bool, select: Option<Msg>, close: Msg) -> El<'a> {
        let title: String = if title.chars().count() > 24 { format!("{}...", title.chars().take(24).collect::<String>()) } else { title };
        let label = button(row![marker, text(title).size(12.5)].spacing(7).align_y(Center)).on_press_maybe(select).padding(Padding { top: 0.0, right: 4.0, bottom: 0.0, left: 12.0 }).style(th::tab_btn(on));
        let x = button(container(icon(Ico::Close, 11.0, Tone::Faint)).center(18)).on_press(close.clone()).padding(0).style(th::ghost);
        let inner = container(row![label, x].spacing(2).align_y(Center))
            .height(32)
            .padding(Padding { top: 0.0, right: 8.0, bottom: 0.0, left: 0.0 })
            .align_y(Center)
            .style(th::tab_cell(on, false));
        // The 2px accent line is the outer container's colour showing through its top padding.
        let mut outer = container(inner).padding(Padding { top: 2.0, right: 0.0, bottom: 0.0, left: 0.0 }).style(th::accent_band(on));
        if on {
            outer = outer.id(TAB_ON_ID);
        }
        row![mouse_area(outer).on_middle_press(close), th::vline()].into()
    }

    fn tab_strip(&self) -> El<'_> {
        let page = self.plugins.open || self.er.is_some();
        let mut tabs = row![].align_y(Center);
        for t in self.tabs.iter().filter(|_| !self.home) {
            let on = t.id == self.active && !page;
            let marker: El = if t.table.is_some() {
                icon(Ico::Table, 13.0, Tone::Accent).into()
            } else {
                text(self.lang(t.session.as_deref())).size(10).font(th::mono()).style(th::t_faint).into()
            };
            tabs = tabs.push(self.strip_tab(marker, t.title.clone(), on, Some(Msg::SelectTab(t.id)), Msg::CloseTab(t.id)));
        }
        if let Some(e) = &self.er {
            tabs = tabs.push(self.strip_tab(icon(Ico::Er, 13.0, Tone::Accent).into(), format!("ER \u{b7} {}", e.session), true, None, Msg::CloseEr));
        } else if self.plugins.open {
            tabs = tabs.push(self.strip_tab(icon(Ico::Plugins, 13.0, Tone::Accent).into(), "Drivers & plugins".into(), true, None, Msg::ClosePlugins));
        }
        if self.can_new_query() {
            tabs = tabs.push(container(tip(button(container(icon(Ico::Plus, 14.0, Tone::Dim)).center(24)).on_press(Msg::NewTab).padding(0).style(th::ghost), "New query \u{b7} Ctrl+T")).padding([0, 6]));
        }
        let bar = scrollable::Scrollbar::new().width(3).scroller_width(3);
        let tabs = scrollable(tabs).id(TABS_ID).direction(scrollable::Direction::Horizontal(bar)).style(th::scroll).width(Fill);
        // The scrollable ignores a plain wheel turn, so a layer above it takes every wheel event; clicks pass through.
        let wheel = mouse_area(Space::new().width(Fill).height(Fill)).on_scroll(Msg::TabWheel);
        container(iced::widget::stack![tabs, wheel]).height(th::TAB_H).width(Fill).style(th::strip).align_y(Center).into()
    }

    pub(crate) fn view(&self) -> El<'_> {
        let page: El = if let Some(e) = &self.er {
            self.er_view(e)
        } else if self.plugins.open {
            self.plugins_view()
        } else {
            self.workspace()
        };
        let main = column![self.tab_strip(), page].width(Fill).height(Fill);
        let base: El = column![self.toolbar(), row![self.sidebar(), main].height(Fill), self.statusbar()].into();
        let mut layers = vec![base];
        if self.er.is_none() && !self.plugins.open && let Some(h) = self.hints_layer() {
            layers.push(h);
        }
        if let Some(d) = self.drag.as_ref().filter(|d| d.live) {
            layers.push(self.ghost_layer(d));
        }
        if let Some(f) = &self.form {
            layers.push(self.form_view(f));
        }
        if self.er.is_none() && !self.plugins.open && !self.home && self.form.is_none() {
            let t = self.active_tab();
            if let (Some(table), Some(vals)) = (&t.table, &t.inserting) {
                layers.push(self.insert_dialog(table, vals));
            }
        }
        if self.settings {
            layers.push(self.settings_view());
        }
        if let Some(m) = &self.menu {
            layers.push(self.menu_layer(m));
        }
        if let Some(c) = &self.confirm {
            layers.push(self.confirm_layer(c));
        }
        // Always a stack: swapping the root widget type when a menu opens would rebuild the tree and reset the sidebar scroll.
        iced::widget::Stack::with_children(layers).into()
    }

    fn workspace(&self) -> El<'_> {
        if self.home {
            return self.home_view();
        }
        let tab = self.active_tab();
        let has_sel = tab.editor.selection().is_some_and(|s| !s.trim().is_empty());
        // A half-screen window (Snap) leaves too little room for every toolbar label.
        let narrow = self.win.width - self.side_w < 640.0;

        // --- toolbar (36px): run buttons for queries, Data / Structure and the WHERE filter for tables
        let sql_toggle = tip(
            button(row![icon(if tab.show_sql { Ico::Down } else { Ico::Right }, 12.0, Tone::Dim), text(self.lang(tab.session.as_deref())).size(12)].spacing(5).align_y(Center))
                .on_press(Msg::ToggleSql)
                .padding([4, 10])
                .style(th::ghost),
            if tab.show_sql { "Hide the SQL editor to give the results more room" } else { "Show the SQL editor" },
        );
        let toolbar: El = if tab.table.is_some() {
            let filter = input("WHERE  e.g. total > 100", &tab.filter).font(th::mono()).on_input(Msg::TableFilter).on_submit(Msg::ApplyFilter).width(Fill);
            let mut t = row![segmented(&[(TableView::Data, "Data"), (TableView::Structure, "Structure")], tab.view, Msg::TableView)].spacing(8).align_y(Center);
            if tab.view == TableView::Data {
                t = t
                    // Portion 4 against the spacer's 1, so the filter takes the room before the spacer does.
                    .push(container(filter).max_width(420).width(iced::Length::FillPortion(4)))
                    .push(if tab.running { small(Ico::Stop, "Stop loading", Msg::CancelRun, false) } else { small(Ico::Refresh, "Refresh", Msg::Refresh, false) });
                if !narrow {
                    t = t.push(tip(container(input("Find in rows", &tab.find).on_input(Msg::FindText).on_submit(Msg::FindNext)).width(150), "Enter jumps to the next cell containing this text (loaded rows)"));
                }
            }
            let t = t.push(Space::new().width(Fill)).push(sql_toggle);
            column![container(t).height(36).padding([0, 10]).width(Fill).align_y(Center).style(th::chrome), th::hline()].into()
        } else {
            let mut t = row![].spacing(6).align_y(Center);
            if tab.running {
                t = t.push(tip(sbtn(Ico::Stop, Tone::OnAccent, "Stop", Some(Msg::CancelRun), th::danger), "Stop the running statement"));
            } else {
                t = t
                    .push(tip(
                        sbtn(Ico::Play, Tone::OnAccent, if has_sel { "Run selection" } else { "Run" }, Some(Msg::Run), th::primary),
                        "Run the selection, or the statement under the cursor \u{b7} Ctrl+Enter",
                    ))
                    .push(tip(sbtn(Ico::Script, Tone::Ink, if narrow { "" } else { "Run script" }, Some(Msg::RunScript), th::subtle), "Run every statement, in order \u{b7} Alt+X"));
                // Only where Datrix can ask for a plan (not on a Redis console, ODBC, JDBC...).
                if self.explain_prefix(tab.session.as_deref()).is_some() || tab.session.is_none() {
                    t = t.push(tip(sbtn(Ico::Eye, Tone::Ink, if narrow { "" } else { "Explain" }, Some(Msg::Explain), th::subtle), "Show the query plan"));
                }
            }
            let who: El = match tab.session.as_deref() {
                Some(s) => row![container(Space::new()).width(7).height(7).style(th::dot(true)), one_line(text(s).size(12).style(th::t_dim), if narrow { 120.0 } else { 200.0 })].spacing(6).align_y(Center).into(),
                None => text("Not connected").size(12).style(th::t_faint).into(),
            };
            t = t.push(container(Space::new()).width(1).height(16).style(th::divider)).push(who);
            t = t.push(Space::new().width(Fill)).push(sql_toggle);
            column![container(t).height(36).padding([0, 10]).width(Fill).align_y(Center).style(th::chrome), th::hline()].into()
        };

        // --- results
        let has_rows = matches!(&tab.result, Some(Ok(rs)) if !rs.columns.is_empty());
        let on_input: &dyn Fn(String) -> Msg = &Msg::EditText;
        let types: Vec<String> = match (&tab.table, &tab.result, tab.session.as_deref().and_then(|s| self.session(s))) {
            (Some(tb), Some(Ok(rs)), Some(s)) => rs.columns.iter().map(|c| s.cols.get(tb).and_then(|v| v.iter().find(|x| &x.name == c)).map(|x| x.data_type.clone()).unwrap_or_default()).collect(),
            _ => vec![],
        };
        let pks: Vec<bool> = match (&tab.table, &tab.result, tab.session.as_deref().and_then(|s| self.session(s))) {
            (Some(tb), Some(Ok(rs)), Some(s)) => rs.columns.iter().map(|c| s.cols.get(tb).and_then(|v| v.iter().find(|x| &x.name == c)).is_some_and(|x| x.primary_key)).collect(),
            _ => vec![],
        };
        let results: El = match &tab.result {
            None if tab.running => empty("Running...", "Rows appear as they arrive."),
            None if tab.session.is_none() => empty("Not connected", "Pick a connection in the sidebar, or create one with New connection."),
            None => empty("Ready", "Write a query and press Ctrl + Enter, or right-click a table in the sidebar."),
            Some(Err(e)) => container(scrollable(container(text(e.clone()).size(12.5)).padding([8, 12]).width(Fill).style(th::banner(false))).style(th::scroll)).padding(12).into(),
            Some(Ok(rs)) if rs.columns.is_empty() => empty("Statement executed", "It returned no rows."),
            Some(Ok(rs)) => {
                let edit = tab.editing.map(|(r, c)| grid::Edit { row: r, col: c, value: &tab.edit, on_input, submit: Msg::Apply(false) });
                let gutter: &dyn Fn(usize) -> Msg = &Msg::SelectRow;
                let ctx: &dyn Fn(usize, usize) -> Msg = &Msg::CellMenu;
                let sort: &dyn Fn(usize) -> Msg = &Msg::SortCycle;
                let hooks = grid::Hooks {
                    span: tab.span(),
                    on_gutter: gutter,
                    on_ctx: Some(ctx),
                    on_sort: tab.table.is_some().then_some(sort),
                    order: tab.order.as_ref().map(|(c, d)| (c.as_str(), *d)),
                };
                // Reading cells (select, copy, record view, value panel) works on any result; editing needs a table.
                let cb: &dyn Fn(usize, usize) -> Msg = &Msg::SelectCell;
                let main: El = if tab.record {
                    self.record_view(tab, rs, &types, &pks)
                } else {
                    grid::view(rs, &tab.widths, tab.scroll_y, tab.view_h, Msg::Scrolled, Some(cb), tab.selected, edit, &types, &pks, &tab.pending, &Msg::ColStart, &Msg::ColMenu, hooks)
                };
                if tab.panel {
                    row![container(main).width(Fill).height(Fill), th::vline(), self.value_panel(tab, rs, &types)].into()
                } else {
                    main
                }
            }
        };
        // Structure lists columns, not rows: the row actions (count, export, + Row...) are hidden there.
        let structure = tab.table.is_some() && tab.view == TableView::Structure;
        let results: El = match self.res_tab {
            ResTab::Results if structure => self.structure_view(tab),
            ResTab::Results => results,
            ResTab::Messages => {
                let mut lines = Column::new().spacing(4).padding(12);
                match &tab.result {
                    Some(Err(e)) => lines = lines.push(text(e.clone()).size(12).font(th::mono()).style(th::t_danger)),
                    Some(Ok(rs)) => lines = lines.push(text(format!("{} rows returned in {} ms.", rs.rows.len(), rs.elapsed_ms)).size(12).font(th::mono()).style(th::t_dim)),
                    None => {}
                }
                lines = lines.push(text(self.status.clone()).size(12).font(th::mono()).style(th::t_faint));
                scrollable(lines).style(th::scroll).width(Fill).height(Fill).into()
            }
        };

        // --- results strip (32px): tabs on the left, status and export on the right
        let rtab = |t: ResTab, name: &'static str| -> El<'_> {
            let on = self.res_tab == t;
            let inner = container(button(container(text(name).size(12.5)).height(30).align_y(Center)).on_press(Msg::ResTab(t)).padding([0, 12]).style(th::utab(on))).style(th::strip);
            container(inner).padding(Padding { top: 0.0, right: 0.0, bottom: 2.0, left: 0.0 }).style(th::accent_band(on)).into()
        };
        let mut strip = row![rtab(ResTab::Results, "Results"), rtab(ResTab::Messages, "Messages"), Space::new().width(Fill)].spacing(0).align_y(Center);
        if has_rows && !structure && let Some(Ok(rs)) = &tab.result {
            let rows_txt = match tab.total {
                Some(n) if n as usize > rs.rows.len() => format!("{} of {n} rows in {} ms", rs.rows.len(), rs.elapsed_ms),
                _ if tab.table.is_some() && tab.can_more => format!("{}+ rows in {} ms", rs.rows.len(), rs.elapsed_ms),
                _ => format!("{} {} in {} ms", rs.rows.len(), if rs.rows.len() == 1 { "row" } else { "rows" }, rs.elapsed_ms),
            };
            strip = strip.push(container(Space::new()).width(7).height(7).style(th::dot(true))).push(Space::new().width(6)).push(text(rows_txt).size(11.5).style(th::t_dim)).push(Space::new().width(10));
            if tab.table.is_some() && tab.total.is_none() && tab.can_more {
                strip = strip.push(tip(sbtn(Ico::Hash, Tone::Ink, "Count", Some(Msg::CountRows), th::subtle), "Count every row the table (with its filter) holds")).push(Space::new().width(6));
            }
            // A table tab loads on scroll; it only needs the button after that failed or was stopped.
            if tab.can_more && !tab.running && (tab.table.is_none() || tab.hold) {
                let label = if tab.table.is_some() { "Load more".to_string() } else { format!("Fetch more (+{ROW_LIMIT})") };
                strip = strip.push(sbtn(Ico::Download, Tone::Ink, label, Some(Msg::FetchMore), th::subtle)).push(Space::new().width(6));
            }
            strip = if narrow {
                // 22px icon buttons: a snapped half-screen window has no room for the labelled ones.
                strip
                    .push(small(Ico::Eye, "Show the selected cell's whole value \u{b7} F7", Msg::TogglePanel, false))
                    .push(small(Ico::Layers, "Show one row as a form", Msg::ToggleRecord, false))
                    .push(small(Ico::Export, "Save the rows as CSV, JSON, TSV, SQL or Markdown", Msg::MenuOpen(Target::Export), false))
            } else {
                strip
                    .push(tip(sbtn(Ico::Eye, Tone::Ink, "Value", Some(Msg::TogglePanel), if tab.panel { th::primary } else { th::subtle }), "Show the selected cell's whole value \u{b7} F7"))
                    .push(Space::new().width(6))
                    .push(tip(sbtn(Ico::Layers, Tone::Ink, "Record", Some(Msg::ToggleRecord), if tab.record { th::primary } else { th::subtle }), "Show one row as a form"))
                    .push(Space::new().width(6))
                    .push(tip(sbtn(Ico::Export, Tone::Ink, "Export", Some(Msg::MenuOpen(Target::Export)), th::subtle), "Save the rows as CSV, JSON, TSV, SQL or Markdown"))
            };
        }
        let strip = column![container(strip).height(32).padding(Padding { top: 0.0, right: 8.0, bottom: 0.0, left: 0.0 }).width(Fill).align_y(Center).style(th::strip), th::hline()];

        // --- action bar for table tabs / cell editing
        let mut bar = row![].spacing(8).align_y(Center);
        let editing_col = match (tab.editing, &tab.result) {
            (Some((_, c)), Some(Ok(rs))) => rs.columns.get(c).cloned(),
            _ => None,
        };
        let mut show_bar = false;
        let staged = tab.pending.len() + usize::from(tab.editing.is_some_and(|(r, c)| tab.edit != tab.current(r, c) && !tab.pending.contains_key(&(r, c))));
        if editing_col.is_some() || staged > 0 {
            show_bar = true;
            if let Some(col) = editing_col {
                bar = bar.push(icon(Ico::Edit, 14.0, Tone::Accent)).push(text(format!("Editing {col}")).size(12.5).font(th::medium()));
                bar = bar.push(sbtn(Ico::Trash, Tone::Ink, "Set NULL", Some(Msg::Apply(true)), th::subtle));
                if staged == 0 {
                    bar = bar.push(text("Enter keeps the change, Esc undoes it").size(11.5).style(th::t_faint));
                }
            }
            if staged > 0 {
                bar = bar.push(text(format!("{staged} unsaved {}", if staged == 1 { "change" } else { "changes" })).size(12).font(th::medium()).style(th::t_warn));
                bar = bar.push(sbtn(Ico::Check, Tone::OnAccent, "Save", Some(Msg::SaveEdits), th::primary));
                bar = bar.push(tip(sbtn(Ico::Script, Tone::Ink, "Preview SQL", Some(Msg::PreviewEdits), th::subtle), "Open the UPDATE statements these edits will run, without running them"));
                bar = bar.push(sbtn(Ico::Close, Tone::Ink, "Cancel", Some(Msg::DiscardEdits), th::subtle));
            }
        } else if tab.table.is_some() && !structure {
            show_bar = true;
            bar = bar.push(sbtn(Ico::AddRow, Tone::Ink, "Row", Some(Msg::StartInsert), th::subtle)).push(sbtn(Ico::Upload, Tone::Ink, "Import CSV", Some(Msg::StartImport), th::subtle));
            if tab.selected.is_some() {
                let n = tab.span().map_or(1, |(r0, _, r1, _)| r1 - r0 + 1);
                let what = if n > 1 { format!("{n} rows") } else { "row".to_string() };
                bar = bar.push(sbtn(Ico::Trash, Tone::OnAccent, if tab.confirm_delete { format!("Click again to delete {what}") } else { format!("Delete {what}") }, Some(Msg::DeleteRow), th::danger));
            }
            if !tab.show_sql {
                let one_line: String = tab.sql.split_whitespace().collect::<Vec<_>>().join(" ");
                let preview: String = if one_line.chars().count() > 90 { format!("{}...", one_line.chars().take(90).collect::<String>()) } else { one_line };
                bar = bar.push(container(tip(
                    button(text(preview).size(11.5).font(th::mono()).wrapping(text::Wrapping::None).style(th::t_faint)).on_press(Msg::ToggleSql).padding([3, 8]).style(th::ghost),
                    "Show the SQL behind this view",
                ))
                .width(Fill)
                .clip(true));
            }
            if tab.show_sql {
                bar = bar.push(Space::new().width(Fill));
            }
        }
        let bar: El = if show_bar { column![container(bar).height(36).padding([0, 10]).width(Fill).align_y(Center).style(th::chrome), th::hline()].into() } else { Space::new().height(0).into() };

        let mut body = Column::new();
        body = body.push(toolbar);
        if tab.show_sql {
            let lines = tab.editor.line_count().max(1);
            let cur = tab.editor.cursor().position.line;
            let visible = ((self.editor_h - 8.0) / EDITOR_LH).floor().max(1.0) as usize;
            let mut nums = Column::new().padding(Padding { top: 8.0, right: 0.0, bottom: 0.0, left: 0.0 });
            for n in 0..lines.max(visible).min(visible + 1) {
                let real = n < lines;
                nums = nums.push(
                    container(text(if real { (n + 1).to_string() } else { String::new() }).size(11.5).font(th::mono()).style(if n == cur { th::t_dim } else { th::t_faint }))
                        .width(48)
                        .height(EDITOR_LH)
                        .padding(Padding { top: 0.0, right: 16.0, bottom: 0.0, left: 0.0 })
                        .align_x(iced::alignment::Horizontal::Right)
                        .align_y(Center),
                );
            }
            let hl = column![Space::new().height(8.0 + cur as f32 * EDITOR_LH), container(Space::new()).width(Fill).height(EDITOR_LH).style(th::cur_line)];
            let listing = self.hints_open();
            let editor = text_editor(&tab.editor)
                .id(EDITOR_ID)
                .on_action(Msg::Edit)
                .font(th::mono())
                .size(12)
                .line_height(iced::widget::text::LineHeight::Absolute(EDITOR_LH.into()))
                .padding(Padding { top: 8.0, right: 12.0, bottom: 8.0, left: 0.0 })
                .style(th::editor)
                .highlight("sql", if self.dark { iced::highlighter::Theme::Base16Ocean } else { iced::highlighter::Theme::InspiredGitHub })
                .key_binding(move |kp| match kp.key.as_ref() {
                    keyboard::Key::Named(Named::Enter) if kp.modifiers.command() => Some(text_editor::Binding::Custom(Msg::Run)),
                    keyboard::Key::Character(c) if kp.modifiers.alt() && c == "x" => Some(text_editor::Binding::Custom(Msg::RunScript)),
                    keyboard::Key::Named(Named::Space) | keyboard::Key::Character(" ") if focused(&kp) && kp.modifiers.control() => Some(text_editor::Binding::Custom(Msg::Suggest)),
                    keyboard::Key::Named(k) if focused(&kp) && kp.modifiers.is_empty() && hint_key(k, listing).is_some() => hint_key(k, listing).map(text_editor::Binding::Custom),
                    _ => text_editor::Binding::from_key_press(kp),
                })
                .height(Fill);
            let stack = iced::widget::stack![row![nums, self.watch_caret(editor)], hl];
            body = body.push(container(stack).height(self.editor_h).width(Fill).clip(true).style(th::canvas));
            // 4px splitter: drag it to resize the editor.
            body = body.push(
                mouse_area(container(column![container(Space::new()).width(Fill).height(1).style(th::divider), Space::new().height(2), container(Space::new()).width(Fill).height(1).style(th::divider)]).height(4).width(Fill).style(th::chrome))
                    .on_press(Msg::SplitStart)
                    .interaction(iced::mouse::Interaction::ResizingVertically),
            );
        }
        body = body.push(strip).push(bar);
        if let (Some(p), Some(table)) = (&tab.import, &tab.table) {
            body = body.push(
                container(
                    row![
                        text(format!("Import {} rows into {table} ({})? Empty fields become NULL.", p.rows.len(), p.columns.join(", "))).size(12.5).width(Fill),
                        btn("Import", Some(Msg::DoImport), th::primary),
                        btn("Cancel", Some(Msg::CancelImport), th::subtle),
                    ]
                    .spacing(8)
                    .align_y(Center),
                )
                .padding(10)
                .style(th::chrome),
            );
        }
        body = body.push(container(results).style(th::canvas).width(Fill).height(Fill).clip(true));
        container(body).width(Fill).height(Fill).style(th::canvas).into()
    }

    /// Structure of a table tab: its columns with type, nullability and key.
    fn structure_view<'a>(&'a self, tab: &'a Tab) -> El<'a> {
        let cols = tab.session.as_deref().and_then(|s| self.session(s)).and_then(|s| tab.table.as_ref().and_then(|t| s.cols.get(t)));
        let Some(cols) = cols else { return empty("Loading columns...", "") };
        let line = |a: El<'a>, b: El<'a>, c: El<'a>, d: El<'a>| -> El<'a> {
            row![container(a).width(Length::FillPortion(3)), container(b).width(Length::FillPortion(3)), container(c).width(90), container(d).width(90)].spacing(12).align_y(Center).into()
        };
        let mut col = Column::new().push(container(line(section("Column").into(), section("Type").into(), section("Null").into(), section("Key").into())).height(28).padding([0, 14]).align_y(Center).style(th::strip)).push(th::hline());
        for c in cols {
            col = col.push(
                container(line(
                    text(c.name.clone()).size(12.5).font(th::medium()).into(),
                    text(c.data_type.clone()).size(11.5).font(th::mono()).style(th::t_dim).into(),
                    text(if c.nullable { "yes" } else { "no" }).size(12).style(th::t_dim).into(),
                    if c.primary_key { text("PK").size(10).font(th::semibold()).style(th::t_warn).into() } else { Space::new().into() },
                ))
                .height(th::ROW)
                .padding([0, 14])
                .align_y(Center),
            );
            col = col.push(container(Space::new()).width(Fill).height(1).style(th::divider_grid));
        }
        scrollable(col).style(th::scroll).width(Fill).height(Fill).into()
    }

    /// Shown when every tab has been closed.
    fn home_view(&self) -> El<'_> {
        let can_new = self.can_new_query();
        let key = |k: &'static str, what: &'static str| row![container(text(k).size(11).font(th::mono())).padding([2, 7]).style(th::chip(th::dim)), text(what).size(12.5).style(th::t_dim)].spacing(10).align_y(Center);
        container(
            column![
                icon(Ico::Script, 32.0, Tone::Faint),
                Space::new().height(4),
                text("No query open").size(15).font(th::semibold()),
                text(if can_new { "Start a new query, or open a table from the sidebar." } else { "Connect to a database from the sidebar to start." }).size(12.5).style(th::t_dim),
                Space::new().height(8),
                if can_new { ibtn(Ico::Plus, Tone::OnAccent, "New query", Some(Msg::NewTab), th::primary).into() } else { El::from(Space::new()) },
                Space::new().height(14),
                if can_new { key("Ctrl + T", "New query").into() } else { El::from(Space::new()) },
                key("Ctrl + W", "Close the current tab"),
                key("Ctrl + Enter", "Run the statement under the cursor"),
                key("Alt + X", "Run the whole script"),
            ]
            .spacing(8)
            .align_x(Center),
        )
        .center(Fill)
        .style(th::canvas)
        .into()
    }

    /// The new-row form as a dialog, so it never squeezes the data grid.
    pub(crate) fn insert_dialog<'a>(&'a self, table: &'a str, vals: &'a BTreeMap<String, String>) -> El<'a> {
        let mut c = Column::new().spacing(10).push(text("Leave a field empty to use the column default.").size(12).style(th::t_dim));
        // Table order (not alphabetical), with the type and key marked.
        let cols = self.active_tab().session.as_deref().and_then(|s| self.session(s)).and_then(|s| s.cols.get(table));
        let mut keys: Vec<&String> = vals.keys().collect();
        keys.sort_by_key(|k| cols.and_then(|c| c.iter().position(|x| &x.name == *k)).unwrap_or(usize::MAX));
        for (i, k) in keys.into_iter().enumerate() {
            let v = &vals[k];
            let key = k.clone();
            let field = dinput("(default)", v).on_input(move |x| Msg::InsertField(key.clone(), x)).on_submit(Msg::DoInsert);
            let meta = cols.and_then(|c| c.iter().find(|x| &x.name == k)).map(|x| format!("{}{}{}", x.data_type, if x.primary_key { " \u{b7} primary key" } else { "" }, if x.nullable { "" } else { " \u{b7} required" })).unwrap_or_default();
            c = c.push(
                column![
                    row![text(k.as_str()).size(12).font(th::medium()).style(th::t_dim), text(meta).size(10.5).font(th::mono()).style(th::t_faint)].spacing(8).align_y(Center),
                    if i == 0 { field.id(INSERT_FIRST) } else { field }
                ]
                .spacing(4),
            );
        }
        let foot = row![Space::new().width(Fill), dbtn("Cancel", Some(Msg::CancelInsert), th::subtle), dbtn("Insert row", Some(Msg::DoInsert), th::primary)].spacing(8).align_y(Center);
        dialog(dlg_title(format!("New row \u{b7} {table}"), "", Msg::CancelInsert), None, c, foot, 520.0, self.win.height, 52.0)
    }
}

fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_048_576.0)
}

/// Two-letter monogram of a driver id ("Pg", "My"; `jdbc:oracle` gives "Or").
fn letters(driver: &str) -> String {
    match driver {
        "postgres" => "Pg".to_string(),
        "mysql" => "My".to_string(),
        "sqlite" => "Sq".to_string(),
        "jdbc" => "Jd".to_string(),
        "odbc" => "Od".to_string(),
        "java" => "Jv".to_string(),
        other => {
            let mut c = other.rsplit(':').next().unwrap_or(other).chars();
            c.next().map(|f| f.to_uppercase().chain(c.take(1)).collect()).unwrap_or_default()
        }
    }
}

/// Which filter chip of the driver picker a driver id falls under.
fn driver_kind(id: &str) -> DriverKind {
    if matches!(id, "jdbc" | "odbc" | "other") {
        return DriverKind::Generic;
    }
    let id = id.strip_prefix("jdbc:").unwrap_or(id);
    let analytic = ["clickhouse", "duckdb", "bigquery", "snowflake", "redshift", "trino", "presto", "databricks", "hive", "spark", "druid", "pinot", "vertica", "teradata"];
    if analytic.iter().any(|k| id.contains(k)) { DriverKind::Analytics } else { DriverKind::Relational }
}

pub(crate) const DRIVER_SEARCH: &str = "driver-search";

/// Segmented control: a bordered row of segments, the active one filled with the border tone.
fn segmented<'a, T: Copy + PartialEq + 'a>(items: &[(T, &'static str)], cur: T, m: impl Fn(T) -> Msg) -> El<'a> {
    let mut r = row![].spacing(1);
    for (v, name) in items {
        r = r.push(button(text(*name).size(12)).on_press(m(*v)).padding([3, 10]).style(th::segment(*v == cur)));
    }
    container(r).padding(1).style(th::segmented).into()
}

/// 24x14 switch with a 10px knob.
fn switch<'a>(on: bool, m: Msg) -> El<'a> {
    let knob = container(Space::new()).width(10).height(10).style(th::switch_knob);
    let track = container(knob)
        .width(24)
        .height(14)
        .padding(2)
        .align_x(if on { iced::alignment::Horizontal::Right } else { iced::alignment::Horizontal::Left })
        .align_y(Center)
        .style(th::switch_track(on));
    mouse_area(track).on_press(m).interaction(iced::mouse::Interaction::Pointer).into()
}


/// Data grid side views: the value panel and the record (form) view.
impl App {
    /// Right-hand panel with the whole value of the selected cell: JSON indented, long text readable, blobs as hex.
    fn value_panel<'a>(&'a self, tab: &'a Tab, rs: &'a ResultSet, types: &[String]) -> El<'a> {
        let head = |title: String, sub: String| -> El<'a> {
            row![
                column![text(title).size(12.5).font(th::semibold()).wrapping(text::Wrapping::None), text(sub).size(11).style(th::t_faint).wrapping(text::Wrapping::None)].spacing(1).width(Fill),
                small(Ico::Close, "Close \u{b7} F7", Msg::TogglePanel, false)
            ]
            .align_y(Center)
            .padding([8, 10])
            .into()
        };
        let Some((r, c)) = tab.selected else {
            return container(column![head("Value".into(), "Select a cell".into())]).width(320).height(Fill).style(th::chrome).into();
        };
        let name = rs.columns.get(c).cloned().unwrap_or_default();
        let ty = types.get(c).map(|t| grid::short_type(t)).filter(|t| !t.is_empty());
        let v = match tab.pending.get(&(r, c)) {
            Some(Some(s)) => Value::Text(s.clone()),
            Some(None) => Value::Null,
            None => grid::shown(rs.rows.get(r).and_then(|x| x.get(c)).unwrap_or(&Value::Null), types.get(c).map_or("", String::as_str)),
        };
        let (body, note, is_null): (String, String, bool) = match &v {
            Value::Null => ("NULL".into(), "NULL".into(), true),
            Value::Blob(b) => {
                let hex: String = b.iter().take(4096).map(|x| format!("{x:02x} ")).collect();
                (hex, format!("{} bytes", b.len()), false)
            }
            v => {
                let raw = v.to_string();
                let n = raw.chars().count();
                match data_tools::pretty_json(&raw) {
                    Some(p) => (p, format!("JSON \u{b7} {n} chars"), false),
                    None => (raw, format!("{n} chars"), false),
                }
            }
        };
        let shown: El = if is_null {
            text(body).size(12).font(th::mono_italic()).style(th::t_faint).into()
        } else {
            text(body).size(12).font(th::mono()).into()
        };
        let sub = format!("{} row {}", ty.map(|t| format!("{t} \u{b7}")).unwrap_or_default(), r + 1);
        container(column![
            head(name, sub),
            th::hline(),
            scrollable(container(shown).padding(10).width(Fill)).style(th::scroll).height(Fill).width(Fill),
            th::hline(),
            container(row![text(note).size(11.5).style(th::t_dim), Space::new().width(Fill), sbtn(Ico::Copy, Tone::Ink, "Copy", Some(Msg::CopySel(CopyFmt::Tsv, false)), th::subtle)].align_y(Center))
                .padding([6, 10])
                .height(36),
        ])
        .width(320)
        .height(Fill)
        .style(th::chrome)
        .into()
    }

    /// One row as a form: a line per column (name, type, value). Click a value to select it, arrows step rows.
    fn record_view<'a>(&'a self, tab: &'a Tab, rs: &'a ResultSet, types: &[String], pks: &[bool]) -> El<'a> {
        if rs.rows.is_empty() {
            return empty("No rows", "There is no row to show as a record.");
        }
        let r = tab.selected.map_or(0, |(r, _)| r).min(rs.rows.len() - 1);
        let sel_c = tab.selected.map(|(_, c)| c);
        let bar = row![
            small(Ico::Left, "Previous row \u{b7} Up", Msg::MoveSel(-1, 0, false), false),
            text(format!("Row {} of {}", r + 1, rs.rows.len())).size(12).font(th::medium()),
            small(Ico::Right, "Next row \u{b7} Down", Msg::MoveSel(1, 0, false), false),
        ]
        .spacing(8)
        .align_y(Center);
        let mut col = Column::new();
        for (i, name) in rs.columns.iter().enumerate() {
            let v = match tab.pending.get(&(r, i)) {
                Some(Some(s)) => Value::Text(s.clone()),
                Some(None) => Value::Null,
                None => grid::shown(rs.rows[r].get(i).unwrap_or(&Value::Null), types.get(i).map_or("", String::as_str)),
            };
            let val: El = match &v {
                Value::Null => text("NULL").size(12).font(th::mono_italic()).style(th::t_faint).into(),
                v => text(v.to_string()).size(12).font(th::mono()).into(),
            };
            let mut label = row![text(name.clone()).size(12).font(th::medium()).wrapping(text::Wrapping::None)].spacing(6).align_y(Center);
            if pks.get(i).copied().unwrap_or(false) {
                label = label.push(text("PK").size(10).font(th::semibold()).style(th::t_warn));
            }
            let ty = types.get(i).map(|t| grid::short_type(t)).filter(|t| !t.is_empty());
            let left = column![label, text(ty.unwrap_or_default()).size(10.5).font(th::mono()).style(th::t_faint)].spacing(1);
            col = col.push(
                button(row![container(left).width(240).clip(true), container(val).width(Fill).clip(true)].spacing(12).align_y(Center))
                    .on_press(Msg::SelectCell(r, i))
                    .width(Fill)
                    .padding([6, 12])
                    .style(th::cell(sel_c == Some(i))),
            );
            col = col.push(th::hline());
        }
        column![container(bar).padding([6, 12]).width(Fill).style(th::chrome), th::hline(), scrollable(col).style(th::scroll).width(Fill).height(Fill)].into()
    }
}
