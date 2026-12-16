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
use std::sync::atomic::Ordering;

#[derive(Debug, Clone)]
pub(crate) enum TabsMsg {
    CloseActive,
    NewTab,
    CloseTab(u64),
    /// Close without asking.
    CloseTabNow(u64),
    /// The connection picked in the active tab's own toolbar.
    UseSession(String),
    SelectTab(u64),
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
            TabsMsg::CloseTab(id) => match self.tabs.iter().find(|t| t.id == id) {
                Some(t) if t.typed && !t.editor.text().trim().is_empty() => {
                    let text = format!("The SQL typed in '{}' is not saved anywhere. Close the tab and lose it?", t.title);
                    self.update(Msg::Menu(MenuMsg::Ask(text, "Close tab", Box::new(Msg::Tabs(TabsMsg::CloseTabNow(id))))))
                }
                _ => self.close_tab(id),
            },
            TabsMsg::CloseTabNow(id) => self.close_tab(id),
            TabsMsg::UseSession(name) => {
                let id = self.active;
                if !self.active_tab().running {
                    self.set_session(id, &name);
                }
                Task::none()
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
        let wanted = self.wanted.take().filter(|s| self.session(s).is_some());
        if wanted.is_some() {
            self.status.clear(); // the "a new tab uses ..." hint is done
        }
        let sess = wanted.or_else(|| self.active_tab().session.clone());
        let n = if self.home { 1 } else { self.tabs.len() + 1 };
        self.add_tab(format!("Query {n}"), "", sess);
        iced::widget::operation::focus(EDITOR_ID)
    }

    fn close_tab(&mut self, id: u64) -> Task<Msg> {
        let Some(pos) = self.tabs.iter().position(|t| t.id == id) else { return Task::none() };
        if self.home {
            return Task::none(); // only the hidden placeholder is left
        }
        let mut gone = self.tabs.remove(pos);
        self.remember_unfinished(&mut gone, "The tab was closed while it ran");
        if let Some(f) = &gone.stop {
            f.store(true, Ordering::Relaxed); // a query still streaming into a closed tab stops
        }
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

    /// "New query" needs a connection: the active tab's (or the kept placeholder's) session.
    pub(crate) fn can_new_query(&self) -> bool {
        self.active_tab().session.is_some()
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
            lost_tx: false,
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

    /// A connection was picked in the sidebar: an empty or disconnected tab follows it. A tab showing a table keeps its
    /// session (its rows, keys and refresh SQL belong to it), and so does one with a script or a result, which must not
    /// end up running somewhere else.
    pub(crate) fn bind_session(&mut self, tab: u64, name: &str) {
        self.wanted = None;
        let Some(t) = self.tab(tab) else { return };
        if t.session.as_deref() == Some(name) {
            return;
        }
        let own = t.session.as_deref().unwrap_or("another connection");
        if t.table.is_some() {
            self.status = format!("This tab shows a table of {own}; a new tab (Ctrl+T) uses {name}");
        } else if t.session.is_some() && (t.result.is_some() || t.running || !t.editor.text().trim().is_empty()) {
            self.status = format!("This tab stays on {own}; a new tab (Ctrl+T) uses {name}");
        } else {
            return self.set_session(tab, name);
        }
        self.wanted = Some(name.to_string());
    }

    /// Moves a tab to a session, without the result of the one before.
    fn set_session(&mut self, tab: u64, name: &str) {
        let Some(t) = self.tab(tab).filter(|t| t.session.as_deref() != Some(name)) else { return };
        t.session = Some(name.to_string());
        t.result = None;
        t.selected = None;
        t.editing = None;
        t.pending.clear();
    }

    pub(crate) fn tab(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    pub(crate) fn active_tab(&self) -> &Tab {
        self.tabs.iter().find(|t| t.id == self.active).unwrap_or(&self.tabs[0])
    }
}
