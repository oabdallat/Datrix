//! MongoDB documents edited from a results grid. Every write names its document by `_id`, and goes through the
//! console's own path (read-only guard, confirmations): editing and inserting open a command in a tab to run, deleting
//! runs one `delete` with a filter per document.

use crate::queries::sqlsplit::{command_name, documents};
use crate::Result;
use datrix_core::{Connection, Value};
use serde_json::Value as J;

/// The collection a grid's rows are documents of: the tab ran one `find` on it (`db` from its `"$db"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub collection: String,
    pub db: Option<String>,
}

/// The collection `cmd` read, when it is one `find` command. Results of anything else (an aggregate, a reply) are not
/// documents of one collection, so they are not edited.
pub fn source(cmd: &str) -> Option<Source> {
    let docs = documents(cmd);
    let [(_, d)] = docs.as_slice() else { return None };
    if command_name(d)? != "find" {
        return None;
    }
    let v: J = serde_json::from_str(d).ok()?;
    let db = v.get("$db").and_then(J::as_str).map(String::from);
    Some(Source { collection: v.get("find")?.as_str()?.to_string(), db })
}

/// A grid cell of the `_id` column as Extended JSON for a filter: `ObjectId('...')` (as the driver shows one) is an
/// ObjectId, a number a number, a document's JSON a document, anything else a string. None for a NULL or a blob.
///
/// shortcut: an `_id` that is a date or binary shows as text and is matched as a string, so its write finds nothing
/// (and says so); read the type from the driver if such keys come up.
pub fn id_json(v: &Value) -> Option<String> {
    match v {
        Value::Null | Value::Blob(_) => None,
        Value::Int(i) => Some(i.to_string()),
        Value::Float(f) => serde_json::Number::from_f64(*f).map(|n| n.to_string()),
        Value::Text(s) => {
            let hex = s.strip_prefix("ObjectId('").and_then(|r| r.strip_suffix("')"));
            if let Some(h) = hex.filter(|h| h.len() == 24 && h.chars().all(|c| c.is_ascii_hexdigit())) {
                return Some(format!(r#"{{"$oid": "{h}"}}"#));
            }
            if s.starts_with('{') && serde_json::from_str::<serde_json::Map<String, J>>(s).is_ok() {
                return Some(s.clone());
            }
            Some(quote(s))
        }
    }
}

fn quote(s: &str) -> String {
    J::String(s.to_string()).to_string()
}

/// `, "$db": "..."` when the source names its database.
fn db(s: &Source) -> String {
    s.db.as_deref().map(|d| format!(r#", "$db": {}"#, quote(d))).unwrap_or_default()
}

/// Reads one document as Extended JSON that writes its types back (`_id` and `document` columns).
pub fn read_command(s: &Source, id: &str) -> String {
    format!(r#"{{"find": {}{}, "filter": {{"_id": {id}}}, "limit": 1, "$datrix": "json"}}"#, quote(&s.collection), db(s))
}

/// A tab's text that replaces the document `id` with `body` (its fields without `_id`) when run.
pub fn edit_text(s: &Source, id: &str, body: &str) -> String {
    format!(
        "// Change the fields, then run this (Ctrl+Enter) to save the document. It replaces the whole document; _id stays.\n\
         {{\"update\": {}{}, \"updates\": [{{\"q\": {{\"_id\": {id}}}, \"u\": {body}}}]}}",
        quote(&s.collection),
        db(s)
    )
}

/// A tab's text that inserts a new document with `fields` (the grid's columns, `_id` left out) set to null.
pub fn insert_text(s: &Source, fields: &[String]) -> String {
    let body: Vec<String> = fields.iter().filter(|f| *f != "_id").map(|f| format!("  {}: null", quote(f))).collect();
    let body = if body.is_empty() { "{}".to_string() } else { format!("{{\n{}\n}}", body.join(",\n")) };
    format!(
        "// Fill in the fields, then run this (Ctrl+Enter). Without an _id the server makes one.\n\
         {{\"insert\": {}{}, \"documents\": [{body}]}}",
        quote(&s.collection),
        db(s)
    )
}

/// One `delete` for the documents `ids` (Extended JSON), each at most once.
pub fn delete_command(s: &Source, ids: &[String]) -> String {
    let deletes: Vec<String> = ids.iter().map(|id| format!(r#"{{"q": {{"_id": {id}}}, "limit": 1}}"#)).collect();
    format!(r#"{{"delete": {}{}, "deletes": [{}]}}"#, quote(&s.collection), db(s), deletes.join(", "))
}

/// Deletes the documents `ids`. Fails, saying how many went, unless every one of them was there to delete.
pub fn delete(conn: &mut dyn Connection, s: &Source, ids: &[String]) -> Result<()> {
    let rs = conn.execute(&delete_command(s, ids), 100)?;
    match rs.affected {
        Some(n) if n == ids.len() as u64 => Ok(()),
        Some(n) => Err(format!("{n} of {} documents deleted: the others were not there any more", ids.len()).into()),
        // A write error comes back as rows instead of a count.
        None => Err(rs.rows.first().map(|r| r.iter().map(Value::to_string).collect::<Vec<_>>().join(": ")).unwrap_or_else(|| "the server did not say what it deleted".into()).into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use datrix_core::{ColumnInfo, DbObject, ResultSet, TableInfo, TableRef};

    fn people() -> Source {
        Source { collection: "people".into(), db: None }
    }

    #[test]
    fn only_one_find_has_a_source() {
        assert_eq!(source(r#"{"find": "people", "filter": {}}"#), Some(people()));
        assert_eq!(source("// all\n{\"find\": \"a\\\"b\",\n \"$db\": \"other\"}").unwrap(), Source { collection: "a\"b".into(), db: Some("other".into()) });
        for not in [r#"{"aggregate": "people", "pipeline": []}"#, r#"{"find": "a"} {"find": "b"}"#, r#"{"find": 1}"#, "{\"find\": \"a\"", ""] {
            assert_eq!(source(not), None, "{not}");
        }
    }

    #[test]
    fn a_grid_id_keeps_its_type() {
        let t = |s: &str| id_json(&Value::Text(s.into()));
        assert_eq!(t("ObjectId('65a1b2c3d4e5f60718293a4b')").unwrap(), r#"{"$oid": "65a1b2c3d4e5f60718293a4b"}"#);
        assert_eq!(t("65a1b2c3d4e5f60718293a4b").unwrap(), r#""65a1b2c3d4e5f60718293a4b""#, "a hex string is a string");
        assert_eq!(t("ObjectId('xyz')").unwrap(), r#""ObjectId('xyz')""#);
        assert_eq!(t(r#"{"a":1}"#).unwrap(), r#"{"a":1}"#);
        assert_eq!(t("{not json").unwrap(), r#""{not json""#);
        assert_eq!(t("say \"hi\"").unwrap(), r#""say \"hi\"""#);
        assert_eq!(id_json(&Value::Int(7)).unwrap(), "7");
        assert_eq!(id_json(&Value::Float(1.5)).unwrap(), "1.5");
        assert_eq!((id_json(&Value::Null), id_json(&Value::Float(f64::NAN))), (None, None));
    }

    #[test]
    fn commands_name_the_collection_and_database() {
        let other = Source { collection: "people".into(), db: Some("hr".into()) };
        assert_eq!(read_command(&other, "7"), r#"{"find": "people", "$db": "hr", "filter": {"_id": 7}, "limit": 1, "$datrix": "json"}"#);
        assert_eq!(delete_command(&people(), &["1".into(), "2".into()]), r#"{"delete": "people", "deletes": [{"q": {"_id": 1}, "limit": 1}, {"q": {"_id": 2}, "limit": 1}]}"#);
        let edit = edit_text(&people(), "1", "{\n  \"a\": 2\n}");
        assert!(edit.ends_with("{\"update\": \"people\", \"updates\": [{\"q\": {\"_id\": 1}, \"u\": {\n  \"a\": 2\n}}]}"), "{edit}");
        let ins = insert_text(&other, &["_id".into(), "name".into(), "age".into()]);
        assert!(ins.ends_with("{\"insert\": \"people\", \"$db\": \"hr\", \"documents\": [{\n  \"name\": null,\n  \"age\": null\n}]}"), "{ins}");
        assert!(insert_text(&people(), &["_id".into()]).ends_with(r#""documents": [{}]}"#));
        // Each is one command the console runs whole.
        for t in [edit, ins] {
            assert_eq!(documents(&t).len(), 1, "{t}");
        }
    }

    /// Answers with `reply`, and records what it was sent.
    struct Fake(ResultSet, Vec<String>);
    impl Connection for Fake {
        fn execute(&mut self, sql: &str, _: usize) -> datrix_core::Result<ResultSet> {
            self.1.push(sql.into());
            Ok(self.0.clone())
        }
        fn tables(&mut self) -> datrix_core::Result<Vec<TableInfo>> {
            Ok(vec![])
        }
        fn columns(&mut self, _: &TableRef) -> datrix_core::Result<Vec<ColumnInfo>> {
            Ok(vec![])
        }
        fn objects(&mut self) -> datrix_core::Result<Vec<DbObject>> {
            Ok(vec![])
        }
    }

    #[test]
    fn a_delete_says_when_documents_were_gone() {
        let ids = ["1".to_string(), "2".to_string()];
        let mut ok = Fake(ResultSet { affected: Some(2), ..Default::default() }, vec![]);
        delete(&mut ok, &people(), &ids).unwrap();
        assert_eq!(ok.1, [delete_command(&people(), &ids)]);
        let mut gone = Fake(ResultSet { affected: Some(1), ..Default::default() }, vec![]);
        assert!(delete(&mut gone, &people(), &ids).unwrap_err().to_string().contains("1 of 2"));
        let failed = ResultSet { columns: vec!["failed write".into(), "code".into()], rows: vec![vec![Value::Text("not allowed".into()), Value::Int(13)]], ..Default::default() };
        assert!(delete(&mut Fake(failed, vec![]), &people(), &ids).unwrap_err().to_string().contains("not allowed"));
    }
}
