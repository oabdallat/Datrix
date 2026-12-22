//! Browsing the keys of a Redis / Valkey connection.

use super::{browsing, send};
use crate::app::{App, Msg};
use crate::menu::MenuMsg;
use crate::objects::ObjectsMsg;
use crate::sidebar::tree;
use datrix_core::{ColumnInfo, ConnectionConfig, Connection, DbObject, ResultSet, TableInfo, Value};
use std::sync::{Arc, Mutex};

pub(crate) const LONG: &str = "app:configuration:MailSettings:00000000-0000-0000-0000-000000000000";

type Log = Arc<Mutex<Vec<String>>>;

/// Answers every command with one row, and lists `keys` (name, detail) in db3. Records what it was sent.
struct Fake {
    log: Log,
    keys: Vec<DbObject>,
}

impl Connection for Fake {
    fn execute(&mut self, cmd: &str, _: usize) -> datrix_core::Result<ResultSet> {
        self.log.lock().unwrap().push(cmd.to_string());
        if cmd.starts_with("FLUSHDB") {
            self.keys.clear();
            return Ok(ResultSet { affected: Some(1), ..Default::default() });
        }
        if cmd.starts_with("SCAN") {
            return Ok(ResultSet { columns: vec!["key".into(), "next cursor".into()], rows: vec![vec![Value::Text("app:a".into()), Value::Text("0".into())]], ..Default::default() });
        }
        Ok(ResultSet { columns: vec!["value".into()], rows: vec![vec![Value::Text("v".into())]], ..Default::default() })
    }
    fn tables(&mut self) -> datrix_core::Result<Vec<TableInfo>> {
        Ok(vec![])
    }
    fn columns(&mut self, _: &datrix_core::TableRef) -> datrix_core::Result<Vec<ColumnInfo>> {
        Ok(vec![])
    }
    fn objects(&mut self) -> datrix_core::Result<Vec<DbObject>> {
        self.log.lock().unwrap().push("list".into());
        let db = DbObject::new("database", "", "db3", &format!("current \u{b7} {} keys", self.keys.len()), "");
        Ok(std::iter::once(db).chain(self.keys.clone()).collect())
    }
}

/// An app connected to a fake Redis (`r`, in db3) with three keys.
pub(crate) fn keys_app() -> (App, Log) {
    let mut app = browsing(&["CREATE TABLE t(a INT)"], "t");
    app.saved.push(ConnectionConfig { name: "r".into(), driver: "redis".into(), options: Default::default() });
    let key = |name: &str, detail: &str| DbObject::new("key", "", name, detail, &format!("GET \"{name}\""));
    let log = Log::default();
    let mut conn = Fake { log: log.clone(), keys: vec![key(LONG, "string"), key("app:a", "string \u{b7} 46m"), key("b", "hash")] };
    let s = &mut app.sessions[0];
    s.name = "r".into();
    s.objects = conn.objects().unwrap();
    s.nodes = tree::default_open(&[], &s.objects);
    s.conn = Arc::new(Mutex::new(crate::sessions::Held::new(Box::new(conn))));
    log.lock().unwrap().clear();
    (app, log)
}

#[test]
fn a_key_has_one_tab_named_after_it() {
    let (mut app, log) = keys_app();
    let open = |idx| Msg::Objects(ObjectsMsg::OpenObject("r".into(), idx));
    send(&mut app, open(1));
    let (first, tabs) = (app.active, app.tabs.len());
    assert_eq!(app.active_tab().title, "MailSettings");
    send(&mut app, open(2));
    assert_eq!((app.active_tab().title.as_str(), app.tabs.len()), ("app:a", tabs + 1));
    log.lock().unwrap().clear();
    send(&mut app, open(1));
    assert_eq!((app.active, app.tabs.len()), (first, tabs + 1), "the tab it already has");
    assert_eq!(*log.lock().unwrap(), [format!("GET \"{LONG}\"")], "with the value read again");
    // A tab whose command was changed is the user's own.
    app.tab(first).unwrap().editor = iced::widget::text_editor::Content::with_text("DEL x");
    send(&mut app, open(1));
    assert_eq!(app.tabs.len(), tabs + 2);
}

#[test]
fn a_collection_has_one_tab_too() {
    let (mut app, log) = keys_app();
    let find = r#"{"find": "people", "filter": {}, "limit": 100}"#;
    app.sessions[0].objects.push(DbObject::new("collection", "", "people", "3 docs", find));
    let idx = app.sessions[0].objects.len() - 1;
    let tabs = app.tabs.len();
    send(&mut app, Msg::Objects(ObjectsMsg::OpenObject("r".into(), idx)));
    send(&mut app, Msg::Objects(ObjectsMsg::OpenObject("r".into(), idx)));
    assert_eq!((app.active_tab().title.as_str(), app.tabs.len()), ("people", tabs + 1), "a double-click opens it once");
    assert_eq!(*log.lock().unwrap(), [find, find], "and reads it again");
}

#[test]
fn flushing_asks_then_empties_the_database_the_sidebar_shows() {
    let (mut app, log) = keys_app();
    let flush = app.flush_msg("r").unwrap();
    send(&mut app, Msg::Menu(MenuMsg::Pick(Box::new(flush))));
    let text = &app.confirm.as_ref().expect("it asks").text;
    assert!(text.contains("db3") && text.contains("3 keys"), "{text}");
    assert!(log.lock().unwrap().is_empty());
    send(&mut app, Msg::Menu(MenuMsg::ConfirmYes));
    // A `SELECT` typed in the console may have moved the connection to another database.
    assert_eq!(*log.lock().unwrap(), ["SELECT 3", "FLUSHDB ASYNC", "list"]);
    assert!(!app.session("r").unwrap().objects.iter().any(|o| o.kind == "key"));
    assert_eq!(app.status, "FLUSHDB ASYNC: done");
}

#[test]
fn deleting_keys_goes_to_the_database_the_sidebar_shows() {
    let (mut app, log) = keys_app();
    send(&mut app, Msg::Objects(ObjectsMsg::KeyRun("r".into(), "UNLINK \"b\"".into())));
    assert_eq!(log.lock().unwrap()[..2], ["SELECT 3", "UNLINK \"b\""]);
    log.lock().unwrap().clear();
    send(&mut app, Msg::Objects(ObjectsMsg::CountKeys("r".into(), "app:".into())));
    assert_eq!(log.lock().unwrap()[0], "SELECT 3");
    log.lock().unwrap().clear();
    send(&mut app, Msg::Menu(MenuMsg::ConfirmYes));
    assert_eq!(log.lock().unwrap()[..2], ["SELECT 3", "UNLINK \"app:a\""]);
}

#[test]
fn every_open_database_of_the_server_is_counted_again() {
    let (mut app, log) = keys_app();
    let (other, other_log) = keys_app();
    let mut s = other.sessions.into_iter().next().unwrap();
    s.name = "r / db5".into();
    app.sessions.push(s);
    send(&mut app, Msg::Objects(ObjectsMsg::KeyRun("r / db5".into(), "UNLINK \"b\"".into())));
    assert_eq!(*other_log.lock().unwrap(), ["SELECT 3", "UNLINK \"b\"", "list"]);
    assert_eq!(*log.lock().unwrap(), ["list"], "the list of databases belongs to the first session");
}
