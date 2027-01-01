//! Running what is in the editor: a statement, a script, the next page.

use crate::app::{App, Msg};
use crate::editor::stream::ROW_LIMIT;
use crate::editor::{EditorMsg, sqlsplit};
use crate::menu::MenuMsg;
use crate::results::ResTab;
use crate::sessions::Conn;
use crate::tabs::model::Load;
use datrix_application::queries::fetch_more;
use datrix_application::read_only;
use datrix_core::Environment;
use iced::Task;
use std::sync::Arc;
use std::time::Instant;

impl App {
    /// Runs a statement the user confirmed (FLUSHALL...): (tab, statement).
    pub(super) fn run_confirmed(&mut self, id: u64, sql: String) -> Task<Msg> {
        if self.tab(id).and_then(|t| t.session.clone()).is_some_and(|s| self.refuse_busy(&s)) {
            return Task::none();
        }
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
        self.run_for_user(id, sql)
    }

    /// Runs (or explains) the selection, or the statement under the cursor.
    pub(crate) fn run(&mut self, explain: bool) -> Task<Msg> {
        self.editor.hints = None;
        let id = self.active;
        let lang = self.lang(self.active_tab().session.as_deref());
        let Some(t) = self.tab(id) else { return Task::none() };
        // The selection if there is one, else the statement under the cursor (its line, on a command console;
        // its request, on a REST console, where text without request lines is SQL; its JSON document, on a MongoDB console).
        let text = t.editor.text();
        let cur = t.editor.cursor().position;
        let rest = match lang {
            "REST" => sqlsplit::request_at(&text, cur.line),
            "JSON" => sqlsplit::document_at(&text, cur.line),
            _ => None,
        };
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
                self.status = "Explain plan is available for SQLite, DuckDB, PostgreSQL and MySQL connections".into();
                return Task::none();
            };
            sql = format!("{prefix}{}", sql.trim());
        }
        self.show_outcome();
        if self.refuse_write(id, &sql, lang) || self.refuse_move(&sql, lang) {
            return Task::none();
        }
        // Asked before the tab changes, so Cancel leaves it as it was.
        if let Some(what) = self.warning(id, &sql, lang) {
            return self.update(Msg::Menu(MenuMsg::Ask(format!("{what} Run it?"), "Run", Box::new(Msg::Editor(EditorMsg::RunConfirmed(id, sql))))));
        }
        self.update(Msg::Editor(EditorMsg::RunConfirmed(id, sql)))
    }

    /// The history covers what a run returns, so Run leaves it.
    fn show_outcome(&mut self) {
        if self.results.tab == ResTab::History {
            self.results.tab = ResTab::Results;
        }
    }

    /// True, with the reason in the tab, for text that may write on a read-only connection. (The connection refuses it
    /// too; this comes before any question, and before half a script has run.)
    fn refuse_write(&mut self, id: u64, text: &str, lang: &str) -> bool {
        let Some(sess) = self.active_tab().session.clone().filter(|s| self.read_only(Some(s))) else { return false };
        if read_only::reads(text, lang, self.dialect(&sess)) {
            return false;
        }
        self.status = read_only::REFUSED.into();
        if let Some(t) = self.tab(id).filter(|t| !t.running && t.table.is_none()) {
            t.result = Some(Err(read_only::REFUSED.into()));
        }
        true
    }

    /// True, with the reason in the status, for a `USE` or the like while cells of the connection wait to be saved: they would go to the
    /// table of the same name in the other database.
    fn refuse_move(&mut self, text: &str, lang: &str) -> bool {
        let sess = self.active_tab().session.clone();
        let d = sess.as_deref().map(|s| self.dialect(s)).unwrap_or_default();
        let Some(t) = self.tabs.iter().find(|t| t.table.is_some() && t.session == sess && (!t.pending.is_empty() || t.editing.is_some() || t.inserting.is_some())) else { return false };
        if !sqlsplit::moves(text, lang, d) {
            return false;
        }
        self.status = format!("Not run: this would send the unsaved changes in '{}' to another database. Save or cancel them first", t.title);
        true
    }

    /// What to ask before `text` runs, if anything. On a production connection the question names it.
    fn warning(&mut self, id: u64, text: &str, lang: &str) -> Option<String> {
        let what = sqlsplit::destructive(text, lang);
        let prod = self.tab(id).and_then(|t| t.session.clone()).filter(|s| self.saved_of(s).is_some_and(|c| c.environment() == Environment::Prod));
        match prod {
            Some(s) if what.is_some() || read_only::destroys(text, lang, self.dialect(&s)) => Some(format!("{} '{}' is a production connection.", what.unwrap_or("This changes or removes existing data."), self.conn_title(&s))),
            _ => what.map(str::to_string),
        }
    }

    pub(super) fn run_script(&mut self, confirmed: bool) -> Task<Msg> {
        self.editor.hints = None;
        let id = self.active;
        let lang = self.lang(self.active_tab().session.as_deref());
        let Some(t) = self.tab(id) else { return Task::none() };
        let text = t.editor.selection().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| t.editor.text());
        self.show_outcome();
        // The whole script, before its first statement runs.
        if self.refuse_write(id, &text, lang) || self.refuse_move(&text, lang) {
            return Task::none();
        }
        if let Some(what) = self.warning(id, &text, lang)
            && !confirmed
        {
            return self.update(Msg::Menu(MenuMsg::Ask(format!("{what} Run the script?"), "Run", Box::new(Msg::Editor(EditorMsg::RunScriptConfirmed)))));
        }
        let rest = match lang {
            "REST" => sqlsplit::requests(&text),
            "JSON" => sqlsplit::documents(&text),
            _ => vec![],
        };
        // A command console runs line by line, a REST console request by request, a MongoDB console document by
        // document; SQL statement by statement.
        let mut list: std::collections::VecDeque<String> = if lang == "CMD" {
            sqlsplit::commands(&text).into_iter().map(str::to_string).collect()
        } else if !rest.is_empty() {
            rest.into_iter().map(|(_, r)| r).collect()
        } else {
            sqlsplit::statements(&text).into_iter().map(|(a, b)| text[a..b].to_string()).collect()
        };
        let Some(first) = list.pop_front() else { return Task::none() };
        if self.tab(id).and_then(|t| t.session.clone()).is_some_and(|s| self.refuse_busy(&s)) {
            return Task::none();
        }
        let Some(t) = self.tab(id) else { return Task::none() };
        t.table = None;
        t.editing = None;
        t.inserting = None;
        t.total = None;
        t.count_gen += 1;
        t.script = (!list.is_empty()).then_some((0, list.len() + 1));
        t.queue = list;
        self.run_for_user(id, first)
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

    /// One connection runs one statement at a time. Another would wait unseen and run later, perhaps after the user gave
    /// up on it, so it is refused: true, with the reason in the status bar. (Pages of a table are short: those wait.)
    pub(crate) fn refuse_busy(&mut self, sess: &str) -> bool {
        let Some(conn) = self.session(sess).map(|s| Arc::as_ptr(&s.conn)) else { return false };
        let Some(t) = self.tabs.iter().find(|t| t.running && t.table.is_none() && std::ptr::addr_eq(t.ran_on.as_ptr(), conn)) else { return false };
        self.status = format!("Not run: '{}' is still running on {}. Wait for it or press Stop", t.title, self.conn_title(sess));
        true
    }

    pub(super) fn cancel_run(&mut self) -> Task<Msg> {
        let id = self.active;
        if let Some(t) = self.tab(id).filter(|t| t.awaits_columns()) {
            t.running = false; // ColumnsLoaded then leaves the tab alone
            if t.result.is_none() {
                t.result = Some(Err("Cancelled".into()));
            }
            self.status = "Cancelled".into();
        } else {
            self.status = "Cancelling...".into();
        }
        self.stop_tab(id);
        Task::none()
    }

    /// Stops what runs in a tab, on the server too. Returns its connection, which is free again once that worked.
    pub(crate) fn stop_tab(&mut self, id: u64) -> Option<Conn> {
        let t = self.tab(id)?;
        let (stop, ran_on) = (t.stop.clone(), t.ran_on.clone());
        let Some(s) = self.sessions.iter().find(|s| std::ptr::addr_eq(Arc::as_ptr(&s.conn), ran_on.as_ptr())) else {
            stop.inspect(|s| s.press());
            return None;
        };
        match (stop, &s.cancel) {
            (Some(stop), Some(c)) => stop.cancel(c),
            (Some(stop), None) => stop.press(),
            (None, _) => {}
        }
        Some(s.conn.clone())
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
        let (sql, sess) = (t.sql.clone(), t.session.clone());
        // A MongoDB find or aggregate (no $out / $merge) reads too.
        let reads = |s: &str| self.lang(Some(s)) == "JSON" && datrix_application::read_only::reads(&sql, "JSON", self.dialect(s));
        if sqlsplit::replayable(&sql) || sess.as_deref().is_some_and(reads) {
            self.run_in_tab(tab_id, sql)
        } else {
            self.status = "Not re-run: the last statement changes data. Run a SELECT to see the current rows.".into();
            Task::none()
        }
    }

    /// Runs a statement the user asked for, which the history keeps.
    pub(super) fn run_for_user(&mut self, tab_id: u64, sql: String) -> Task<Msg> {
        let started = Instant::now();
        let run = self.run_in_tab(tab_id, sql);
        if let Some(t) = self.tab(tab_id).filter(|t| t.running) {
            t.user_run = t.session.clone().map(|s| (s, started));
        }
        run
    }

    pub(crate) fn run_in_tab(&mut self, tab_id: u64, sql: String) -> Task<Msg> {
        self.start_stream(tab_id, sql.clone(), sql, Load::Fresh, ROW_LIMIT)
    }
}
