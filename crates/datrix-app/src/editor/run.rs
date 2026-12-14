//! Running what is in the editor: a statement, a script, the next page.

use crate::app::{App, Msg};
use crate::editor::stream::ROW_LIMIT;
use crate::editor::{EditorMsg, sqlsplit};
use crate::menu::MenuMsg;
use crate::tabs::model::Load;
use datrix_application::queries::fetch_more;
use iced::Task;
use std::sync::atomic::Ordering;

impl App {
    /// Runs a statement the user confirmed (FLUSHALL...): (tab, statement).
    pub(super) fn run_confirmed(&mut self, id: u64, sql: String) -> Task<Msg> {
        if let Some(t) = self.tab(id) {
            t.queue.clear();
            t.script = None;
            // Typed SQL is no longer the table browse: editing keys would come from the wrong table.
            t.table = None;
            t.editing = None;
            t.inserting = None;
            // Typed SQL is not the table's pages: its row count must not carry over.
            t.total = None;
            t.count_gen += 1;
        }
        self.run_in_tab(id, sql)
    }

    /// Runs (or explains) the selection, or the statement under the cursor.
    pub(crate) fn run(&mut self, explain: bool) -> Task<Msg> {
        self.editor.hints = None;
        let id = self.active;
        let lang = self.lang(self.active_tab().session.as_deref());
        let Some(t) = self.tab(id) else { return Task::none() };
        // The selection if there is one, else the statement under the cursor (its line, on a command console;
        // its request, on a REST console, where text without request lines is SQL).
        let text = t.editor.text();
        let cur = t.editor.cursor().position;
        let rest = if lang == "REST" { sqlsplit::request_at(&text, cur.line) } else { None };
        let mut sql = match t.editor.selection().filter(|s| !s.trim().is_empty()) {
            Some(sel) => sel,
            None if rest.is_some() => rest.unwrap_or_default(),
            None if lang == "CMD" => text.split('\n').nth(cur.line).unwrap_or_default().trim().to_string(),
            None => sqlsplit::at(&text, sqlsplit::offset(&text, cur.line, cur.column)).unwrap_or_default().to_string(),
        };
        if sql.trim().is_empty() {
            return Task::none();
        }
        if explain {
            let Some(prefix) = self.explain_prefix(self.active_tab().session.as_deref()) else {
                self.status = "Explain plan is available for SQLite, PostgreSQL and MySQL connections".into();
                return Task::none();
            };
            sql = format!("{prefix}{}", sql.trim());
        }
        // Asked before the tab changes, so Cancel leaves it as it was.
        if let Some(what) = sqlsplit::destructive(&sql, lang) {
            return self.update(Msg::Menu(MenuMsg::Ask(format!("{what} Run it?"), "Run", Box::new(Msg::Editor(EditorMsg::RunConfirmed(id, sql))))));
        }
        self.update(Msg::Editor(EditorMsg::RunConfirmed(id, sql)))
    }

    pub(super) fn run_script(&mut self) -> Task<Msg> {
        self.editor.hints = None;
        let id = self.active;
        let lang = self.lang(self.active_tab().session.as_deref());
        let confirmed = std::mem::take(&mut self.editor.script_confirmed);
        let Some(t) = self.tab(id) else { return Task::none() };
        let text = t.editor.selection().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| t.editor.text());
        if let Some(what) = sqlsplit::destructive(&text, lang)
            && !confirmed
        {
            return self.update(Msg::Menu(MenuMsg::Ask(format!("{what} Run the script?"), "Run", Box::new(Msg::Editor(EditorMsg::RunScriptConfirmed)))));
        }
        let Some(t) = self.tab(id) else { return Task::none() };
        let rest = if lang == "REST" { sqlsplit::requests(&text) } else { vec![] };
        // A command console runs line by line, a REST console request by request; SQL statement by statement.
        let mut list: std::collections::VecDeque<String> = if lang == "CMD" {
            sqlsplit::commands(&text).into_iter().map(str::to_string).collect()
        } else if !rest.is_empty() {
            rest.into_iter().map(|(_, r)| r).collect()
        } else {
            sqlsplit::statements(&text).into_iter().map(|(a, b)| text[a..b].to_string()).collect()
        };
        let Some(first) = list.pop_front() else { return Task::none() };
        t.table = None;
        t.editing = None;
        t.inserting = None;
        t.total = None;
        t.count_gen += 1;
        t.script = (!list.is_empty()).then_some((0, list.len() + 1));
        t.queue = list;
        self.run_in_tab(id, first)
    }

    pub(super) fn fetch_more(&mut self) -> Task<Msg> {
        let id = self.active;
        let t = self.active_tab();
        if t.table.is_some() {
            return self.load_more(id);
        }
        let Some(Ok(rs)) = &t.result else { return Task::none() };
        let (have, base, sess) = (rs.rows.len(), t.sql.clone(), t.session.clone());
        let d = sess.as_deref().map_or_else(Default::default, |s| self.dialect(s));
        let Some(page) = fetch_more::sql(&base, have, ROW_LIMIT, d) else { return Task::none() };
        self.start_stream(id, base, page, Load::Append(have), ROW_LIMIT)
    }

    pub(super) fn cancel_run(&mut self) -> Task<Msg> {
        let id = self.active;
        if let Some(t) = self.tab(id).filter(|t| t.awaits_columns()) {
            t.running = false; // ColumnsLoaded then leaves the tab alone
            if t.result.is_none() {
                t.result = Some(Err("Cancelled".into()));
            }
        }
        let t = self.active_tab();
        if let Some(f) = &t.stop {
            f.store(true, Ordering::Relaxed);
        }
        // Stops a statement that is still thinking (no rows yet); network I/O, so off-thread.
        if let Some(c) = t.session.as_deref().and_then(|n| self.session(n)).and_then(|s| s.cancel.clone()) {
            std::thread::spawn(move || c());
        }
        self.status = "Cancelling...".into();
        Task::none()
    }

    /// Re-runs the tab's last SQL to show fresh data, but only when it is a read: a DML statement is
    /// never replayed (it would repeat its effect).
    pub(crate) fn rerun(&mut self, tab_id: u64) -> Task<Msg> {
        let Some(t) = self.tab(tab_id) else { return Task::none() };
        // The rows may have changed: an exact count taken before is stale.
        t.total = None;
        t.count_gen += 1;
        if t.awaits_columns() {
            return Task::none(); // its rows are about to be read anyway
        }
        if t.table.is_some() {
            return self.load_table(tab_id, true);
        }
        let sql = t.sql.clone();
        if sqlsplit::replayable(&sql) {
            self.run_in_tab(tab_id, sql)
        } else {
            self.status = "Not re-run: the last statement changes data. Run a SELECT to see the current rows.".into();
            Task::none()
        }
    }

    pub(crate) fn run_in_tab(&mut self, tab_id: u64, sql: String) -> Task<Msg> {
        self.start_stream(tab_id, sql.clone(), sql, Load::Fresh, ROW_LIMIT)
    }
}
