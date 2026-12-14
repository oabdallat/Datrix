//! Query and table tabs.

pub(crate) mod model;
pub(crate) mod strip;

use crate::app::{App, Msg};
use crate::editor::view::EDITOR_ID;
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
    SelectTab(u64),
    /// The wheel turned over the tab strip.
    TabWheel(iced::mouse::ScrollDelta),
}

impl App {
    pub(crate) fn update_tabs(&mut self, msg: TabsMsg) -> Task<Msg> {
        match msg {
            TabsMsg::CloseActive => {
                let id = self.active;
                self.update(Msg::Tabs(TabsMsg::CloseTab(id)))
            }
            TabsMsg::NewTab if !self.can_new_query() => Task::none(),
            TabsMsg::NewTab => self.new_tab(),
            TabsMsg::CloseTab(id) => self.close_tab(id),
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
        let gone = self.tabs.remove(pos);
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
            stop: None,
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
            queue: Default::default(),
            script: None,
        });
        self.active = id;
        id
    }

    /// Points a tab at a session. A tab showing a table keeps its session (its rows, keys and
    /// refresh SQL belong to it); any other tab drops its stale result when the session changes.
    pub(crate) fn bind_session(&mut self, tab: u64, name: &str) {
        self.wanted = None;
        let Some(t) = self.tab(tab) else { return };
        if t.session.as_deref() == Some(name) {
            return;
        }
        if t.table.is_some() {
            self.status = format!("This tab shows a table of {}; a new tab (Ctrl+T) uses {name}", t.session.as_deref().unwrap_or("another connection"));
            self.wanted = Some(name.to_string());
            return;
        }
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
