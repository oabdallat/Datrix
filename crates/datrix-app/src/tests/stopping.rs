//! Stop: it reaches the statement, and the app knows afterwards whether the transaction is still open.

use super::history::Kept;
use super::safety::{also_connected, editor, mortal, run};
use super::dialogs::Saving;
use super::{finish, rows, send};
use crate::app::{App, Msg};
use crate::connections::ConnectionsMsg as C;
use crate::editor::EditorMsg;
use crate::results::ResultsMsg;
use crate::sessions::{Held, Session, SessionsMsg, take};
use datrix_core::{Canceller, ColumnInfo, Connection, Result, ResultSet, TableInfo};
use crate::tabs::TabsMsg;
use crate::tabs::model::Load;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Whatever state Stop left, a DELETE in manual mode is not committed behind the user's back.
fn nothing_autocommits(app: &mut App) {
    run(app, "DELETE FROM t");
    run(app, "DELETE FROM t");
    send(app, Msg::Sessions(SessionsMsg::Rollback("m".into())));
    run(app, "SELECT a FROM t ORDER BY a");
    assert_eq!(rows(app), ["1", "2"], "{}", app.status);
}

#[test]
fn a_connection_reopened_by_something_else_does_not_autocommit() {
    let mut app = mortal("x");
    app.sessions[0].manual = true;
    run(&mut app, "DELETE FROM t");
    app.sessions[0].cancel.clone().unwrap()(); // Stop, while the sidebar was reading
    drop(take(&app.sessions[0].conn.clone()).unwrap()); // the next read opens it again
    nothing_autocommits(&mut app);
}

#[test]
fn a_stopped_write_on_sqlite_takes_its_transaction_with_it() {
    let mut app = editor("x");
    app.sessions[0].manual = true;
    let interrupt = app.sessions[0].conn.lock().unwrap().canceller();
    app.sessions[0].cancel = interrupt;
    run(&mut app, "DELETE FROM t");
    let id = app.active;
    let forever = "INSERT INTO t WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT x FROM c";
    let running = app.update(Msg::Editor(EditorMsg::RunConfirmed(id, forever.into())));
    std::thread::sleep(Duration::from_millis(100));
    send(&mut app, Msg::Editor(EditorMsg::CancelRun));
    finish(&mut app, running);
    assert!(!app.sessions[0].pending && app.status.contains("rolled back"), "{}", app.status);
    nothing_autocommits(&mut app);
}

/// Takes a moment before "sleep" can be cancelled, as when the request is still on its way to the server.
/// `aborts`: its transaction is then good for nothing but ROLLBACK, and it reports no error, like PostgreSQL through JDBC.
struct Late {
    db: Box<dyn Connection>,
    stop: Arc<AtomicBool>,
    aborts: bool,
    aborted: bool,
}

/// [`editor`] on a [`Late`] connection.
fn late(aborts: bool) -> App {
    let mut app = editor("x");
    let s = app.sessions.remove(0);
    let Ok(db) = Arc::try_unwrap(s.conn) else { panic!("the connection is in use") };
    let conn = Late { db: db.into_inner().unwrap().db, stop: Default::default(), aborts, aborted: false };
    app.sessions.push(Session { cancel: conn.canceller(), conn: Arc::new(Mutex::new(Held::new(Box::new(conn)))), ..s });
    app
}

impl Connection for Late {
    fn execute(&mut self, sql: &str, limit: usize) -> Result<ResultSet> {
        if self.aborted && sql == "SELECT 1" {
            return Err(datrix_core::Error::Query("current transaction is aborted".into()));
        }
        if !sql.contains("sleep") {
            return self.db.execute(sql, limit);
        }
        std::thread::sleep(Duration::from_millis(100));
        self.stop.store(false, Ordering::SeqCst);
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(5) {
            if self.stop.load(Ordering::SeqCst) {
                self.aborted = self.aborts;
                if self.aborts {
                    return Ok(ResultSet::default());
                }
                return Err(datrix_core::Error::Query("stopped".into()));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(ResultSet::default())
    }
    fn canceller(&self) -> Option<Canceller> {
        let stop = self.stop.clone();
        Some(Arc::new(move || stop.store(true, Ordering::SeqCst)))
    }
    fn tables(&mut self) -> Result<Vec<TableInfo>> {
        self.db.tables()
    }
    fn columns(&mut self, t: &datrix_core::TableRef) -> Result<Vec<ColumnInfo>> {
        self.db.columns(t)
    }
}

#[test]
fn stop_pressed_before_the_statement_starts_still_stops_it() {
    let mut app = late(false);
    let (id, t) = (app.active, Instant::now());
    let sleeping = app.update(Msg::Editor(EditorMsg::RunConfirmed(id, "sleep".into())));
    std::thread::sleep(Duration::from_millis(30));
    send(&mut app, Msg::Editor(EditorMsg::CancelRun));
    finish(&mut app, sleeping);
    assert!(t.elapsed() < Duration::from_secs(3), "it ran to its end: {:?}", t.elapsed());
}

#[test]
fn a_statement_left_running_by_a_disconnect_stays_in_the_history() {
    let mut k = Kept::new("left", "x");
    let id = k.app.active;
    let first = "SELECT 'first'";
    let old = k.app.update(Msg::Editor(EditorMsg::RunConfirmed(id, first.into())));
    // Its end has not reached the app when the same tab runs again on a new connection.
    send(&mut k.app, Msg::Sessions(SessionsMsg::DisconnectNow("m".into())));
    also_connected(&mut k.app, "m");
    run(&mut k.app, "SELECT 'second'");
    finish(&mut k.app, old);
    let kept: Vec<String> = k.history().into_iter().map(|e| e.sql).collect();
    assert_eq!(kept.iter().filter(|s| *s == first).count(), 1, "{kept:?}");
    assert_eq!(kept.len(), 2, "{kept:?}");
}

#[test]
fn disconnecting_asks_about_a_running_statement_and_stops_it() {
    let mut app = mortal("x");
    let id = app.active;
    let sleeping = app.update(Msg::Editor(EditorMsg::RunConfirmed(id, "sleep".into())));
    send(&mut app, Msg::Sessions(SessionsMsg::Disconnect("m".into())));
    let asked = app.confirm.take().unwrap();
    assert!(asked.text.contains("'q'") && asked.ok == "Stop and disconnect" && app.sessions.len() == 1, "{}", asked.text);
    send(&mut app, Msg::Sessions(SessionsMsg::DisconnectNow("m".into())));
    finish(&mut app, sleeping); // for ever, if it was not stopped
    assert!(app.sessions.is_empty() && !app.active_tab().running);
}

#[test]
fn stop_reaches_a_page_that_a_new_filter_replaced() {
    let mut app = late(false);
    app.active = app.tabs[0].id;
    let mut filter = |f: &str| {
        let id = app.active;
        app.tab(id).unwrap().filter = f.into();
        app.update(Msg::Results(ResultsMsg::ApplyFilter))
    };
    let slow = filter("'sleep' <> ''");
    std::thread::sleep(Duration::from_millis(50));
    let waiting = filter("");
    let t = Instant::now();
    send(&mut app, Msg::Editor(EditorMsg::CancelRun));
    finish(&mut app, slow);
    finish(&mut app, waiting);
    assert!(t.elapsed() < Duration::from_secs(3), "it ran to its end: {:?}", t.elapsed());
    assert!(!app.active_tab().running && app.status.contains("Cancelled"), "{}", app.status);
}

#[test]
fn stopping_a_scrolled_page_tells_about_the_transaction_it_took_along() {
    for load in [Load::Append(2), Load::Replace { rows: ResultSet::default(), keep_selection: true }] {
        let mut app = mortal("x");
        app.sessions[0].manual = true;
        run(&mut app, "DELETE FROM t");
        app.active = app.tabs[0].id;
        let id = app.active;
        let page = app.start_stream(id, "x".into(), "sleep".into(), load, 10);
        std::thread::sleep(Duration::from_millis(50));
        send(&mut app, Msg::Editor(EditorMsg::CancelRun));
        finish(&mut app, page);
        assert!(!app.sessions[0].pending && app.status.contains("rolled back"), "{}", app.status);
    }
}

#[test]
fn a_stop_that_reports_no_error_still_tells_the_transaction_is_broken() {
    let mut app = late(true);
    app.sessions[0].manual = true;
    app.sessions[0].dialect = Some(datrix_core::Dialect::Postgres);
    let id = app.active;
    let sleeping = app.update(Msg::Editor(EditorMsg::RunConfirmed(id, "sleep".into())));
    std::thread::sleep(Duration::from_millis(150));
    send(&mut app, Msg::Editor(EditorMsg::CancelRun));
    finish(&mut app, sleeping);
    assert!(app.status.contains("can only be rolled back"), "{}", app.status);
}

#[test]
fn stopping_a_table_that_waits_for_its_columns_leaves_an_import_alone() {
    let mut app = editor("x");
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    app.sessions[0].cancel = Some(Arc::new(move || _ = h.fetch_add(1, Ordering::SeqCst)));
    app.sessions[0].cols.clear();
    let conn = app.sessions[0].conn.clone();
    let import = conn.lock().unwrap(); // an import or a cell save has the connection
    let opening = app.update(Msg::Results(ResultsMsg::OpenTable("m".into(), "t".into())));
    assert!(app.active_tab().awaits_columns());
    send(&mut app, Msg::Editor(EditorMsg::CancelRun));
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    drop(import);
    finish(&mut app, opening);
    assert!(!app.active_tab().running && app.status == "Cancelled", "{}", app.status);
}

#[test]
fn a_connection_is_not_renamed_or_locked_while_a_statement_runs_on_it() {
    let mut t = Saving::new("running");
    t.form(C::NewConn);
    t.form(C::PickDriver("sqlite".into()));
    t.form(C::ConfirmDriver);
    t.form(C::FormName("m".into()));
    t.form(C::FormField("path".into(), ":memory:".into()));
    t.form(C::FormSave);
    let mut other = late(false);
    t.app.sessions.push(other.sessions.remove(0));
    let id = t.app.add_tab("q".into(), "sleep", Some("m".into()));
    let sleeping = t.app.update(Msg::Editor(EditorMsg::RunConfirmed(id, "sleep".into())));
    for change in [C::FormName("n".into()), C::FormToggle(datrix_core::OPT_READ_ONLY.into(), true)] {
        t.form(C::EditConn("m".into()));
        t.form(change);
        t.form(C::FormSave);
        let note = t.app.form.as_ref().and_then(|f| f.note.clone());
        assert!(matches!(&note, Some(Err(e)) if e.contains("'q'")), "{note:?} {}", t.app.status);
        assert_eq!(t.app.sessions.len(), 1);
        t.form(C::FormCancel);
    }
    let delete = Msg::Connections(C::DeleteConn("m".into()));
    t.send(Msg::Menu(crate::menu::MenuMsg::Ask("Delete?".into(), "Delete", Box::new(delete))));
    assert!(t.app.confirm.take().unwrap().text.contains("'q'"));
    send(&mut t.app, Msg::Editor(EditorMsg::CancelRun));
    finish(&mut t.app, sleeping);
}

#[test]
fn closing_a_tab_stops_what_it_runs_and_asks_first_where_that_costs_something() {
    // A statement; rows of a table; the same inside an open transaction.
    for (table, manual, asks) in [(false, false, true), (true, false, false), (true, true, true)] {
        for several in [false, true] {
            let mut app = late(false);
            app.sessions[0].manual = manual;
            let id = app.tabs[usize::from(!table)].id;
            let sleeping = app.start_stream(id, "sleep".into(), "sleep".into(), Load::Fresh, 10);
            std::thread::sleep(Duration::from_millis(50));
            let t = Instant::now();
            send(&mut app, Msg::Tabs(if several { TabsMsg::CloseTabs(vec![id]) } else { TabsMsg::CloseTab(id) }));
            let asked = app.confirm.take();
            assert_eq!((asked.is_some(), app.tab(id).is_some()), (asks, asks), "{table} {manual}");
            if let Some(c) = asked {
                assert!(c.text.contains("running") && c.text.contains("transaction") == manual, "{}", c.text);
                send(&mut app, c.then);
            }
            assert!(app.tab(id).is_none());
            finish(&mut app, sleeping);
            assert!(t.elapsed() < Duration::from_secs(3), "it ran to its end: {:?}", t.elapsed());
        }
    }
}
