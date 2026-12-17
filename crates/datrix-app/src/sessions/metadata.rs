//! What a session knows of its database: tables, objects, columns and foreign keys.

use crate::app::{App, Msg};
use crate::sessions::{Listing, RETRY, SessionsMsg, blocking, objects_or_note, with_conn};
use crate::tabs::model::Tab;
use datrix_core::{ColumnInfo, TableRef};
use iced::Task;
use std::collections::BTreeSet;

impl App {
    pub(super) fn refreshed(&mut self, name: String, r: Result<Listing, String>) -> Task<Msg> {
        if let (Ok((tables, objects, note)), Some(s)) = (r, self.sessions.iter_mut().find(|s| s.name == name)) {
            if let Some(n) = note {
                self.status = n;
            }
            s.tables = tables;
            s.objects = objects;
            s.cols.clear();
            s.cols_asked.clear();
            s.fks_failed = None;
            let had_fks = s.fks.take().is_some();
            // Unfolded tables show their columns: read those again, and forget tables that are gone.
            let tables = &s.tables;
            s.open.retain(|t| tables.iter().any(|x| &x.name == t));
            // Open table tabs use the foreign keys (go to referenced row); a JOIN asks for them itself.
            let in_use = had_fks && self.tabs.iter().any(|t| t.table.is_some() && t.session.as_deref() == Some(&name));
            let fks = if in_use { self.ask_fks(&name) } else { Task::none() };
            return Task::batch([self.read_open_columns(&name), fks]);
        }
        Task::none()
    }

    /// Reads the columns of the tables unfolded in the tree or open in a tab.
    pub(super) fn read_open_columns(&self, name: &str) -> Task<Msg> {
        let Some(s) = self.session(name) else { return Task::none() };
        let tabs = self.tabs.iter().filter(|t| t.session.as_deref() == Some(name)).filter_map(|t| t.table.clone());
        let tables: BTreeSet<TableRef> = s.open.iter().cloned().chain(tabs).collect();
        Task::batch(tables.into_iter().map(|table| {
            let (conn, t, sess) = (s.conn.clone(), table.clone(), name.to_string());
            Task::perform(blocking(move || with_conn(&conn, |c| c.columns(&t))), move |r| Msg::Sessions(SessionsMsg::ColumnsLoaded(sess.clone(), table.clone(), r)))
        }))
    }

    pub(super) fn columns_loaded(&mut self, sess: String, table: TableRef, r: Result<Vec<ColumnInfo>, String>) -> Task<Msg> {
        let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess) else { return Task::none() };
        let waits = |t: &&Tab| t.awaits_columns() && t.session.as_deref() == Some(&sess) && t.table.as_ref() == Some(&table);
        let waiting: Vec<(u64, bool)> = self.tabs.iter().filter(waits).map(|t| (t.id, matches!(t.result, Some(Ok(_))))).collect();
        match r {
            Ok(c) => {
                s.cols.insert(table, c);
            }
            Err(e) => self.status = format!("Could not read columns: {e}"),
        }
        // Without the columns (an error) a table still loads, as one without a key.
        Task::batch(waiting.into_iter().map(|(id, keep)| self.read_table(id, keep)).collect::<Vec<_>>())
    }

    /// Reads the database's foreign keys (go to referenced row) once, behind a table's first rows: that can take
    /// long on a big schema, and the connection does one thing at a time.
    pub(crate) fn load_fks(&mut self, id: u64) -> Task<Msg> {
        let Some(t) = self.tabs.iter().find(|t| t.id == id && t.table.is_some() && !t.running) else { return Task::none() };
        let Some(sess) = t.session.clone() else { return Task::none() };
        self.ask_fks(&sess)
    }

    pub(crate) fn ask_fks(&mut self, sess: &str) -> Task<Msg> {
        let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess && s.fks.is_none() && s.fks_failed.is_none_or(|t| t.elapsed() >= RETRY)) else { return Task::none() };
        let sess = sess.to_string();
        s.fks = Some(vec![]); // set now so a second tab does not ask again while this one is loading
        let conn = s.conn.clone();
        Task::perform(blocking(move || with_conn(&conn, |c| c.foreign_keys())), move |r| Msg::Sessions(SessionsMsg::FksLoaded(sess.clone(), r)))
    }

    pub(crate) fn refresh(&self, name: &str) -> Task<Msg> {
        // Each database of a Redis server shows its number of keys, and one command can change several (SWAPDB, MOVE).
        if self.flavor(name) == "redis" {
            let server = self.saved_of(name).map(|c| &c.name);
            return Task::batch(self.sessions.iter().filter(|s| self.saved_of(&s.name).map(|c| &c.name) == server).map(|s| self.refresh_one(&s.name)));
        }
        self.refresh_one(name)
    }

    fn refresh_one(&self, name: &str) -> Task<Msg> {
        let Some(conn) = self.session(name).map(|s| s.conn.clone()) else { return Task::none() };
        let n = name.to_string();
        Task::perform(blocking(move || with_conn(&conn, |c| Ok({ let t = c.tables()?; let (o, n) = objects_or_note(c); (t, o, n) }))), move |r| Msg::Sessions(SessionsMsg::Refreshed(n.clone(), r)))
    }
}
