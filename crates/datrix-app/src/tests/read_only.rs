//! Read-only and production connections.

use super::{Window, browsing, rows, send};
use crate::app::{App, Msg};
use crate::connections::ConnectionsMsg;
use crate::editor::EditorMsg;
use crate::menu::{MenuMsg, Target};
use crate::objects::ObjectsMsg;
use crate::results::ResultsMsg;
use crate::results::edits::EditsMsg;
use crate::results::transfer::TransferMsg;
use crate::sessions::Session;
use datrix_application::read_only;
use datrix_core::{Capabilities, ConnectionConfig, Dialect, OPT_ENVIRONMENT, OPT_READ_ONLY};
use std::sync::{Arc, Mutex};

/// Table `t` open on the saved connection `m`, which has these options.
fn saved(options: &[(&str, &str)]) -> App {
    let mut app = browsing(&["CREATE TABLE t(a INTEGER PRIMARY KEY)", "INSERT INTO t VALUES (1), (2)"], "t");
    app.saved.push(ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: options.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() });
    if app.saved[0].read_only() {
        let s = app.sessions.remove(0);
        let Ok(db) = Arc::try_unwrap(s.conn) else { panic!("the connection is in use") };
        let conn = read_only::wrap(db.into_inner().unwrap().db, "SQL", Capabilities::for_driver("sqlite"), Dialect::Ansi);
        app.sessions.push(Session { conn: Arc::new(Mutex::new(crate::sessions::Held::new(conn))), ..s });
    }
    app
}

fn run(app: &mut App, sql: &str, how: EditorMsg) {
    app.active = app.add_tab("q".into(), sql, Some("m".into()));
    send(app, Msg::Editor(how));
}

fn error(app: &App) -> String {
    match &app.active_tab().result {
        Some(Err(e)) => e.clone(),
        other => panic!("no error: {other:?}"),
    }
}

#[test]
fn a_read_only_connection_takes_no_change() {
    let mut app = saved(&[(OPT_READ_ONLY, "on")]);
    let table = app.active;
    send(&mut app, Msg::Results(ResultsMsg::SelectCell(0, 0)));
    send(&mut app, Msg::Results(ResultsMsg::SelectCell(0, 0))); // a double click
    assert!(app.active_tab().editing.is_none());
    for m in [EditsMsg::StartEdit, EditsMsg::EditKey, EditsMsg::NullSel, EditsMsg::PasteText(Some("9".into())), EditsMsg::StartInsert, EditsMsg::DuplicateRow, EditsMsg::DeleteRow, EditsMsg::DeleteRow] {
        app.status.clear();
        send(&mut app, Msg::Edits(m.clone()));
        let t = app.active_tab();
        assert!(t.editing.is_none() && t.pending.is_empty() && t.inserting.is_none() && !t.confirm_delete, "{m:?}");
        assert!(app.status.contains("read-only"), "{m:?}: {}", app.status);
    }
    for m in [Msg::Transfer(TransferMsg::ImportTable("m".into(), "t".into())), Msg::Objects(ObjectsMsg::KeyRun("m".into(), "DEL a".into()))] {
        assert!(app.locked(&m) && app.locked(&Msg::Menu(MenuMsg::Ask(String::new(), "Yes", Box::new(m.clone())))), "{m:?}");
    }
    // The view with the buttons off, and with the cell menu open.
    let mut w = Window::open();
    w.frames(&mut app, 0.0, vec![]);
    send(&mut app, Msg::Menu(MenuMsg::Open(Target::Cell(0, 0))));
    w.frames(&mut app, 0.0, vec![]);

    run(&mut app, "DELETE FROM t", EditorMsg::Run);
    assert!(error(&app).contains("read-only") && app.confirm.is_none());
    // Not even the part of a script before the write.
    run(&mut app, "SELECT 1; DELETE FROM t", EditorMsg::RunScript);
    assert!(error(&app).contains("read-only"));
    // Past every check of the UI, the connection still refuses.
    let id = app.active;
    send(&mut app, Msg::Editor(EditorMsg::RunConfirmed(id, "DELETE FROM t".into())));
    assert!(error(&app).contains("read-only"));
    run(&mut app, "SELECT a FROM t ORDER BY a", EditorMsg::Run);
    assert_eq!(rows(&app), ["1", "2"]);
    app.active = table;
    assert_eq!(rows(&app), ["1", "2"]);
}

#[test]
fn production_names_the_connection_before_a_change() {
    let mut app = saved(&[(OPT_ENVIRONMENT, "prod")]);
    run(&mut app, "DELETE FROM t WHERE a = 1", EditorMsg::Run);
    assert!(app.confirm.as_ref().unwrap().text.contains("'m' is a production connection"));
    send(&mut app, Msg::Menu(MenuMsg::ConfirmNo));
    run(&mut app, "SELECT a FROM t ORDER BY a", EditorMsg::Run);
    assert!(app.confirm.is_none());
    assert_eq!(rows(&app), ["1", "2"]);
    run(&mut app, "SELECT 1; DELETE FROM t WHERE a = 1; SELECT a FROM t", EditorMsg::RunScript);
    assert!(app.confirm.is_some());
    send(&mut app, Msg::Menu(MenuMsg::ConfirmYes));
    assert!(app.confirm.is_none(), "a script asks once");
    assert_eq!(rows(&app), ["2"]);

    let mut app = saved(&[(OPT_ENVIRONMENT, "test")]);
    run(&mut app, "DELETE FROM t WHERE a = 1", EditorMsg::Run);
    assert!(app.confirm.is_none());
}

#[test]
fn the_form_saves_the_guard_and_a_new_mode_closes_the_session() {
    let dir = std::env::temp_dir().join(format!("datrix-read-only-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut app = saved(&[("path", ":memory:")]);
    app.store = Some(datrix_store::Store::new(dir.join("connections.json"), datrix_store::OsKeyring));
    let edit = |app: &mut App| {
        send(app, Msg::Connections(ConnectionsMsg::EditConn("m".into())));
        send(app, Msg::Connections(ConnectionsMsg::FormToggle(OPT_READ_ONLY.into(), true)));
        send(app, Msg::Connections(ConnectionsMsg::FormField(OPT_ENVIRONMENT.into(), "prod".into())));
    };
    edit(&mut app);
    Window::open().frames(&mut app, 0.0, vec![]);
    app.sessions[0].pending = true;
    send(&mut app, Msg::Connections(ConnectionsMsg::FormSave));
    assert!(app.form.as_ref().is_some_and(|f| matches!(&f.note, Some(Err(e)) if e.contains("uncommitted"))));
    assert!(!app.saved[0].read_only());
    app.sessions[0].pending = false;
    send(&mut app, Msg::Connections(ConnectionsMsg::FormSave));
    assert!(app.form.is_none() && app.sessions.is_empty() && app.status.contains("connect again"), "{}", app.status);
    let kept = app.store.as_ref().unwrap().list().unwrap();
    assert!(kept[0].read_only() && kept[0].environment() == datrix_core::Environment::Prod);
    let _ = std::fs::remove_dir_all(&dir);

    // Connecting with that setting gives a guarded connection.
    app.store = None;
    send(&mut app, Msg::Sessions(crate::sessions::SessionsMsg::Connect("m".into())));
    let r = app.sessions[0].conn.lock().unwrap().execute("CREATE TABLE x(a INT)", 1);
    assert!(r.unwrap_err().to_string().contains("read-only"));
}

#[test]
fn a_password_typed_in_the_url_replaces_the_clear_request() {
    let mut app = saved(&[]);
    app.saved[0].driver = "jdbc".into();
    send(&mut app, Msg::Connections(ConnectionsMsg::EditConn("m".into())));
    let typed = |app: &mut App, url: &str| {
        app.form.as_mut().unwrap().clear_pw = true;
        send(app, Msg::Connections(ConnectionsMsg::FormField("url".into(), url.into())));
        app.form.as_ref().unwrap().clear_pw
    };
    assert!(typed(&mut app, "jdbc:x://h/d"), "another host keeps the request");
    assert!(!typed(&mut app, "jdbc:x://h/d?password=new"));
}
