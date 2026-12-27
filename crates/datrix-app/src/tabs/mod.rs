//! Query and table tabs.

pub(crate) mod model;
pub(crate) mod strip;

use crate::app::{App, Msg};
use crate::drivers::DriversMsg;
use crate::editor::view::EDITOR_ID;
use crate::er::ErMsg;
use crate::menu::MenuMsg;
use crate::results::TableView;
use crate::tabs::model::{Browse, Load, Tab};
use crate::tabs::strip::TABS_ID;
use iced::Task;
use iced::widget::{scrollable, text_editor};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub(crate) enum TabsMsg {
    CloseActive,
    NewTab,
    CloseTab(u64),
    /// Close without asking.
    CloseTabNow(u64),
    /// Several at once, with one question for all of them.
    CloseTabs(Vec<u64>),
    CloseTabsNow(Vec<u64>),
    SelectTab(u64),
    /// The SQL of a tab in a new one, on this connection.
    CopyTab(u64, String),
    /// The wheel turned over the tab strip.
    TabWheel(iced::mouse::ScrollDelta),
}

impl App {
    pub(crate) fn update_tabs(&mut self, msg: TabsMsg) -> Task<Msg> {
        match msg {
            // A page drawn over the tabs goes first.
            TabsMsg::CloseActive if self.drivers.open => self.update(Msg::Drivers(DriversMsg::Close)),
            TabsMsg::CloseActive if self.er.is_some() => self.update(Msg::Er(ErMsg::Close)),
            TabsMsg::CloseActive => {
                let id = self.active;
                self.update(Msg::Tabs(TabsMsg::CloseTab(id)))
            }
            TabsMsg::NewTab if !self.can_new_query() => Task::none(),
            TabsMsg::NewTab => self.new_tab(),
            TabsMsg::CloseTab(id) => self.ask_close(vec![id], "Close tab", TabsMsg::CloseTabNow(id)),
            TabsMsg::CloseTabNow(id) => self.close_tab(id),
            TabsMsg::CloseTabs(ids) => self.ask_close(ids.clone(), "Close tabs", TabsMsg::CloseTabsNow(ids)),
            TabsMsg::CloseTabsNow(ids) => Task::batch(ids.into_iter().map(|id| self.close_tab(id)).collect::<Vec<_>>()),
            TabsMsg::CopyTab(id, sess) => {
                let Some(t) = self.tab(id) else { return Task::none() };
                let (title, sql, typed) = (t.title.clone(), t.editor.text(), t.typed);
                let copy = self.add_tab(title, &sql, Some(sess));
                if let Some(t) = self.tab(copy) {
                    t.typed = typed;
                }
                iced::widget::operation::focus(EDITOR_ID)
            }
            TabsMsg::SelectTab(id) => {
                self.active = id;
                Task::none()
            }
            TabsMsg::TabWheel(delta) => {
                let x = match delta {
                    iced::mouse::ScrollDelta::Lines { x, y } => (x + y) * 60.0, // iced's own wheel step
                    iced::mouse::ScrollDelta::Pixels { x, y } => x + y,
                };
                iced::widget::operation::scroll_by(TABS_ID, scrollable::AbsoluteOffset { x: -x, y: 0.0 })
            }
        }
    }

    fn new_tab(&mut self) -> Task<Msg> {
        let sess = self.next_session().map(str::to_string);
        if self.wanted.take().is_some() {
            self.status.clear(); // the "a new tab uses ..." hint is done
        }
        let n = if self.home { 1 } else { self.tabs.len() + 1 };
        self.add_tab(format!("Query {n}"), "", sess);
        iced::widget::operation::focus(EDITOR_ID)
    }

    /// Does `then`, which closes the tabs `ids`, after a question if that loses something.
    fn ask_close(&mut self, ids: Vec<u64>, ok: &'static str, then: TabsMsg) -> Task<Msg> {
        let closing = || self.tabs.iter().filter(|t| ids.contains(&t.id));
        let mut text = vec![];
        let in_tx = |t: &Tab| t.running && t.session.as_deref().and_then(|s| self.session(s)).is_some_and(|s| s.pending);
        // Rows of a table are only being read: nothing to ask about, unless stopping that costs a transaction.
        let running: Vec<&Tab> = closing().filter(|t| t.running && (t.table.is_none() || in_tx(t))).collect();
        match &running[..] {
            [] => {}
            [t] => text.push(format!("'{}' is still running. Closing its tab stops it.", t.title)),
            more => text.push(format!("{} of the {} tabs to close are still running. Closing them stops that.", more.len(), ids.len())),
        }
        if running.iter().any(|t| in_tx(t)) {
            text.push("It runs in an open transaction, and stopping it can roll back the changes not committed yet.".into());
        }
        let unsaved: Vec<(&Tab, String)> = closing().filter_map(|t| Some((t, t.unsaved()?.to_string()))).collect();
        match &unsaved[..] {
            [] => {}
            [(t, what)] if ids.len() == 1 => text.push(format!("'{}' has {what} not saved anywhere. Close the tab and lose that?", t.title)),
            more => text.push(format!("{} of the {} tabs to close have typed SQL or cell edits not saved anywhere. Close them and lose that?", more.len(), ids.len())),
        }
        let then = Msg::Tabs(then);
        if text.is_empty() { self.update(then) } else { self.update(Msg::Menu(MenuMsg::Ask(text.join("\n\n"), ok, Box::new(then)))) }
    }

    fn close_tab(&mut self, id: u64) -> Task<Msg> {
        let Some(pos) = self.tabs.iter().position(|t| t.id == id) else { return Task::none() };
        if self.home {
            return Task::none(); // only the hidden placeholder is left
        }
        self.stop_tab(id);
        let mut gone = self.tabs.remove(pos);
        self.remember_unfinished(&mut gone, "The tab was closed while it ran");
        if self.tabs.is_empty() {
            // Closing the last tab is allowed: show the empty state, keeping the connection for "New query".
            // That placeholder is not meant to be seen, so a page drawn over the tabs stays.
            let (er, plugins) = (self.er.take(), self.drivers.open);
            self.add_tab("Query 1".into(), "", gone.session.clone());
            (self.er, self.drivers.open, self.home) = (er, plugins, true);
        } else if self.active == id {
            self.active = self.tabs[pos.min(self.tabs.len() - 1)].id;
        }
        Task::none()
    }

    /// The open connection a new tab belongs to: the one last picked, else the active tab's (or the kept placeholder's).
    pub(crate) fn next_session(&self) -> Option<&str> {
        [&self.wanted, &self.active_tab().session].into_iter().flatten().map(String::as_str).find(|s| self.session(s).is_some())
    }

    /// "New query" needs a connection.
    pub(crate) fn can_new_query(&self) -> bool {
        self.next_session().is_some()
    }

    pub(crate) fn add_tab(&mut self, title: String, sql: &str, session: Option<String>) -> u64 {
        // A new tab is meant to be seen: leave the pages drawn in its place.
        self.er = None;
        self.drivers.open = false;
        if self.home {
            // Leaving the empty state: drop the hidden placeholder tab.
            self.tabs.clear();
            self.home = false;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.tabs.push(Tab {
            id,
            title,
            session,
            editor: text_editor::Content::with_text(sql),
            undo: Default::default(),
            result: None,
            widths: vec![],
            scroll_y: 0.0,
            view_h: 600.0,
            running: false,
            table: None,
            view: TableView::default(),
            filter: String::new(),
            order: None,
            sql: sql.to_string(),
            selected: None,
            edit: String::new(),
            inserting: None,
            confirm_delete: false,
            import: None,
            run: 0,
            user_run: None,
            stop: None,
            reading_columns: false,
            ran_on: Default::default(),
            typed: false,
            top: 0.0,
            insert_error: None,
            can_more: false,
            load: Load::Fresh,
            asked: 0,
            hold: false,
            show_sql: true,
            editing: None,
            pending: BTreeMap::new(),
            last_click: None,
            anchor: None,
            panel: false,
            record: false,
            total: None,
            find: String::new(),
            browse: Browse::default(),
            count_gen: 0,
            changed: None,
            said: None,
            queue: Default::default(),
            script: None,
        });
        self.active = id;
        id
    }

    /// A connection was picked in the sidebar. A tab belongs to the connection it was made on, so its SQL cannot end up
    /// running somewhere else: only a tab without one (or the hidden placeholder) takes it, a new tab does otherwise.
    pub(crate) fn bind_session(&mut self, tab: u64, name: &str) {
        self.wanted = None;
        let home = self.home;
        let Some(t) = self.tab(tab).filter(|t| t.session.as_deref() != Some(name)) else { return };
        if !home && (t.session.is_some() || t.table.is_some()) {
            let own = t.session.clone().unwrap_or_else(|| "another connection".into());
            self.status = format!("This tab belongs to {}; a new tab (Ctrl+T) uses {}", self.conn_title(&own), self.conn_title(name));
            self.wanted = Some(name.to_string());
            return;
        }
        // Without the result of the connection before, if that was deleted.
        t.session = Some(name.to_string());
        t.result = None;
        t.selected = None;
        t.editing = None;
        t.pending.clear();
    }

    /// A saved connection got another name, or was deleted (None): its tabs follow, those of its databases too.
    pub(crate) fn move_tabs(&mut self, from: &str, to: Option<&str>) {
        for t in &mut self.tabs {
            let Some(s) = t.session.as_deref().filter(|s| !self.saved.iter().any(|c| c.name == *s)) else { continue };
            if let Some(db) = s.strip_prefix(from).filter(|r| r.is_empty() || r.starts_with(" / ")) {
                t.session = to.map(|to| format!("{to}{db}"));
            }
        }
    }

    pub(crate) fn tab(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    pub(crate) fn active_tab(&self) -> &Tab {
        self.tabs.iter().find(|t| t.id == self.active).unwrap_or(&self.tabs[0])
    }
}
