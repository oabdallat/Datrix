//! Table tabs: loading pages, filter, sort, row count and following foreign keys.

use crate::app::{App, Msg};
use crate::editor::sqlsplit;
use crate::editor::stream::MAX_ROWS;
use crate::results::{ResultsMsg, grid};
use crate::sessions::{SessionsMsg, blocking, take, with_conn_until};
use crate::tabs::model::{Browse, Load};
use datrix_application::queries::data_tools::Op;
use datrix_application::queries::{browse_table, data_tools};
use datrix_core::{ResultSet, TableRef, Value};
use iced::Task;
use iced::widget::{scrollable, text_editor};

impl App {
    pub(super) fn apply_filter(&mut self) -> Task<Msg> {
        let id = self.active;
        let Some(t) = self.tab(id).filter(|t| t.table.is_some() && t.session.is_some()) else { return Task::none() };
        t.total = None;
        t.count_gen += 1;
        if t.awaits_columns() {
            t.result = None;
            return Task::none(); // the first load picks the filter up
        }
        self.load_table(id, false)
    }

    /// Filter the table by a cell (row, column, comparison).
    pub(super) fn filter_by(&mut self, r: usize, c: usize, op: Op) -> Task<Msg> {
        let id = self.active;
        let t = self.active_tab();
        let (Some(Ok(rs)), Some(sess), Some(_)) = (&t.result, &t.session, &t.table) else { return Task::none() };
        let (Some(col), Some(v)) = (rs.columns.get(c), rs.rows.get(r).and_then(|row| row.get(c))) else { return Task::none() };
        let Some(cond) = data_tools::condition(col, v, op, self.dialect(sess)) else {
            self.status = "A binary value cannot be used in a filter".into();
            return Task::none();
        };
        let f = data_tools::and_filter(&t.filter, &cond);
        if let Some(t) = self.tab(id) {
            t.filter = f;
        }
        self.update(Msg::Results(ResultsMsg::ApplyFilter))
    }

    pub(super) fn count_rows(&mut self) -> Task<Msg> {
        let id = self.active;
        let t = self.active_tab();
        let (Some(sess), Some(table)) = (&t.session, &t.table) else { return Task::none() };
        let Some(s) = self.session(sess) else { return Task::none() };
        let (table, d, filter) = (table.clone(), self.dialect(sess), t.browse.filter.clone());
        let conn = s.conn.clone();
        let cg = t.count_gen;
        self.status = "Counting rows...".into();
        Task::perform(
            blocking(move || {
                let mut g = take(&conn)?;
                browse_table::count(g.as_mut(), &table, d, &filter).map_err(|e| e.to_string())
            }),
            move |r| Msg::Results(ResultsMsg::Counted(id, cg, r)),
        )
    }

    pub(super) fn counted(&mut self, id: u64, cg: u32, r: Result<u64, String>) -> Task<Msg> {
        if self.tab(id).is_none_or(|t| t.count_gen != cg) {
            return Task::none(); // the filter or query changed while counting
        }
        match r {
            Ok(n) => {
                self.status = format!("{n} rows match");
                if let Some(t) = self.tab(id) {
                    t.total = Some(n);
                }
            }
            Err(e) => self.status = format!("Count failed: {e}"),
        }
        Task::none()
    }

    /// Header click: none -> ascending -> descending -> none.
    pub(super) fn sort_cycle(&mut self, c: usize) -> Task<Msg> {
        let t = self.active_tab();
        let Some(Ok(rs)) = &t.result else { return Task::none() };
        let (Some(col), true) = (rs.columns.get(c).cloned(), t.table.is_some()) else { return Task::none() };
        let next = match t.order.as_ref().filter(|(o, _)| *o == col).map(|(_, d)| *d) {
            None => Some(false),
            Some(false) => Some(true),
            Some(true) => None,
        };
        self.update(Msg::Results(ResultsMsg::OrderBy(col, next)))
    }

    /// Open the row a foreign key cell points at (row, column).
    pub(super) fn follow_fk(&mut self, r: usize, c: usize) -> Task<Msg> {
        let t = self.active_tab();
        let (Some(sess), Some(table), Some(Ok(rs))) = (t.session.clone(), t.table.clone(), &t.result) else { return Task::none() };
        let Some(col) = rs.columns.get(c).cloned() else { return Task::none() };
        let Some(fk) = self.session(&sess).and_then(|s| s.fks.as_ref()).and_then(|f| f.iter().find(|k| k.table == table && k.columns.contains(&col))).cloned() else {
            return Task::none();
        };
        let d = self.dialect(&sess);
        let mut conds = vec![];
        for (from, to) in fk.columns.iter().zip(&fk.ref_columns) {
            let v = rs.columns.iter().position(|n| n == from).and_then(|i| rs.rows.get(r).and_then(|row| row.get(i)));
            match v {
                Some(Value::Null) | None => {
                    self.status = format!("{from} is NULL: nothing to follow");
                    return Task::none();
                }
                Some(v) => match data_tools::condition(to, v, Op::Eq, d) {
                    Some(cnd) => conds.push(cnd),
                    None => return Task::none(),
                },
            }
        }
        self.open_table(&sess, &fk.ref_table, &conds.join(" AND "))
    }

    /// Open a child table filtered to the rows that reference this one (row, fk index into the session list).
    pub(super) fn follow_ref(&mut self, r: usize, k: usize) -> Task<Msg> {
        let t = self.active_tab();
        let (Some(sess), Some(Ok(rs))) = (t.session.clone(), &t.result) else { return Task::none() };
        let Some(fk) = self.session(&sess).and_then(|s| s.fks.as_ref()).and_then(|f| f.get(k)).cloned() else { return Task::none() };
        let d = self.dialect(&sess);
        let mut conds = vec![];
        for (child, parent) in fk.columns.iter().zip(&fk.ref_columns) {
            let v = rs.columns.iter().position(|n| n == parent).and_then(|i| rs.rows.get(r).and_then(|row| row.get(i)));
            match v.and_then(|v| data_tools::condition(child, v, Op::Eq, d)) {
                Some(cnd) => conds.push(cnd),
                None => return Task::none(),
            }
        }
        self.open_table(&sess, &fk.table, &conds.join(" AND "))
    }

    /// Opens a table in a new tab, optionally already narrowed by a `WHERE` condition, and makes sure its
    /// columns (editing, types) and the database's foreign keys (go to referenced row) are loading.
    pub(crate) fn open_table(&mut self, sess: &str, table: &TableRef, filter: &str) -> Task<Msg> {
        if self.session(sess).is_none() {
            return Task::none();
        }
        let sql = browse_table::sql_page(table, self.dialect(sess), filter, &[], 0, browse_table::PAGE_ROWS);
        let id = self.add_tab(table.to_string(), &sql, Some(sess.to_string()));
        if let Some(t) = self.tab(id) {
            t.table = Some(table.clone());
            t.filter = filter.to_string();
            t.show_sql = false; // browsing a table: the grid gets the space, SQL is one click away
        }
        self.load_table(id, false)
    }

    /// Reads the open table tabs of a session again, with their columns.
    pub(crate) fn reload_tables(&mut self, sess: &str) -> Task<Msg> {
        if let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess) {
            s.cols.clear();
        }
        let mut ids = vec![];
        for t in self.tabs.iter_mut().filter(|t| t.table.is_some() && t.session.as_deref() == Some(sess)) {
            t.total = None;
            t.count_gen += 1;
            ids.push(t.id);
        }
        Task::batch(ids.into_iter().map(|id| self.load_table(id, true)).collect::<Vec<_>>())
    }

    /// (Re)loads a table tab, after its column list if that is not known (or no longer, after a schema change).
    /// See [`Self::read_table`] for `keep`.
    pub(crate) fn load_table(&mut self, id: u64, keep: bool) -> Task<Msg> {
        let Some(t) = self.tabs.iter().find(|t| t.id == id) else { return Task::none() };
        let Some(table) = t.table.clone() else { return Task::none() };
        let Some((sess, s)) = t.session.clone().and_then(|n| self.session(&n).map(|s| (n, s))) else {
            self.status = self.not_connected(t.session.as_deref());
            return Task::none();
        };
        if s.cols.contains_key(&table) {
            return self.read_table(id, keep);
        }
        let conn = s.conn.clone();
        let Some(t) = self.tab(id) else { return Task::none() };
        let stop = t.new_run(&conn);
        t.reading_columns = true;
        if !keep {
            t.result = None;
        }
        self.status = "Running...".into();
        let t2 = table.clone();
        let s = stop.clone();
        // Stopped, it says nothing about the table: another tab that waits for the same columns goes on waiting for its own.
        Task::perform(blocking(move || with_conn_until(&conn, &s, |c| c.columns(&t2))), move |r| {
            (r.is_ok() || !stop.pressed()).then(|| Msg::Sessions(SessionsMsg::ColumnsLoaded(sess.clone(), table.clone(), r)))
        })
        .and_then(Task::done)
    }

    /// Reads a table tab's rows from the start. With `keep` it reads as many as are shown, with the filter they
    /// were read with, and swaps them in without losing the place; otherwise the first page with the typed filter.
    pub(crate) fn read_table(&mut self, id: u64, keep: bool) -> Task<Msg> {
        let Some(t) = self.tabs.iter().find(|t| t.id == id) else { return Task::none() };
        let Some(table) = t.table.clone() else { return Task::none() };
        let d = t.session.as_deref().map(|s| self.dialect(s)).unwrap_or_default();
        let have = match &t.result {
            Some(Ok(rs)) if keep && !rs.columns.is_empty() => Some(rs.rows.len()),
            _ => None,
        };
        // With no rows to match, the filter box is what the user expects to see applied.
        let filter = if have.is_some() { t.browse.filter.clone() } else { t.filter.clone() };
        let cols = t.session.as_deref().and_then(|s| self.session(s)).and_then(|s| s.cols.get(&table));
        // A filter that brings its own ORDER BY cannot take another one.
        let key = cols.and_then(|c| browse_table::unique_key(c, d)).filter(|_| !sqlsplit::has_order_by(&filter));
        let browse = Browse { filter, order: browse_table::stable_order(t.order.as_ref(), key.as_deref()), keyed: key.is_some() };
        let page = browse_table::PAGE_ROWS;
        let n = (have.unwrap_or(0).div_ceil(page).max(1) * page).min(MAX_ROWS);
        let shown = browse_table::sql_page(&table, d, &browse.filter, &browse.order, 0, page);
        let sql = browse_table::sql_page(&table, d, &browse.filter, &browse.order, 0, n);
        let top = have.is_none() && id == self.active;
        if let Some(t) = self.tab(id) {
            t.browse = browse;
            t.confirm_delete = false;
            if keep {
                t.pending.clear();
                t.editing = None;
            } else {
                t.editor = text_editor::Content::with_text(&shown);
                t.undo = Default::default();
            }
            if have.is_none() {
                t.anchor = None;
                t.scroll_y = 0.0;
            }
        }
        let load = if have.is_some() { Load::Replace { rows: ResultSet::default(), keep_selection: false } } else { Load::Fresh };
        let run = self.start_stream(id, shown, sql, load, n);
        if top { Task::batch([run, iced::widget::operation::scroll_to(grid::BODY_ID, scrollable::AbsoluteOffset { x: None, y: Some(0.0) })]) } else { run }
    }

    /// Reads the next rows of a table tab. Without a unique key separate pages could repeat or skip rows, so
    /// there one larger query replaces the rows shown; doubling keeps the rows read in total linear.
    pub(crate) fn load_more(&mut self, id: u64) -> Task<Msg> {
        let Some(t) = self.tabs.iter().find(|t| t.id == id) else { return Task::none() };
        let (Some(table), Some(sess), Some(Ok(rs))) = (&t.table, &t.session, &t.result) else { return Task::none() };
        if t.running || !t.can_more {
            return Task::none();
        }
        let (have, b, d, shown) = (rs.rows.len(), &t.browse, self.dialect(sess), t.sql.clone());
        if !b.keyed && (!t.pending.is_empty() || t.editing.is_some()) {
            self.status = "Save or cancel the unsaved changes to load more rows".into();
            return Task::none();
        }
        let (offset, n, load) = if b.keyed {
            (have, browse_table::PAGE_ROWS.min(MAX_ROWS - have), Load::Append(have))
        } else {
            (0, (have * 2).clamp(browse_table::PAGE_ROWS, MAX_ROWS), Load::Replace { rows: ResultSet::default(), keep_selection: true })
        };
        let sql = browse_table::sql_page(table, d, &b.filter, &b.order, offset, n);
        self.start_stream(id, shown, sql, load, n)
    }
}
