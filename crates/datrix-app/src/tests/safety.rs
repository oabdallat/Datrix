//! What the user typed or started is not lost, moved or run behind their back.

use super::{browsing, finish, rows, send};
use crate::app::{App, Msg};
use crate::drivers::DriversMsg;
use crate::editor::EditorMsg;
use crate::menu::MenuMsg;
use crate::sessions::{Held, Session, SessionsMsg};
use crate::settings::SettingsMsg;
use crate::tabs::TabsMsg;
use datrix_core::{Canceller, ColumnInfo, Connection, Result, ResultSet, TableInfo};
use iced::widget::text_editor::{Action, Edit};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub(super) fn editor(sql: &str) -> App {
    let mut app = browsing(&["CREATE TABLE t(a INT)", "INSERT INTO t VALUES (1), (2)"], "t");
    app.add_tab("q".into(), sql, Some("m".into()));
    app
}

/// A second open connection called `name`, like the first one otherwise.
pub(super) fn also_connected(app: &mut App, name: &str) {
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
    send(&mut app, Msg::Sessions(SessionsMsg::Connect("other".into())));
    assert_eq!(app.active_tab().session.as_deref(), Some("m"));
    assert!(app.status.contains("other"), "{}", app.status);
    // A new tab takes the connection that was clicked, and is as loyal to it, even while it is empty.
    send(&mut app, Msg::Tabs(TabsMsg::NewTab));
    assert_eq!(app.active_tab().session.as_deref(), Some("other"));
    send(&mut app, Msg::Sessions(SessionsMsg::Connect("m".into())));
    assert_eq!(app.active_tab().session.as_deref(), Some("other"));
    // With every tab closed there is nothing to be loyal to.
    let ids = app.tabs.iter().map(|t| t.id).collect();
    send(&mut app, Msg::Tabs(TabsMsg::CloseTabsNow(ids)));
    send(&mut app, Msg::Sessions(SessionsMsg::Connect("m".into())));
    send(&mut app, Msg::Tabs(TabsMsg::NewTab));
    assert_eq!(app.active_tab().session.as_deref(), Some("m"));
}

#[test]
fn a_tab_waits_for_its_connection_to_come_back() {
    let mut app = editor("SELECT a FROM t");
    let tab = app.active;
    also_connected(&mut app, "other");
    send(&mut app, Msg::Sessions(SessionsMsg::DisconnectNow("m".into())));
    assert!(!app.can_new_query());
    send(&mut app, Msg::Sessions(SessionsMsg::Connect("other".into())));
    send(&mut app, Msg::Editor(EditorMsg::Run));
    assert!(matches!(&app.active_tab().result, Some(Err(e)) if e.starts_with("Not connected to m")));
    super::Window::open().frames(&mut app, 0.0, vec![]); // with its Connect button
    also_connected(&mut app, "m");
    app.sessions[1].conn.lock().unwrap().execute("CREATE TABLE t(a INT)", 1).unwrap();
    send(&mut app, Msg::Editor(EditorMsg::Run));
    assert!(matches!(&app.active_tab().result, Some(Ok(_))), "{}", app.status);
    assert_eq!((app.active, app.active_tab().session.as_deref()), (tab, Some("m")));
}

#[test]
fn a_run_on_a_closed_connection_leaves_the_new_one_alone() {
    let mut app = editor("SELECT 1; SELECT 2");
    let running = app.update(Msg::Editor(EditorMsg::RunScript));
    let old = app.active;
    send(&mut app, Msg::Sessions(SessionsMsg::DisconnectNow("m".into())));
    assert!(app.status.contains("script"), "{}", app.status);
    also_connected(&mut app, "m");
    let hit = Arc::new(AtomicBool::new(false));
    let h = hit.clone();
    app.sessions[0].cancel = Some(Arc::new(move || h.store(true, Ordering::SeqCst)));
    assert!(!app.refuse_busy("m"), "the old run does not block it");
    send(&mut app, Msg::Editor(EditorMsg::CancelRun));
    assert!(!hit.load(Ordering::SeqCst), "Stop is about the old one");
    super::finish(&mut app, running);
    assert!(!app.tab(old).unwrap().running && app.tab(old).unwrap().script.is_none());
}

#[test]
fn tabs_follow_a_renamed_connection_and_lose_a_deleted_one() {
    let mut app = editor("SELECT 1");
    app.add_tab("db".into(), "SELECT 1", Some("m / db".into()));
    app.add_tab("other".into(), "SELECT 1", Some("my".into()));
    let names = |app: &App| app.tabs.iter().skip(1).map(|t| t.session.clone().unwrap_or_default()).collect::<Vec<_>>();
    app.move_tabs("m", Some("n"));
    assert_eq!(names(&app), ["n", "n / db", "my"]);
    app.move_tabs("n", None);
    assert_eq!(names(&app), ["", "", "my"]);
}

/// A connection that dies when it is cancelled and can be opened again, as a plugin's does when its server does not stop. It sleeps on "sleep".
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
    fn closed(&self) -> bool {
        self.dead.load(Ordering::SeqCst)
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

pub(super) fn mortal(sql: &str) -> App {
    let mut app = editor(sql);
    let s = app.sessions.remove(0);
    let Ok(db) = Arc::try_unwrap(s.conn) else { panic!("the connection is in use") };
    let conn = Mortal { db: db.into_inner().unwrap().db, dead: Default::default() };
    app.sessions.push(Session { cancel: conn.canceller(), conn: Arc::new(Mutex::new(Held::new(Box::new(conn)))), ..s });
    app
}

pub(super) fn run(app: &mut App, sql: &str) {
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
    std::thread::sleep(Duration::from_millis(50)); // stopped before it starts, it would not cost the connection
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

#[test]
fn quitting_asks_about_everything_it_would_lose() {
    let quit = |app: &mut App| {
        let _ = app.update(Msg::Window(crate::window::WindowMsg::Close)); // without a question it goes on to ask the window, which a test has not
        app.confirm.take().map(|c| (c.text, c.ok))
    };
    let mut app = editor("SELECT 1");
    assert!(quit(&mut app).is_none(), "nothing typed");
    type_text(&mut app, "SELECT 2; ");
    app.tabs[0].pending.insert((0, 0), Some("7".into()));
    let (text, ok) = quit(&mut app).unwrap();
    assert!(text.contains("'q' (typed SQL)") && text.contains("'t' (cell edits)") && ok == "Quit", "{text}");
    app.sessions[0].pending = true;
    let (text, ok) = quit(&mut app).unwrap();
    assert!(text.contains("uncommitted") && text.contains("'q' (typed SQL)") && ok == "Roll back and quit", "{text}");
}

#[test]
fn quitting_stops_what_still_runs() {
    let mut app = mortal("x");
    let id = app.active;
    let sleeping = app.update(Msg::Editor(EditorMsg::RunConfirmed(id, "sleep".into())));
    let _ = app.update(Msg::Window(crate::window::WindowMsg::Close));
    let asked = app.confirm.take().unwrap().text;
    assert!(asked.contains("Still running") && asked.contains("'q'"), "{asked}");
    let _ = app.update(Msg::Window(crate::window::WindowMsg::CloseNow));
    finish(&mut app, sleeping); // for ever, if it was not stopped
    assert!(!app.active_tab().running && app.status.contains("Cancelled"), "{}", app.status);
}

/// A connection whose server stops the statement when asked, so its transaction goes on.
#[test]
fn stop_keeps_the_transaction_when_the_server_stops_the_statement() {
    let mut app = editor("x");
    app.sessions[0].manual = true;
    let interrupt = app.sessions[0].conn.lock().unwrap().canceller(); // SQLite's
    app.sessions[0].cancel = interrupt;
    run(&mut app, "DELETE FROM t");
    let id = app.active;
    let forever = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c";
    let running = app.update(Msg::Editor(EditorMsg::RunConfirmed(id, forever.into())));
    let cancel = app.sessions[0].cancel.clone().unwrap();
    std::thread::spawn(move || for _ in 0..50 { std::thread::sleep(Duration::from_millis(20)); cancel() });
    send(&mut app, Msg::Editor(EditorMsg::CancelRun));
    finish(&mut app, running);
    assert!(app.sessions[0].pending && !app.status.contains("rolled back"), "{}", app.status);
}

#[test]
fn a_stopped_first_statement_leaves_no_transaction_behind() {
    let mut app = editor("x");
    app.sessions[0].manual = true;
    let conn = app.sessions[0].conn.clone();
    let held = conn.lock().unwrap();
    let id = app.active;
    let waiting = app.update(Msg::Editor(EditorMsg::RunConfirmed(id, "DELETE FROM t".into())));
    send(&mut app, Msg::Editor(EditorMsg::CancelRun));
    drop(held);
    finish(&mut app, waiting);
    assert!(!app.sessions[0].pending, "BEGIN never ran, so the next statement has to send it");
}
