//! Manual commit mode.

use crate::app::{App, Msg};
use crate::sessions::{SessionsMsg, blocking};
use datrix_application::commands::transaction;
use datrix_core::Dialect;
use iced::Task;

impl App {
    /// Toolbar: manual (true) or automatic commit for a connection.
    pub(super) fn tx_mode(&mut self, sess: String, manual: bool) -> Task<Msg> {
        let driver = self.saved_of(&sess).map(|c| c.driver.clone()).unwrap_or_default();
        if manual && self.registry.get(&driver).is_some_and(|d| !d.capabilities().transactions) {
            self.status = format!("{} has no transactions: every command takes effect at once", self.conn_title(&sess));
            return Task::none();
        }
        let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess) else { return Task::none() };
        s.manual = manual;
        if !manual && s.pending {
            return self.update(Msg::Sessions(SessionsMsg::Commit(sess))); // leaving manual mode commits, like DBeaver
        }
        self.status = format!("{}: {} commit", self.conn_title(&sess), if manual { "manual" } else { "auto" });
        Task::none()
    }

    /// Before a statement the user asked for runs on `sess`: in manual mode it belongs to the user's transaction. Gives the
    /// dialect to open that transaction with, when none is open yet, and whether there is one.
    pub(crate) fn enter_tx(&mut self, sess: &str) -> (Option<Dialect>, bool) {
        let d = self.dialect(sess);
        let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess) else { return (None, false) };
        let begin = (s.manual && !s.pending).then_some(d);
        s.pending = s.manual;
        (begin, s.manual)
    }

    pub(super) fn tx_done(&mut self, sess: String, what: &'static str, r: Result<(), String>) -> Task<Msg> {
        match r {
            Ok(()) => {
                if let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess) {
                    s.pending = false;
                }
                self.status = format!("{what} ({})", self.conn_title(&sess));
            }
            Err(e) => self.status = format!("{what} failed: {e}"),
        }
        Task::none()
    }

    /// Commits or rolls back the session's open transaction, if it has one.
    pub(super) fn end_transaction(&mut self, sess: String, commit: bool) -> Task<Msg> {
        let Some(s) = self.session(&sess).filter(|s| s.pending) else { return Task::none() };
        let what = if commit { "Committed" } else { "Rolled back" };
        let (conn, d) = (s.conn.clone(), self.dialect(&sess));
        Task::perform(
            blocking(move || {
                let mut g = conn.lock().unwrap_or_else(|e| e.into_inner());
                // Gone already: there is nothing to end, only to say.
                let as_asked = g.still_in_tx() && transaction::end(g.as_mut(), d, commit).map_err(|e| e.to_string())?;
                g.tx = false;
                Ok(as_asked)
            }),
            move |r| {
                let what = if commit && matches!(r, Ok(false)) { "Not committed but rolled back, as a statement had failed or was stopped" } else { what };
                Msg::Sessions(SessionsMsg::TxDone(sess.clone(), what, r.map(|_| ())))
            },
        )
    }
}
