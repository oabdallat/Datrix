//! MongoDB documents edited from the results of a `find`: by `_id`, through the console's own commands.

use super::{browsing, send};
use crate::app::{App, Msg};
use crate::results::edits::EditsMsg;
use datrix_core::{ColumnInfo, ConnectionConfig, Connection, DbObject, ResultSet, TableInfo, Value};
use std::sync::{Arc, Mutex};

type Log = Arc<Mutex<Vec<String>>>;

const FIND: &str = r#"{"find": "people", "filter": {}}"#;
const ADA: &str = "ObjectId('65a1b2c3d4e5f60718293a4b')";

/// A MongoDB server with two people. Records what it was sent.
struct Fake(Log);

impl Connection for Fake {
    fn execute(&mut self, cmd: &str, _: usize) -> datrix_core::Result<ResultSet> {
        self.0.lock().unwrap().push(cmd.to_string());
        if cmd.starts_with(r#"{"delete""#) {
            // Bob (`_id` 2) was already gone.
            let gone = cmd.contains(r#""_id": 2}"#) as u64;
            return Ok(ResultSet { affected: Some(cmd.matches("\"q\"").count() as u64 - gone), ..Default::default() });
        }
        if cmd.contains(r#""$datrix": "json""#) {
            let row = vec![Value::Text(r#"{"$oid":"65a1b2c3d4e5f60718293a4b"}"#.into()), Value::Text("{\n  \"name\": \"Ada\"\n}".into())];
            return Ok(ResultSet { columns: vec!["_id".into(), "document".into()], rows: vec![row], ..Default::default() });
        }
        let rows = vec![vec![Value::Text(ADA.into()), Value::Text("Ada".into())], vec![Value::Int(2), Value::Text("Bob".into())]];
        Ok(ResultSet { columns: vec!["_id".into(), "name".into()], rows, ..Default::default() })
    }
    fn tables(&mut self) -> datrix_core::Result<Vec<TableInfo>> {
        Ok(vec![])
    }
    fn columns(&mut self, _: &datrix_core::TableRef) -> datrix_core::Result<Vec<ColumnInfo>> {
        Ok(vec![])
    }
    fn objects(&mut self) -> datrix_core::Result<Vec<DbObject>> {
        Ok(vec![])
    }
}

/// An app on a fake MongoDB connection `m`, with a tab that ran [`FIND`] and its first row selected.
fn docs_app(read_only: bool) -> (App, Log, u64) {
    let mut app = browsing(&["CREATE TABLE t(a INT)"], "t");
    let mut options = std::collections::BTreeMap::new();
    if read_only {
        options.insert(datrix_core::OPT_READ_ONLY.to_string(), "on".to_string());
    }
    app.saved.push(ConnectionConfig { name: "m".into(), driver: "mongodb".into(), options });
    let log = Log::default();
    let s = &mut app.sessions[0];
    s.name = "m".into();
    s.conn = Arc::new(Mutex::new(crate::sessions::Held::new(Box::new(Fake(log.clone())))));
    let id = app.add_tab("people".into(), FIND, Some("m".into()));
    app.active = id;
    send(&mut app, Msg::Editor(crate::editor::EditorMsg::Run));
    app.tab(id).unwrap().selected = Some((0, 1));
    log.lock().unwrap().clear();
    (app, log, id)
}

#[test]
fn deleting_documents_asks_then_names_them_by_id_and_reads_again() {
    let (mut app, log, id) = docs_app(false);
    let t = app.tab(id).unwrap();
    assert!(matches!(&t.result, Some(Ok(rs)) if rs.rows.len() == 2), "the find ran: {:?}", t.result);
    t.selected = Some((0, 0));
    send(&mut app, Msg::Edits(EditsMsg::DeleteRow));
    assert!(log.lock().unwrap().is_empty() && app.active_tab().confirm_delete, "the first click only asks");
    send(&mut app, Msg::Edits(EditsMsg::DeleteRow));
    let sent = log.lock().unwrap().clone();
    assert_eq!(sent[0], r#"{"delete": "people", "deletes": [{"q": {"_id": {"$oid": "65a1b2c3d4e5f60718293a4b"}}, "limit": 1}]}"#);
    assert_eq!(sent[1], FIND, "then the documents are read again: {sent:?}");
    assert!(app.status.starts_with("1 document deleted"), "{}", app.status);
}

#[test]
fn editing_opens_the_document_as_an_update_and_adding_as_an_insert() {
    let (mut app, log, id) = docs_app(false);
    send(&mut app, Msg::Edits(EditsMsg::EditKey));
    assert_eq!(log.lock().unwrap()[0], r#"{"find": "people", "filter": {"_id": {"$oid": "65a1b2c3d4e5f60718293a4b"}}, "limit": 1, "$datrix": "json"}"#);
    let edit = app.active_tab();
    assert!(edit.id != id && edit.title == "Edit people document");
    let text = edit.editor.text();
    assert!(text.contains("{\"update\": \"people\", \"updates\": [{\"q\": {\"_id\": {\"$oid\":\"65a1b2c3d4e5f60718293a4b\"}}, \"u\": {\n  \"name\": \"Ada\"\n}}]}"), "{text}");
    assert!(log.lock().unwrap().len() == 1, "nothing is written until the user runs it");
    app.active = id;
    send(&mut app, Msg::Edits(EditsMsg::NewDocument));
    assert!(app.active_tab().editor.text().contains("{\"insert\": \"people\", \"documents\": [{\n  \"name\": null\n}]}"));
}

#[test]
fn a_read_only_connection_changes_no_document() {
    let (mut app, log, id) = docs_app(true);
    let tabs = app.tabs.len();
    for m in [EditsMsg::EditDocument, EditsMsg::NewDocument, EditsMsg::DeleteRow, EditsMsg::DeleteRow] {
        send(&mut app, Msg::Edits(m));
    }
    assert_eq!((app.tabs.len(), app.active), (tabs, id));
    assert!(log.lock().unwrap().is_empty(), "{:?}", log.lock().unwrap());
}

#[test]
fn results_of_anything_but_a_find_are_not_documents() {
    let (mut app, _, id) = docs_app(false);
    assert!(app.doc_source(app.active_tab()).is_some());
    app.tab(id).unwrap().sql = r#"{"aggregate": "people", "pipeline": []}"#.into();
    assert!(app.doc_source(app.active_tab()).is_none());
}

#[test]
fn a_delete_that_found_some_gone_still_shows_what_is_left() {
    let (mut app, log, id) = docs_app(false);
    app.tab(id).unwrap().selected = Some((0, 0));
    app.tab(id).unwrap().anchor = Some((1, 0));
    send(&mut app, Msg::Edits(EditsMsg::DeleteRow));
    send(&mut app, Msg::Edits(EditsMsg::DeleteRow));
    let sent = log.lock().unwrap().clone();
    assert!(sent[0].starts_with(r#"{"delete""#) && sent[0].matches("\"q\"").count() == 2, "{sent:?}");
    assert_eq!(sent.get(1).map(String::as_str), Some(FIND), "the documents are read again: {sent:?}");
    assert!(app.status.starts_with("Change failed: 1 of 2 documents deleted"), "{}", app.status);
    assert!(!app.tab(id).unwrap().confirm_delete, "the next click asks again");
}
