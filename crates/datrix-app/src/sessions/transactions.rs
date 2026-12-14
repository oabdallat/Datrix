//! Manual commit mode.

use crate::app::{App, Msg};
use crate::sessions::{SessionsMsg, blocking, with_conn};
use datrix_core::Dialect;
use iced::Task;

/// Statement that opens a transaction, or None when the database starts one implicitly (Oracle, Db2).
pub(crate) fn begin_sql(d: Dialect) -> Option<&'static str> {
    match d {
        Dialect::SqlServer => Some("BEGIN TRANSACTION"),
        Dialect::Fetch => None,
        _ => Some("BEGIN"),
    }
}

impl App {
    /// Toolbar: manual (true) or automatic commit for a connection.
    pub(super) fn tx_mode(&mut self, sess: String, manual: bool) -> Task<Msg> {
        let driver = self.saved_of(&sess).map(|c| c.driver.clone()).unwrap_or_default();
        if manual && self.registry.get(&driver).is_some_and(|d| !d.capabilities().transactions) {
            self.status = format!("{sess} has no transactions: every command takes effect at once");
            return Task::none();
        }
        let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess) else { return Task::none() };
        s.manual = manual;
        if !manual && s.pending {
            return self.update(Msg::Sessions(SessionsMsg::Commit(sess))); // leaving manual mode commits, like DBeaver
        }
        self.status = format!("{sess}: {} commit", if manual { "manual" } else { "auto" });
        Task::none()
    }

    pub(super) fn tx_done(&mut self, sess: String, what: &'static str, r: Result<(), String>) -> Task<Msg> {
        match r {
            Ok(()) => {
                if let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess) {
                    s.pending = false;
                }
                self.status = format!("{what} ({sess})");
            }
            Err(e) => self.status = format!("{what} failed: {e}"),
        }
        Task::none()
    }

    /// Commits or rolls back the session's open transaction, if it has one.
    pub(super) fn end_transaction(&mut self, sess: String, commit: bool) -> Task<Msg> {
        let Some(s) = self.session(&sess).filter(|s| s.pending) else { return Task::none() };
        let (what, sql) = if commit { ("Committed", "COMMIT") } else { ("Rolled back", "ROLLBACK") };
        let conn = s.conn.clone();
        Task::perform(blocking(move || with_conn(&conn, |c| c.execute(sql, 1).map(|_| ()))), move |r| Msg::Sessions(SessionsMsg::TxDone(sess.clone(), what, r)))
    }
}
