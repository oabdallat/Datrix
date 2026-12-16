//! What the user typed or started is not lost, moved or run behind their back.

use super::{browsing, finish, rows, send};
use crate::app::{App, Msg};
use crate::drivers::DriversMsg;
use crate::editor::EditorMsg;
use crate::menu::MenuMsg;
use crate::sessions::{Session, SessionsMsg};
use crate::settings::SettingsMsg;
use crate::tabs::TabsMsg;
use datrix_core::{Canceller, ColumnInfo, Connection, Result, ResultSet, TableInfo};
use iced::widget::text_editor::{Action, Edit};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn editor(sql: &str) -> App {
    let mut app = browsing(&["CREATE TABLE t(a INT)", "INSERT INTO t VALUES (1), (2)"], "t");
    app.add_tab("q".into(), sql, Some("m".into()));
    app
}

/// A second open connection called `name`, like the first one otherwise.
fn also_connected(app: &mut App, name: &str) {
    let mut other = browsing(&[], "none");
    app.sessions.push(Session { name: name.into(), ..other.sessions.remove(0) });
}

fn type_text(app: &mut App, s: &str) {
    send(app, Msg::Editor(EditorMsg::Edit(Action::Edit(Edit::Paste(Arc::new(s.to_string()))))));
}

#[test]
fn a_script_stays_on_its_connection() {
    let mut app = editor("DROP TABLE t");
    also_connected(&mut app, "other");
    let script = app.active;
    send(&mut app, Msg::Sessions(SessionsMsg::Connect("other".into())));
    assert_eq!(app.active_tab().session.as_deref(), Some("m"));
    assert!(app.status.contains("other"), "{}", app.status);
    // A new tab takes the connection that was clicked, and follows the next click while it is empty.
    send(&mut app, Msg::Tabs(TabsMsg::NewTab));
    assert_eq!(app.active_tab().session.as_deref(), Some("other"));
    send(&mut app, Msg::Sessions(SessionsMsg::Connect("m".into())));
    assert_eq!(app.active_tab().session.as_deref(), Some("m"));
    // Moving a script is something the user does in the tab itself.
    send(&mut app, Msg::Tabs(TabsMsg::SelectTab(script)));
    send(&mut app, Msg::Tabs(TabsMsg::UseSession("other".into())));
    assert_eq!(app.active_tab().session.as_deref(), Some("other"));
}

/// A connection that dies when it is cancelled and can be opened again, as every plugin's does. It sleeps on "sleep".
struct Mortal {
    db: Box<dyn Connection>,
    dead: Arc<AtomicBool>,
}

impl Connection for Mortal {
    fn execute(&mut self, sql: &str, limit: usize) -> Result<ResultSet> {
        while sql == "sleep" && !self.dead.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2));
        }
        if self.dead.load(Ordering::SeqCst) {
            return Err(datrix_core::Error::Query("plugin crashed or unreachable: Broken pipe".into()));
        }
        self.db.execute(sql, limit)
    }
    fn canceller(&self) -> Option<Canceller> {
        let dead = self.dead.clone();
        Some(Arc::new(move || dead.store(true, Ordering::SeqCst)))
    }
    fn reopen(&mut self) -> Result<bool> {
        let was = self.dead.swap(false, Ordering::SeqCst);
        if was {
            let _ = self.db.execute("ROLLBACK", 1); // what the server does with a lost connection
        }
        Ok(was)
    }
    fn tables(&mut self) -> Result<Vec<TableInfo>> {
        self.db.tables()
    }
    fn columns(&mut self, t: &datrix_core::TableRef) -> Result<Vec<ColumnInfo>> {
        self.db.columns(t)
    }
}

fn mortal(sql: &str) -> App {
    let mut app = editor(sql);
    let s = app.sessions.remove(0);
    let Ok(db) = Arc::try_unwrap(s.conn) else { panic!("the connection is in use") };
    let conn = Mortal { db: db.into_inner().unwrap(), dead: Default::default() };
    app.sessions.push(Session { cancel: conn.canceller(), conn: Arc::new(Mutex::new(Box::new(conn))), ..s });
    app
}

fn run(app: &mut App, sql: &str) {
    let id = app.active;
    send(app, Msg::Editor(EditorMsg::RunConfirmed(id, sql.into())));
}

#[test]
fn a_stopped_connection_works_again_without_its_transaction() {
    let mut app = mortal("x");
    app.sessions[0].manual = true;
    run(&mut app, "DELETE FROM t");
    assert!(app.sessions[0].pending);
    let id = app.active;
    let sleeping = app.update(Msg::Editor(EditorMsg::RunConfirmed(id, "sleep".into())));
    send(&mut app, Msg::Editor(EditorMsg::CancelRun));
    finish(&mut app, sleeping);
    assert!(!app.sessions[0].pending && app.status.contains("rolled back"), "{}", app.status);
    run(&mut app, "SELECT a FROM t ORDER BY a");
    assert_eq!(rows(&app), ["1", "2"], "the DELETE went with the connection");
    // ...and the next statement is in a new transaction, not committed at once.
    run(&mut app, "DELETE FROM t");
    send(&mut app, Msg::Sessions(SessionsMsg::Rollback("m".into())));
    run(&mut app, "SELECT a FROM t ORDER BY a");
    assert_eq!(rows(&app), ["1", "2"]);
}

#[test]
fn a_busy_connection_takes_no_second_statement() {
    let mut app = mortal("DELETE FROM t WHERE a > 0");
    let first = app.active;
    let sleeping = app.update(Msg::Editor(EditorMsg::RunConfirmed(first, "sleep".into())));
    for msg in [EditorMsg::Run, EditorMsg::RunScript] {
        send(&mut app, Msg::Editor(msg));
        assert!(app.status.contains("still running"), "{}", app.status);
    }
    // From another tab of the same connection neither.
    app.add_tab("other".into(), "DELETE FROM t WHERE a > 0", Some("m".into()));
    send(&mut app, Msg::Editor(EditorMsg::Run));
    assert!(app.status.contains("still running") && !app.active_tab().running, "{}", app.status);
    send(&mut app, Msg::Tabs(TabsMsg::SelectTab(first)));
    send(&mut app, Msg::Editor(EditorMsg::CancelRun));
    finish(&mut app, sleeping);
    run(&mut app, "SELECT a FROM t ORDER BY a");
    assert_eq!(rows(&app), ["1", "2"]);
}

#[test]
fn closing_a_tab_with_typed_sql_asks_first() {
    let mut app = editor("SELECT 1 -- made by the app");
    let (made, n) = (app.active, app.tabs.len());
    send(&mut app, Msg::Tabs(TabsMsg::CloseTab(made)));
    assert_eq!((app.tabs.len(), app.confirm.is_some()), (n - 1, false));

    send(&mut app, Msg::Tabs(TabsMsg::NewTab));
    type_text(&mut app, "SELECT 42");
    send(&mut app, Msg::Tabs(TabsMsg::CloseActive));
    assert!(app.confirm.is_some());
    send(&mut app, Msg::Menu(MenuMsg::ConfirmNo));
    assert_eq!(app.active_tab().editor.text().trim(), "SELECT 42");
    send(&mut app, Msg::Tabs(TabsMsg::CloseActive));
    send(&mut app, Msg::Menu(MenuMsg::ConfirmYes));
    assert_eq!(app.tabs.len(), n - 1);
}

#[test]
fn shortcuts_reach_only_what_is_in_front() {
    let mut app = editor("x");
    let n = app.tabs.len();
    send(&mut app, Msg::Drivers(DriversMsg::Show));
    send(&mut app, Msg::Tabs(TabsMsg::CloseActive));
    assert_eq!((app.drivers.open, app.tabs.len()), (false, n));
    send(&mut app, Msg::Settings(SettingsMsg::Show));
    send(&mut app, Msg::Tabs(TabsMsg::CloseActive));
    send(&mut app, Msg::Tabs(TabsMsg::NewTab));
    assert_eq!((app.settings.open, app.tabs.len()), (true, n));
}

#[test]
fn a_statement_stopped_while_it_waits_never_runs() {
    let mut app = mortal("x");
    let conn = app.sessions[0].conn.clone();
    let held = conn.lock().unwrap(); // something else is using the connection
    let id = app.active;
    let waiting = app.update(Msg::Editor(EditorMsg::RunConfirmed(id, "DELETE FROM t".into())));
    send(&mut app, Msg::Editor(EditorMsg::CancelRun));
    drop(held);
    finish(&mut app, waiting);
    run(&mut app, "SELECT a FROM t ORDER BY a");
    assert_eq!(rows(&app), ["1", "2"]);
}
