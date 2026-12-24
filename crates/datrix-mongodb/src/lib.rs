//! MongoDB through the official driver. The editor is a console of database commands written as JSON documents
//! (MongoDB Extended JSON, so `{"$oid": "..."}` is an ObjectId), one after another:
//! `{"find": "users", "filter": {"age": {"$gt": 30}}}`, `{"aggregate": "users", "pipeline": [...]}`,
//! `{"insert": "users", "documents": [...]}`. A command runs in the connection's database, or in the one its `"$db"`
//! names. `//` and `#` lines are comments. The sidebar lists databases and the current one's collections. No tables.
//!
//! `"$datrix": "json"` on a cursor command (Datrix's own, never sent to the server) returns each document as two
//! columns, `_id` and `document`, in Extended JSON that writes the same types back: the app edits documents with it.

use datrix_core::*;
use mongodb::bson::{doc, Bson, Document};
use mongodb::options::{ClientOptions, ServerAddress, Tls, TlsOptions};
use mongodb::sync::Client;
use serde_json::Value as J;
use std::time::{Duration, Instant};

pub struct MongoDriver;

/// Documents a sidebar click on a collection asks for.
const PEEK: usize = 100;
/// Commands whose reply is a cursor: their documents are the result, fetched up to the row limit.
const CURSORS: [&str; 4] = ["find", "aggregate", "listCollections", "listIndexes"];
/// Collections whose document count the sidebar asks for; one request each.
const COUNTED: usize = 200;
/// Count requests sent at once.
const POOL: usize = 10;

impl Driver for MongoDriver {
    fn id(&self) -> &'static str {
        "mongodb"
    }
    fn display_name(&self) -> &'static str {
        "MongoDB"
    }
    fn fields(&self) -> Vec<FieldSpec> {
        known_fields("mongodb")
    }
    fn connect(&self, cfg: &ConnectionConfig) -> Result<Box<dyn Connection>> {
        let o = |k: &str| cfg.options.get(k).map(|s| s.trim()).unwrap_or("");
        let conn_err = |e: mongodb::error::Error| Error::Connect(message(&e));
        let mut opts = if o("uri").is_empty() {
            let mut x = ClientOptions::default();
            let host = if o("host").is_empty() { "localhost" } else { o("host") };
            x.hosts = vec![ServerAddress::Tcp { host: host.trim_matches(['[', ']']).into(), port: Some(parse_port(o("port"), 27017)?) }];
            // One host, as typed: through an SSH tunnel the replica set's own member names do not resolve.
            x.direct_connection = Some(true);
            x.tls = (o("tls") != "off").then(|| Tls::Enabled(TlsOptions::default()));
            x
        } else {
            // A connection string carries hosts, replica set, TLS and options; `mongodb+srv://` looks them up in DNS.
            ClientOptions::parse(o("uri")).run().map_err(conn_err)?
        };
        // The user and password fields win over the connection string's, so the password can live in the keyring; its
        // authSource and authMechanism stay.
        if !o("user").is_empty() {
            let mut c = opts.credential.take().unwrap_or_default();
            c.username = Some(o("user").into());
            // The password is not trimmed: spaces may be part of it.
            c.password = cfg.options.get("password").cloned();
            if !o("auth_source").is_empty() {
                c.source = Some(o("auth_source").into());
            }
            opts.credential = Some(c);
        }
        opts.app_name = Some("Datrix".into());
        opts.connect_timeout = Some(Duration::from_secs(10));
        opts.server_selection_timeout = Some(Duration::from_secs(10));
        let db = match (o("database"), &opts.default_database) {
            ("", Some(d)) => d.clone(),
            ("", None) => "test".into(), // mongosh's default
            (d, _) => d.into(),
        };
        let client = Client::with_options(opts).map_err(conn_err)?;
        // The driver connects on first use: ping now, so a wrong host or password fails here.
        client.database(&db).run_command(doc! { "ping": 1 }).run().map_err(conn_err)?;
        Ok(Box::new(MongoConn { client, db }))
    }
}

struct MongoConn {
    client: Client,
    /// The database commands run in unless they name another (`"$db"`).
    db: String,
}

/// A server error as `CodeName: message`; other errors as the driver words them.
fn message(e: &mongodb::error::Error) -> String {
    match &*e.kind {
        mongodb::error::ErrorKind::Command(c) => format!("{}: {}", c.code_name, c.message),
        _ => e.to_string(),
    }
}

fn query_err(e: mongodb::error::Error) -> Error {
    Error::Query(message(&e))
}

/// The commands of a console: JSON objects one after another, without `//` and `#` comment lines.
fn commands(text: &str) -> Result<Vec<Document>> {
    let text: Vec<&str> = text.lines().filter(|l| !l.trim_start().starts_with("//") && !l.trim_start().starts_with('#')).collect();
    let text = text.join("\n");
    let mut out = vec![];
    for v in serde_json::Deserializer::from_str(&text).into_iter::<J>() {
        let v = v.map_err(|e| Error::Query(format!("Not a JSON command: {e}")))?;
        match Bson::try_from(v).map_err(|e| Error::Query(format!("Not MongoDB Extended JSON: {e}")))? {
            Bson::Document(d) => out.push(d),
            _ => return Err(Error::Query("Each command is a JSON object, like {\"find\": \"users\"}".into())),
        }
    }
    Ok(out)
}

/// A grid cell. Nested documents and arrays, and the rarer types, are relaxed Extended JSON text.
fn cell(b: &Bson) -> Value {
    match b {
        Bson::Null | Bson::Undefined => Value::Null,
        Bson::Int32(i) => Value::Int((*i).into()),
        Bson::Int64(i) => Value::Int(*i),
        Bson::Double(f) => Value::Float(*f),
        Bson::String(s) | Bson::Symbol(s) => Value::Text(s.clone()),
        Bson::Boolean(v) => Value::Text(v.to_string()),
        // As mongosh shows it, so a grid row's `_id` names its document (see `datrix_application::commands::documents`).
        Bson::ObjectId(id) => Value::Text(format!("ObjectId('{}')", id.to_hex())),
        Bson::DateTime(d) => Value::Text(d.try_to_rfc3339_string().unwrap_or_else(|_| d.to_string())),
        Bson::Decimal128(d) => Value::Text(d.to_string()),
        other => Value::Text(other.clone().into_relaxed_extjson().to_string()),
    }
}

/// Extended JSON that writes back the types it shows: relaxed, except that a 64-bit integer stays `$numberLong` (relaxed
/// JSON prints it as a plain number, which comes back as a 32-bit one when it is small).
fn ejson(b: Bson) -> J {
    match b {
        Bson::Int64(i) => serde_json::json!({ "$numberLong": i.to_string() }),
        Bson::Document(d) => J::Object(d.into_iter().map(|(k, v)| (k, ejson(v))).collect()),
        Bson::Array(a) => J::Array(a.into_iter().map(ejson).collect()),
        other => other.into_relaxed_extjson(),
    }
}

/// Documents for editing (`"$datrix": "json"`): the `_id` on one line, the other fields pretty-printed.
fn json_grid(docs: Vec<Document>) -> ResultSet {
    let rows = docs
        .into_iter()
        .map(|mut d| {
            let id = d.remove("_id").map_or(Value::Null, |i| Value::Text(ejson(i).to_string()));
            let body = serde_json::to_string_pretty(&ejson(Bson::Document(d))).unwrap_or_default();
            vec![id, Value::Text(body)]
        })
        .collect();
    ResultSet { columns: vec!["_id".into(), "document".into()], rows, ..Default::default() }
}

/// Documents as a grid: one column per top-level field, in the order they first appear.
fn grid(docs: &[Document]) -> ResultSet {
    let mut columns: Vec<String> = vec![];
    for k in docs.iter().flat_map(|d| d.keys()) {
        if !columns.contains(k) {
            columns.push(k.clone());
        }
    }
    let rows = docs.iter().map(|d| columns.iter().map(|c| d.get(c).map_or(Value::Null, cell)).collect()).collect();
    ResultSet { columns, rows, ..Default::default() }
}

/// A reply that is not a cursor. Writes report how many documents they changed, unless something failed: then the
/// failures (or the whole reply), not a count that hides them.
fn reply_result(name: &str, reply: &Document) -> ResultSet {
    if let Ok(errors) = reply.get_array("writeErrors") {
        let docs: Vec<Document> = errors.iter().filter_map(|e| e.as_document().cloned()).collect();
        let mut rs = grid(&docs);
        rs.columns.insert(0, "failed write".into());
        let n = reply.get("n").map_or(Value::Null, cell);
        rs.rows.iter_mut().for_each(|r| r.insert(0, Value::Text(format!("{} written before", n))));
        return rs;
    }
    let count = |k: &str| reply.get(k).and_then(Bson::as_i32).map(i64::from).or_else(|| reply.get(k).and_then(Bson::as_i64));
    let n = match name {
        "insert" | "delete" => count("n"),
        "update" => count("nModified").map(|m| m + reply.get_array("upserted").map_or(0, |u| u.len() as i64)),
        _ => None,
    };
    if let (Some(n), false) = (n, reply.contains_key("writeConcernError")) {
        return ResultSet { affected: Some(n.max(0) as u64), ..Default::default() };
    }
    if let (true, Ok(v)) = (name == "findAndModify", reply.get_document("value")) {
        return grid(std::slice::from_ref(v));
    }
    let rows = reply.iter().filter(|(k, _)| !k.starts_with('$') && !matches!(k.as_str(), "operationTime")).map(|(k, v)| vec![Value::Text(k.clone()), cell(v)]).collect();
    ResultSet { columns: vec!["field".into(), "value".into()], rows, ..Default::default() }
}

/// What a sidebar click on a collection runs.
fn peek(collection: &str) -> String {
    format!("{{\"find\": {}, \"filter\": {{}}, \"limit\": {PEEK}}}", J::String(collection.into()))
}

impl MongoConn {
    fn run(&self, mut cmd: Document, limit: usize) -> Result<ResultSet> {
        let name = cmd.keys().next().cloned().unwrap_or_default();
        if name.is_empty() || name.starts_with('$') {
            return Err(Error::Query("A command starts with its name, like {\"find\": \"users\"}; \"$db\" may follow it".into()));
        }
        let db = match cmd.remove("$db") {
            None => self.db.clone(),
            Some(Bson::String(d)) => d,
            Some(_) => return Err(Error::Query("\"$db\" is a database name, like \"$db\": \"admin\"".into())),
        };
        let json = match cmd.remove("$datrix") {
            None => false,
            Some(Bson::String(s)) if s == "json" => true,
            Some(_) => return Err(Error::Query("\"$datrix\": \"json\" shows each document as Extended JSON; nothing else goes there".into())),
        };
        let db = self.client.database(&db);
        let explain = cmd.get_bool("explain").unwrap_or(false);
        if !CURSORS.contains(&name.as_str()) || explain {
            return Ok(reply_result(&name, &db.run_command(cmd).run().map_err(query_err)?));
        }
        if name == "aggregate" && !cmd.contains_key("cursor") {
            cmd.insert("cursor", doc! {});
        }
        let mut docs = vec![];
        // Dropping the cursor before it is done kills it on the server.
        for d in db.run_cursor_command(cmd).run().map_err(query_err)? {
            docs.push(d.map_err(query_err)?);
            if docs.len() > limit {
                break;
            }
        }
        let truncated = docs.len() > limit;
        docs.truncate(limit);
        Ok(ResultSet { truncated, ..if json { json_grid(docs) } else { grid(&docs) } })
    }
}

impl Connection for MongoConn {
    /// Runs every command of the console in turn and shows the last reply.
    fn execute(&mut self, sql: &str, limit: usize) -> Result<ResultSet> {
        let start = Instant::now();
        let mut rs = ResultSet::default();
        for cmd in commands(sql)? {
            rs = self.run(cmd, limit)?;
        }
        // Cursors stop at the limit themselves; other replies (field/value rows, write errors) are cut here.
        rs.truncated |= rs.rows.len() > limit;
        rs.rows.truncate(limit);
        rs.elapsed_ms = start.elapsed().as_millis();
        Ok(rs)
    }

    fn tables(&mut self) -> Result<Vec<TableInfo>> {
        Ok(vec![])
    }

    fn columns(&mut self, _table: &TableRef) -> Result<Vec<ColumnInfo>> {
        Ok(vec![])
    }

    fn objects(&mut self) -> Result<Vec<DbObject>> {
        // A user allowed into some databases only may not list them all: show the current one anyway.
        let mut names = self.client.list_database_names().run().unwrap_or_default();
        if !names.contains(&self.db) {
            names.push(self.db.clone());
        }
        names.sort();
        let mut out: Vec<DbObject> = names.iter().map(|n| DbObject::new("database", "", n, if *n == self.db { "current" } else { "" }, "")).collect();
        let db = self.client.database(&self.db);
        // A user who may not list collections still gets the databases and tools.
        let mut colls: Vec<_> = db.list_collections().run().map(|c| c.filter_map(std::result::Result::ok).collect()).unwrap_or_default();
        colls.retain(|c| !c.name.starts_with("system."));
        colls.sort_by(|a, b| a.name.cmp(&b.name));
        let is_view = |c: &mongodb::results::CollectionSpecification| c.collection_type == mongodb::results::CollectionType::View;
        // One count request per collection, POOL at a time (the driver's default pool size), for the first COUNTED.
        let mut counts: Vec<String> = vec![];
        for chunk in colls.iter().take(COUNTED).collect::<Vec<_>>().chunks(POOL) {
            counts.extend(std::thread::scope(|s| {
                let count = |c: &mongodb::results::CollectionSpecification| db.collection::<Document>(&c.name).estimated_document_count().run().map(|n| format!("{n} docs")).unwrap_or_default();
                let hs: Vec<_> = chunk.iter().map(|c| s.spawn(move || if is_view(c) { String::new() } else { count(c) })).collect();
                hs.into_iter().map(|h| h.join().unwrap_or_default()).collect::<Vec<_>>()
            }));
        }
        counts.resize(colls.len(), String::new());
        for (c, count) in colls.iter().zip(counts) {
            let detail = if is_view(c) { "view".to_string() } else { count };
            out.push(DbObject::new("collection", "", &c.name, &detail, &peek(&c.name)));
        }
        let tool = |n: &str, cmd: &str| DbObject::new("tool", "", n, cmd, cmd);
        out.extend([
            tool("Server Status", r#"{"serverStatus": 1}"#),
            tool("Session Manager", r#"{"currentOp": 1, "$db": "admin"}"#),
            tool("Database Stats", r#"{"dbStats": 1}"#),
            tool("Users", r#"{"usersInfo": 1}"#),
            tool("Replica Set Status", r#"{"replSetGetStatus": 1, "$db": "admin"}"#),
            tool("Build Info", r#"{"buildInfo": 1}"#),
        ]);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_splits_into_commands() {
        let c = commands("// users\n{\"find\": \"users\",\n # a comment inside\n \"filter\": {\"_id\": {\"$oid\": \"65a1b2c3d4e5f60718293a4b\"}}}\n{\"ping\": 1}").unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].keys().collect::<Vec<_>>(), ["find", "filter"], "the command name stays first");
        assert!(matches!(c[0].get_document("filter").unwrap().get("_id"), Some(Bson::ObjectId(_))), "Extended JSON");
        assert!(commands("  \n// nothing").unwrap().is_empty());
        assert!(commands("[1]").is_err() && commands("{\"find\": ").is_err() && commands("find users").is_err());
        assert_eq!(commands(&peek("a \"b\"")).unwrap()[0].get_str("find").unwrap(), "a \"b\"");
    }

    #[test]
    fn replies_become_grids() {
        let docs = [doc! { "_id": 1, "name": "a", "tags": ["x"] }, doc! { "_id": 2, "n": 2.5, "sub": { "k": true } }];
        let rs = grid(&docs);
        assert_eq!(rs.columns, ["_id", "name", "tags", "n", "sub"]);
        assert_eq!(rs.rows[1], vec![Value::Int(2), Value::Null, Value::Null, Value::Float(2.5), Value::Text(r#"{"k":true}"#.into())]);
        assert_eq!(rs.rows[0][2], Value::Text(r#"["x"]"#.into()));
        let id = mongodb::bson::oid::ObjectId::parse_str("65a1b2c3d4e5f60718293a4b").unwrap();
        assert_eq!(grid(&[doc! { "_id": id }]).rows[0][0], Value::Text("ObjectId('65a1b2c3d4e5f60718293a4b')".into()));
        assert_eq!(reply_result("insert", &doc! { "n": 3, "ok": 1.0 }).affected, Some(3));
        assert_eq!(reply_result("update", &doc! { "n": 2, "nModified": 1, "upserted": [{ "index": 0 }], "ok": 1.0 }).affected, Some(2));
        let rs = reply_result("insert", &doc! { "n": 1, "writeErrors": [{ "index": 1, "code": 11000, "errmsg": "E11000 duplicate key" }], "ok": 1.0 });
        assert_eq!((rs.affected, rs.columns[0].as_str(), rs.rows.len()), (None, "failed write", 1), "a failed write is not hidden behind a count");
        assert!(reply_result("delete", &doc! { "n": 1, "writeConcernError": { "code": 64 }, "ok": 1.0 }).affected.is_none());
        let rs = reply_result("dbStats", &doc! { "db": "x", "collections": 2, "ok": 1.0 });
        assert_eq!((rs.columns.len(), rs.rows[1].clone()), (2, vec![Value::Text("collections".into()), Value::Int(2)]));
    }

    #[test]
    fn json_for_editing_writes_the_same_types_back() {
        let id = mongodb::bson::oid::ObjectId::parse_str("65a1b2c3d4e5f60718293a4b").unwrap();
        let when = mongodb::bson::DateTime::from_millis(1_700_000_000_000);
        let d = doc! { "_id": id, "small": 5_i64, "n": 5, "x": 2.0, "when": when, "sub": { "big": 7_i64 }, "list": [1_i64] };
        let rs = json_grid(vec![d.clone()]);
        assert_eq!(rs.columns, ["_id", "document"]);
        assert_eq!(rs.rows[0][0], Value::Text(r#"{"$oid":"65a1b2c3d4e5f60718293a4b"}"#.into()));
        let Value::Text(body) = &rs.rows[0][1] else { panic!() };
        assert!(body.starts_with("{\n  \"small\""), "pretty, in the document's order: {body}");
        let back = Bson::try_from(serde_json::from_str::<J>(body).unwrap()).unwrap();
        let mut want = d;
        want.remove("_id");
        assert_eq!(back, Bson::Document(want), "every type survives the round trip");
    }

    /// Needs a server: DATRIX_TEST_MONGO="host:port" (no auth, no TLS). Uses database `datrix_test` and drops it.
    #[test]
    fn live_console_and_sidebar() {
        let Ok(hp) = std::env::var("DATRIX_TEST_MONGO") else { return };
        let (h, p) = hp.rsplit_once(':').unwrap();
        let opts = [("host", h), ("port", p), ("database", "datrix_test"), ("tls", "off")];
        let cfg = ConnectionConfig { name: "t".into(), driver: "mongodb".into(), options: opts.into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() };
        let mut c = MongoDriver.connect(&cfg).unwrap();
        c.execute(r#"{"dropDatabase": 1}"#, 10).unwrap();
        let ins = c.execute(r#"{"insert": "people", "documents": [{"_id": 1, "name": "ann", "age": 31}, {"_id": 2, "name": "bob", "age": 25, "pets": [{"k": "cat"}]}]}"#, 10).unwrap();
        assert_eq!(ins.affected, Some(2));
        let rs = c.execute(r#"{"find": "people", "filter": {"age": {"$gt": 20}}, "sort": {"_id": 1}}"#, 1).unwrap();
        assert_eq!((rs.rows.len(), rs.truncated, rs.columns[1].as_str()), (1, true, "name"));
        let rs = c.execute(r#"{"aggregate": "people", "pipeline": [{"$group": {"_id": null, "avg": {"$avg": "$age"}}}]}"#, 10).unwrap();
        assert_eq!(rs.rows[0][1], Value::Float(28.0));
        let dup = c.execute(r#"{"insert": "people", "documents": [{"_id": 1}]}"#, 10).unwrap();
        assert_eq!(dup.columns[0], "failed write");
        assert_eq!(c.execute(r#"{"update": "people", "updates": [{"q": {"_id": 2}, "u": {"$set": {"age": 26}}}]}"#, 10).unwrap().affected, Some(1));
        let rs = c.execute(r#"{"find": "people", "filter": {"_id": 2}, "$datrix": "json"}"#, 10).unwrap();
        assert_eq!(rs.rows[0][0], Value::Text("2".into()));
        assert!(matches!(&rs.rows[0][1], Value::Text(b) if b.contains("\"age\": 26") && !b.contains("_id")), "{:?}", rs.rows);
        assert!(c.execute(r#"{"find": "people", "$datrix": true}"#, 10).is_err());
        let e = c.execute(r#"{"nosuchcommand": 1}"#, 10).unwrap_err().to_string();
        assert!(e.contains("CommandNotFound"), "{e}");
        // Another database by `$db`, and the server's admin commands.
        assert!(c.execute(r#"{"listCollections": 1, "$db": "admin"}"#, 100).is_ok());
        let objs = c.objects().unwrap();
        assert!(objs.iter().any(|o| o.kind == "database" && o.name == "datrix_test" && o.detail == "current"), "{objs:?}");
        let people = objs.iter().find(|o| o.kind == "collection" && o.name == "people").unwrap();
        assert_eq!(people.detail, "2 docs");
        assert_eq!(c.execute(&people.ddl, 100).unwrap().rows.len(), 2);
        for t in objs.iter().filter(|o| o.kind == "tool" && o.name != "Replica Set Status") {
            c.execute(&t.ddl, 10).unwrap_or_else(|e| panic!("{}: {e}", t.name));
        }
        assert_eq!(c.execute(r#"{"delete": "people", "deletes": [{"q": {}, "limit": 0}]}"#, 10).unwrap().affected, Some(2));
        c.execute(r#"{"dropDatabase": 1}"#, 10).unwrap();
        let bad = ConnectionConfig { options: [("host", h), ("port", "1"), ("tls", "off")].into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(), ..cfg };
        assert!(MongoDriver.connect(&bad).is_err());
    }
}
