//! What the user typed or started is not lost, moved or run behind their back.

use super::{browsing, finish, rows, send};
use crate::app::{App, Msg};
use crate::drivers::DriversMsg;
use crate::editor::EditorMsg;
use crate::menu::MenuMsg;
use crate::results::edits::EditsMsg;
use crate::sessions::{Held, Session, SessionsMsg};
use crate::settings::SettingsMsg;
use crate::tabs::TabsMsg;
use crate::window::WindowMsg;
use datrix_core::{Canceller, ColumnInfo, Connection, ConnectionConfig, DbObject, Result, ResultSet, TableInfo};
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

/// A saved connection `m` to a file with table `t`, its table tab and a query tab, disconnected.
fn closed(name: &str) -> (App, std::path::PathBuf) {
    let path = std::env::temp_dir().join(format!("datrix-closed-{name}-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let cfg = ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: [("path".to_string(), path.display().to_string())].into() };
    let mut db = datrix_core::Driver::connect(&datrix_sqlite::SqliteDriver, &cfg).unwrap();
    for q in ["CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT)", "INSERT INTO t VALUES (1, 'x')"] {
        db.execute(q, 1).unwrap();
    }
    let mut app = browsing(&["CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT)", "INSERT INTO t VALUES (1, 'x')"], "t");
    app.saved.push(cfg);
    send(&mut app, Msg::Sessions(SessionsMsg::DisconnectNow("m".into())));
    (app, path)
}

#[test]
fn work_on_a_closed_connection_offers_to_connect_and_goes_on() {
    let (mut app, path) = closed("run");
    let table = app.active;
    let q = app.add_tab("q".into(), "SELECT a FROM t", Some("m".into()));
    send(&mut app, Msg::Editor(EditorMsg::Run));
    assert!(app.confirm.as_ref().is_some_and(|c| !c.danger && c.text.contains("'m'")));
    super::Window::open().frames(&mut app, 0.0, vec![]);
    // Not now: nothing runs.
    send(&mut app, Msg::Window(WindowMsg::Escape));
    assert!(app.confirm.is_none() && app.sessions.is_empty() && app.active_tab().result.is_none());
    // Enter connects, and the statement runs.
    send(&mut app, Msg::Editor(EditorMsg::Run));
    send(&mut app, Msg::Window(WindowMsg::EnterKey));
    assert_eq!((app.active, rows(&app)), (q, vec!["x".to_string()]));

    // A cell edit is saved by its key, which has to be read again first.
    send(&mut app, Msg::Sessions(SessionsMsg::DisconnectNow("m".into())));
    send(&mut app, Msg::Tabs(TabsMsg::SelectTab(table)));
    app.tab(table).unwrap().pending.insert((0, 1), Some("y".into()));
    send(&mut app, Msg::Edits(EditsMsg::SaveEdits));
    send(&mut app, Msg::Menu(MenuMsg::ConfirmYes));
    assert!(app.active_tab().pending.is_empty(), "{}", app.status);
    send(&mut app, Msg::Tabs(TabsMsg::SelectTab(q)));
    send(&mut app, Msg::Editor(EditorMsg::Run));
    assert_eq!(rows(&app), ["y"]);
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_resumed_action_stays_with_its_tab() {
    let (mut app, path) = closed("moved");
    let q = app.add_tab("q".into(), "DELETE FROM t WHERE a = 'x'", Some("m".into()));
    send(&mut app, Msg::Editor(EditorMsg::Run));
    let connecting = app.update(Msg::Menu(MenuMsg::ConfirmYes));
    let other = app.add_tab("other".into(), "DELETE FROM t", Some("m".into()));
    finish(&mut app, connecting);
    assert!(app.session("m").is_some() && app.resume.is_empty());
    assert!([q, other].iter().all(|&id| app.tab(id).unwrap().result.is_none()), "{}", app.status);
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_failed_connect_says_why_in_a_dialog() {
    let (mut app, path) = closed("failed");
    let _ = std::fs::remove_file(path);
    app.saved[0].options.insert("path".into(), "/no/such/folder/x.db".into());
    app.add_tab("q".into(), "SELECT 1", Some("m".into()));
    send(&mut app, Msg::Editor(EditorMsg::Run));
    send(&mut app, Msg::Menu(MenuMsg::ConfirmYes));
    let c = app.confirm.as_ref().unwrap();
    assert_eq!((c.title.as_str(), c.ok), ("Could not connect", "Edit connection"));
    assert!(app.connecting.is_empty() && app.resume.is_empty());
}

#[test]
fn a_schema_refresh_keeps_table_tabs_editable() {
    let mut app = browsing(&["CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT)", "INSERT INTO t VALUES (1, 'x')"], "t");
    send(&mut app, Msg::Sessions(SessionsMsg::RefreshConn("m".into())));
    let id = app.active;
    app.tab(id).unwrap().pending.insert((0, 1), Some("y".into()));
    send(&mut app, Msg::Edits(EditsMsg::SaveEdits));
    assert!(app.active_tab().pending.is_empty(), "{}", app.status);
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
    /// The server ended it, on "die".
    lost: bool,
}

impl Connection for Mortal {
    fn execute(&mut self, sql: &str, limit: usize) -> Result<ResultSet> {
        while sql == "sleep" && !self.dead.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2));
        }
        if sql == "die" {
            self.dead.store(true, Ordering::SeqCst);
            self.lost = true;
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
    fn lost(&self) -> bool {
        self.lost
    }
    fn reopen(&mut self) -> Result<bool> {
        self.lost = false;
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
    make_mortal(&mut app);
    app
}

/// The first session of `app` runs on a [`Mortal`] connection from now on.
fn make_mortal(app: &mut App) {
    let s = app.sessions.remove(0);
    let Ok(db) = Arc::try_unwrap(s.conn) else { panic!("the connection is in use") };
    let conn = Mortal { db: db.into_inner().unwrap().db, dead: Default::default(), lost: false };
    app.sessions.push(Session { cancel: conn.canceller(), conn: Arc::new(Mutex::new(Held::new(Box::new(conn)))), ..s });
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
fn a_connection_the_server_closed_is_offered_again() {
    let mut app = mortal("SELECT 1");
    let (other, n) = (app.active, app.sessions.len());
    app.add_tab("q2".into(), "SELECT 2", Some("m".into()));
    run(&mut app, "die");
    assert_eq!(app.sessions.len(), n - 1, "no green dot on it");
    let c = app.confirm.as_ref().unwrap();
    assert!(c.ok == "Reconnect" && matches!(&c.then, Msg::Sessions(SessionsMsg::Reconnect(m)) if m == "m"), "it does not run the statement again");
    assert!(matches!(&app.active_tab().result, Some(Err(e)) if e.contains("plugin crashed")), "the reason stays in the tab");
    assert_eq!(app.tab(other).unwrap().session.as_deref(), Some("m"));
}

#[test]
fn a_connection_lost_behind_the_users_back_opens_no_dialog() {
    let mut app = mortal("SELECT 1");
    let _ = app.sessions[0].conn.lock().unwrap().execute("die", 1);
    send(&mut app, Msg::Sessions(SessionsMsg::FksLoaded("m".into(), Err("gone".into()))));
    assert!(app.sessions.is_empty() && app.confirm.is_none() && app.status.contains("was lost"), "{}", app.status);
}

#[test]
fn manual_commit_survives_a_lost_connection() {
    let (mut app, path) = closed("manual");
    send(&mut app, Msg::Sessions(SessionsMsg::Connect("m".into())));
    make_mortal(&mut app);
    app.sessions[0].manual = true;
    app.add_tab("q".into(), "DELETE FROM t", Some("m".into()));
    run(&mut app, "die");
    send(&mut app, Msg::Menu(MenuMsg::ConfirmYes));
    run(&mut app, "DELETE FROM t");
    send(&mut app, Msg::Sessions(SessionsMsg::Rollback("m".into())));
    run(&mut app, "SELECT a FROM t");
    assert_eq!(rows(&app), ["x"], "the DELETE could be rolled back");
    // A connection the user closes starts over, as before.
    send(&mut app, Msg::Sessions(SessionsMsg::DisconnectNow("m".into())));
    send(&mut app, Msg::Sessions(SessionsMsg::Connect("m".into())));
    assert!(!app.sessions[0].manual);
    let _ = std::fs::remove_file(path);
}

#[test]
fn what_changed_while_it_connected_is_not_run() {
    let (mut app, path) = closed("changed");
    let q = app.add_tab("q".into(), "SELECT a FROM t", Some("m".into()));
    send(&mut app, Msg::Editor(EditorMsg::Run));
    let connecting = app.update(Msg::Menu(MenuMsg::ConfirmYes));
    type_text(&mut app, "DELETE FROM t; ");
    finish(&mut app, connecting);
    assert!(app.session("m").is_some() && app.tab(q).unwrap().result.is_none() && app.status.contains("Not run"), "{}", app.status);
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_confirmed_script_does_not_confirm_the_next_one() {
    let (mut app, path) = closed("script");
    send(&mut app, Msg::Sessions(SessionsMsg::Connect("m".into())));
    app.add_tab("q".into(), "DELETE FROM t; SELECT 1", Some("m".into()));
    send(&mut app, Msg::Editor(EditorMsg::RunScript));
    assert!(app.confirm.as_ref().unwrap().text.contains("Run the script?"));
    send(&mut app, Msg::Sessions(SessionsMsg::DisconnectNow("m".into()))); // meanwhile
    send(&mut app, Msg::Menu(MenuMsg::ConfirmYes));
    assert_eq!(app.confirm.as_ref().unwrap().title, "Not connected");
    send(&mut app, Msg::Menu(MenuMsg::ConfirmNo));
    send(&mut app, Msg::Sessions(SessionsMsg::Connect("m".into())));
    send(&mut app, Msg::Editor(EditorMsg::RunScript));
    assert!(app.confirm.as_ref().is_some_and(|c| c.text.contains("Run the script?")), "{}", app.status);
    let _ = std::fs::remove_file(path);
}

#[test]
fn reconnecting_leaves_the_tab_in_front_alone() {
    let (mut app, path) = closed("front");
    send(&mut app, Msg::Sessions(SessionsMsg::Connect("m".into())));
    make_mortal(&mut app);
    also_connected(&mut app, "dev");
    let q = app.add_tab("q".into(), "x", Some("m".into()));
    let dying = app.update(Msg::Editor(EditorMsg::RunConfirmed(q, "die".into())));
    app.add_tab("dev".into(), "SELECT 1", Some("dev".into()));
    finish(&mut app, dying);
    send(&mut app, Msg::Menu(MenuMsg::ConfirmYes));
    assert!(app.session("m").is_some());
    send(&mut app, Msg::Tabs(TabsMsg::NewTab));
    assert_eq!(app.active_tab().session.as_deref(), Some("dev"));
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_lost_connection_leaves_its_other_databases_in_the_sidebar() {
    let mut app = mortal("SELECT 1");
    also_connected(&mut app, "m / sales");
    assert_eq!(app.orphans("m").count(), 0, "under the row of their server");
    run(&mut app, "die");
    assert_eq!(app.orphans("m").map(|s| s.name.as_str()).collect::<Vec<_>>(), ["m / sales"]);
}

#[test]
fn no_rows_is_not_said_before_the_end() {
    let mut app = editor("x");
    let id = app.active;
    let running = app.update(Msg::Editor(EditorMsg::RunConfirmed(id, "SELECT a FROM t WHERE a > 5".into())));
    let run = app.active_tab().run;
    let head = datrix_core::Batch { columns: vec!["a".into()], rows: vec![] };
    send(&mut app, Msg::Editor(EditorMsg::Stream(id, run, crate::editor::stream::StreamEvent::Batch(head))));
    assert!(app.active_tab().result.is_some() && app.active_tab().no_rows().is_none());
    finish(&mut app, running);
    assert_eq!(app.active_tab().no_rows(), Some("The query returned none."));
}

#[test]
fn losing_uncommitted_changes_is_always_said() {
    for dialog in [false, true] {
        let mut app = mortal("SELECT 1");
        app.sessions[0].manual = true;
        run(&mut app, "DELETE FROM t");
        if dialog {
            send(&mut app, Msg::Settings(crate::settings::SettingsMsg::Show));
        }
        let _ = app.sessions[0].conn.lock().unwrap().execute("die", 1);
        send(&mut app, Msg::Sessions(SessionsMsg::FksLoaded("m".into(), Err("gone".into()))));
        let said = app.confirm.as_ref().map_or(&app.status, |c| &c.text);
        assert!(said.contains("rolled back"), "{said}");
        assert_eq!(app.confirm.is_some(), !dialog);
    }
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

/// Rename and Drop write SQL, so a console (no tables) offers neither, even for objects a SQL database could drop.
#[test]
fn a_console_offers_no_sql_to_rename_or_drop() {
    let mut app = browsing(&["CREATE TABLE t(a INTEGER PRIMARY KEY)"], "t");
    for (driver, console) in [("redis", true), ("elastic", true), ("mongodb", true), ("postgres", false)] {
        app.saved.push(ConnectionConfig { name: driver.into(), driver: driver.into(), options: Default::default() });
        let db = DbObject::new("database", "", "other", "", "");
        assert_eq!(app.change_count(driver, &db) == 0, console, "{driver}");
    }
}

/// A DuckDB session on a file in memory, with a second one attached that has a table of the same name.
#[test]
fn use_takes_the_open_tables_along_and_waits_for_edits() {
    let cfg = ConnectionConfig { name: "m".into(), driver: "duckdb".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
    let mut db = datrix_core::Driver::connect(&datrix_duckdb::DuckDbDriver, &cfg).unwrap();
    for q in ["CREATE TABLE w(id INTEGER PRIMARY KEY, a VARCHAR)", "INSERT INTO w VALUES (1, 'first')", "ATTACH ':memory:' AS other", "CREATE TABLE other.w(id INTEGER PRIMARY KEY, a VARCHAR)", "INSERT INTO other.w VALUES (1, 'second')"] {
        db.execute(q, 1).unwrap();
    }
    let mut app = browsing(&[], "none");
    app.saved.push(cfg);
    app.sessions[0].conn = Arc::new(Mutex::new(Held::new(db)));
    app.sessions[0].dialect = Some(datrix_core::Dialect::DuckDb);
    send(&mut app, Msg::Results(crate::results::ResultsMsg::OpenTable("m".into(), "main.w".into())));
    let table = app.active;
    let shown = |app: &App| match &app.tabs.iter().find(|t| t.id == table).unwrap().result {
        Some(Ok(rs)) => rs.rows[0][1].to_string(),
        r => panic!("{r:?}"),
    };
    assert_eq!(shown(&app), "first");
    app.tab(table).unwrap().pending.insert((0, 1), Some("x".into()));
    app.add_tab("q".into(), "SET search_path = 'other.main'", Some("m".into()));
    send(&mut app, Msg::Editor(EditorMsg::Run));
    assert!(app.status.starts_with("Not run: this would send") && shown(&app) == "first", "{}", app.status);
    let t = app.tab(table).unwrap();
    t.pending.clear();
    t.total = Some(5000);
    send(&mut app, Msg::Editor(EditorMsg::Run));
    assert_eq!((shown(&app).as_str(), app.tab(table).unwrap().total), ("second", None), "{}", app.status);
    app.add_tab("q2".into(), "USE memory", Some("m".into()));
    send(&mut app, Msg::Editor(EditorMsg::Run));
    assert_eq!(shown(&app), "first", "{}", app.status);
}
