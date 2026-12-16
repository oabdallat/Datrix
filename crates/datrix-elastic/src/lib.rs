//! Elasticsearch and OpenSearch over their REST API. The editor is a console in Kibana Dev Tools syntax: a request
//! line (`GET /_cat/indices`) with an optional JSON body below it, several requests one after another. Text with no
//! request line is SQL, sent to the SQL endpoint (`_sql` on Elasticsearch, `_plugins/_sql` on OpenSearch).
//! The sidebar lists indices and data streams (a click searches them) and a few cluster tools. No tables.

use base64::Engine;
use datrix_core::*;
use serde_json::{json, Value as J};
use std::time::{Duration, Instant};

pub struct ElasticDriver;

/// Rows a sidebar click on an index asks for.
const PEEK: usize = 100;
/// Where plain SQL goes: Elasticsearch, OpenSearch.
const ES_SQL: &str = "/_sql?format=json";
const OS_SQL: &str = "/_plugins/_sql?format=jdbc";
/// SQL rows per page (Elasticsearch's own default).
const SQL_PAGE: usize = 1000;
/// Largest response read into memory.
const BODY_LIMIT: u64 = 256 << 20;

impl Driver for ElasticDriver {
    fn id(&self) -> &'static str {
        "elastic"
    }
    fn display_name(&self) -> &'static str {
        "Elasticsearch / OpenSearch"
    }
    fn fields(&self) -> Vec<FieldSpec> {
        known_fields("elastic")
    }
    fn connect(&self, cfg: &ConnectionConfig) -> Result<Box<dyn Connection>> {
        let o = |k: &str| cfg.options.get(k).map(|s| s.trim()).unwrap_or("");
        let host = if o("host").is_empty() { "localhost" } else { o("host") };
        let host = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.to_string() };
        let port = parse_port(o("port"), 9200)?;
        let base = format!("{}://{host}:{port}", if o("tls") == "off" { "http" } else { "https" });
        // ponytail: verification is on or off; a custom CA file field when someone needs one.
        let tls = ureq::tls::TlsConfig::builder().disable_verification(o("verify") == "off").build();
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_connect(Some(Duration::from_secs(10))).tls_config(tls).build().into();
        // The password is not trimmed: spaces may be part of it.
        let password = cfg.options.get("password").map(String::as_str).unwrap_or("");
        let auth = match (o("api_key"), o("user")) {
            (k, _) if !k.is_empty() => Some(format!("ApiKey {k}")),
            (_, u) if !u.is_empty() => Some(format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{u}:{password}")))),
            _ => None,
        };
        let mut c = ElasticConn { agent, base, auth, opensearch: false };
        let (status, body) = c.send("GET", "/", None).map_err(|e| Error::Connect(e.to_string()))?;
        if status == 401 {
            return Err(Error::Connect("Authentication failed: check the user and password, or the API key".into()));
        }
        let root: J = serde_json::from_str(&body).unwrap_or(J::Null);
        // Signed in, but `GET /` needs the cluster `monitor` privilege, which keys limited to some indices lack. Connect
        // anyway, as Elasticsearch; plain SQL switches to OpenSearch's endpoint if `_sql` turns out not to exist.
        if status == 403 && root["error"]["type"] == "security_exception" {
            return Ok(Box::new(c));
        }
        if status >= 400 {
            return Err(Error::Connect(error_text(status, &root, &body)));
        }
        if root["version"]["number"].is_null() {
            return Err(Error::Connect(format!("{} did not answer like Elasticsearch or OpenSearch", c.base)));
        }
        c.opensearch = root["version"]["distribution"] == "opensearch";
        Ok(Box::new(c))
    }
}

struct ElasticConn {
    agent: ureq::Agent,
    base: String,
    auth: Option<String>,
    opensearch: bool,
}

/// One request of the console.
#[derive(Debug, PartialEq)]
struct Req {
    method: String,
    path: String,
    body: Option<String>,
}

fn method_of(line: &str) -> Option<&'static str> {
    let word = line.split_whitespace().next()?;
    ["GET", "POST", "PUT", "DELETE", "HEAD", "PATCH"].into_iter().find(|m| word.eq_ignore_ascii_case(m))
}

/// Splits a console into requests: each starts at a request line (`METHOD path`), the lines below it up to the next
/// request line are its body. `#` and `//` lines are comments. Text without any request line is one SQL query.
fn requests(text: &str, opensearch: bool) -> Result<Vec<Req>> {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim_start().starts_with('#') && !l.trim_start().starts_with("//")).collect();
    if !lines.iter().any(|l| method_of(l).is_some()) {
        let sql = lines.join("\n");
        let sql = sql.trim().trim_end_matches(';').trim();
        if sql.is_empty() {
            return Ok(vec![]);
        }
        let path = if opensearch { OS_SQL } else { ES_SQL };
        return Ok(vec![Req { method: "POST".into(), path: path.into(), body: Some(json!({ "query": sql }).to_string()) }]);
    }
    let mut out: Vec<Req> = vec![];
    let mut body: Vec<&str> = vec![];
    let finish = |out: &mut Vec<Req>, body: &mut Vec<&str>| {
        let text = body.join("\n");
        if let Some(last) = out.last_mut() {
            let t = text.trim();
            last.body = (!t.is_empty()).then(|| if is_ndjson(&last.path) { ndjson(t) } else { t.to_string() });
        }
        body.clear();
    };
    for l in lines {
        if let Some(m) = method_of(l) {
            finish(&mut out, &mut body);
            let mut parts = l.split_whitespace().skip(1);
            let path = parts.next().ok_or_else(|| Error::Query(format!("{m} needs a path, like {m} /_cat/indices")))?;
            if parts.next().is_some() {
                return Err(Error::Query(format!("Request line \"{}\": the body goes on the next line", l.trim())));
            }
            out.push(Req { method: m.into(), path: with_defaults(path), body: None });
        } else if out.is_empty() {
            if !l.trim().is_empty() {
                return Err(Error::Query(format!("Expected a request line like GET /_cat/indices, found \"{}\"", l.trim())));
            }
        } else {
            body.push(l);
        }
    }
    finish(&mut out, &mut body);
    Ok(out)
}

/// The SQL endpoints (Elasticsearch `_sql`, OpenSearch `_plugins/_sql`).
fn is_sql(path: &str) -> bool {
    matches!(path.split('?').next(), Some("/_sql" | "/_plugins/_sql"))
}

/// Bulk-style endpoints take one JSON document per line, ending in a newline.
fn is_ndjson(path: &str) -> bool {
    let p = path.split('?').next().unwrap_or(path);
    p.split('/').any(|s| matches!(s, "_bulk" | "_msearch" | "_mget_ndjson"))
}

/// One compact JSON document per line, like Kibana sends, so pretty-printed documents work too. Text that isn't a
/// stream of JSON documents goes as typed, for the server to report.
fn ndjson(t: &str) -> String {
    let docs: std::result::Result<Vec<J>, _> = serde_json::Deserializer::from_str(t).into_iter::<J>().collect();
    match docs {
        Ok(d) => d.iter().map(|x| format!("{x}\n")).collect(),
        Err(_) => format!("{t}\n"),
    }
}

/// A leading `/`, and `format=json` for the `_cat` APIs so their tables come back as rows.
fn with_defaults(path: &str) -> String {
    let p = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
    if p.starts_with("/_cat") && !p.contains("format=") {
        return format!("{p}{}format=json", if p.contains('?') { '&' } else { '?' });
    }
    p
}

/// The reason of an error reply: `type: reason` of its root cause, else the body itself.
fn error_text(status: u16, v: &J, body: &str) -> String {
    let e = &v["error"];
    let cause = e["root_cause"].get(0).filter(|c| c["reason"].is_string()).unwrap_or(e);
    match (cause["type"].as_str(), cause["reason"].as_str(), e.as_str()) {
        (Some(t), Some(r), _) => format!("{t}: {r}"),
        (None, Some(r), _) => r.to_string(),
        (_, _, Some(s)) => s.to_string(),
        _ if body.trim().is_empty() => format!("HTTP {status}"),
        _ => format!("HTTP {status}: {}", body.trim()),
    }
}

fn cell(v: &J) -> Value {
    match v {
        J::Null => Value::Null,
        J::Bool(b) => Value::Text(b.to_string()),
        // `unsigned_long` values above i64 stay exact as text; a float would round them.
        J::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => Value::Int(i),
            (None, Some(u)) => Value::Text(u.to_string()),
            _ => Value::Float(n.as_f64().unwrap_or(f64::NAN)),
        },
        J::String(s) => Value::Text(s.clone()),
        other => Value::Text(other.to_string()),
    }
}

/// Nested objects as dotted paths (`user.name`); arrays and scalars are leaves.
fn flatten(prefix: &str, v: &J, out: &mut Vec<(String, J)>) {
    match v {
        J::Object(m) if !m.is_empty() => {
            for (k, x) in m {
                flatten(&if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") }, x, out);
            }
        }
        _ => out.push((prefix.to_string(), v.clone())),
    }
}

/// Rows of named values as a grid; columns in first-seen order, missing values NULL. A name that repeats within a row
/// (a literal `"a.b"` field beside a nested `a.b`) gets its own column, `a.b (2)`, instead of hiding a value.
fn grid(mut rows: Vec<Vec<(String, J)>>) -> ResultSet {
    for r in &mut rows {
        for i in 1..r.len() {
            let (base, mut n) = (r[i].0.clone(), 1);
            while r[..i].iter().any(|(k, _)| *k == r[i].0) {
                n += 1;
                r[i].0 = format!("{base} ({n})");
            }
        }
    }
    let mut columns: Vec<String> = vec![];
    for r in &rows {
        for (k, _) in r {
            if !columns.contains(k) {
                columns.push(k.clone());
            }
        }
    }
    let rows = rows
        .iter()
        .map(|r| columns.iter().map(|c| r.iter().find(|(k, _)| k == c).map_or(Value::Null, |(_, v)| cell(v))).collect())
        .collect();
    ResultSet { columns, rows, ..Default::default() }
}

/// A reply as a grid: search hits one row per document (`_id` and the `_source` fields), aggregations one row per
/// bucket, SQL replies their own columns, `_cat` lists one row per entry, writes an affected count, and any other
/// object one row per (dotted) field.
fn to_result(v: J) -> ResultSet {
    let hits = v["hits"]["hits"].as_array();
    // Aggregation rows: one per bucket (or one per metric), after any hits, so a search with both shows both.
    let mut agg_rows = vec![];
    for (name, a) in v["aggregations"].as_object().into_iter().flatten() {
        let mut one = |x: &J| {
            let mut r = vec![("aggregation".to_string(), J::String(name.clone()))];
            flatten("", x, &mut r);
            agg_rows.push(r);
        };
        match a["buckets"].as_array() {
            Some(bs) => bs.iter().for_each(&mut one),
            None => one(a),
        }
    }
    if hits.is_none_or(|h| h.is_empty()) && !agg_rows.is_empty() {
        return grid(agg_rows);
    }
    if let Some(hits) = hits {
        let indices: std::collections::BTreeSet<&str> = hits.iter().filter_map(|h| h["_index"].as_str()).collect();
        let mut rows: Vec<Vec<(String, J)>> = hits
            .iter()
            .map(|h| {
                let mut r = vec![];
                if indices.len() > 1 {
                    r.push(("_index".into(), h["_index"].clone()));
                }
                r.push(("_id".into(), h["_id"].clone()));
                flatten("", &h["_source"], &mut r);
                r.retain(|(k, _)| !k.is_empty());
                r
            })
            .collect();
        rows.extend(agg_rows);
        let mut rs = grid(rows);
        if rs.columns.is_empty() {
            rs.columns.push("_id".into());
        }
        // `total` is a number before Elasticsearch 7, `{value, relation}` since.
        let total = v["hits"]["total"]["value"].as_u64().or(v["hits"]["total"].as_u64()).unwrap_or(0);
        rs.truncated = total > hits.len() as u64;
        return rs;
    }
    // A bulk request with failed items still answers 200: show the failures (one row per failed item) instead of a
    // count that would claim every item was written.
    if let (Some(items), true) = (v["items"].as_array(), v["errors"] == true) {
        let failed = items.iter().enumerate().filter_map(|(i, it)| {
            let (action, res) = it.as_object()?.iter().next()?;
            res.get("error")?;
            let mut r = vec![(format!("failed item (of {})", items.len()), J::from(i + 1)), ("action".to_string(), J::String(action.clone()))];
            for k in ["_index", "_id", "status"] {
                r.push((k.to_string(), res[k].clone()));
            }
            flatten("error", &res["error"], &mut r);
            Some(r)
        });
        return grid(failed.collect());
    }
    // Elasticsearch SQL: `columns` [{name, type}] and `rows`; a `cursor` when more pages exist.
    // OpenSearch SQL (jdbc format): `schema` and `datarows`.
    for (cols, rows) in [("columns", "rows"), ("schema", "datarows")] {
        if let (Some(c), Some(r)) = (v[cols].as_array(), v[rows].as_array()) {
            let columns = c.iter().map(|c| c["alias"].as_str().or(c["name"].as_str()).unwrap_or("").to_string()).collect();
            let rows = r.iter().map(|r| r.as_array().map(|r| r.iter().map(cell).collect()).unwrap_or_default()).collect();
            let more = v["cursor"].is_string() || v["total"].as_u64().is_some_and(|t| t as usize > r.len());
            return ResultSet { columns, rows, truncated: more, ..Default::default() };
        }
    }
    // Writes: a document (`result`), by-query and reindex jobs (`deleted` / `updated` / `created` counts), bulk items.
    let n = |k: &str| v[k].as_u64().unwrap_or(0);
    let affected = match v["result"].as_str() {
        Some("created" | "updated" | "deleted") => Some(1),
        Some("noop" | "not_found") => Some(0),
        _ if v["batches"].is_u64() => Some(n("deleted") + n("updated") + n("created")),
        _ if v["items"].is_array() && v["errors"].is_boolean() => Some(v["items"].as_array().map_or(0, |i| i.len() as u64)),
        _ if v["acknowledged"] == true && v.as_object().is_some_and(|m| m.keys().all(|k| matches!(k.as_str(), "acknowledged" | "shards_acknowledged" | "index"))) => Some(1),
        _ => None,
    };
    if affected.is_some() {
        return ResultSet { affected, ..Default::default() };
    }
    match v {
        J::Array(xs) => {
            if xs.iter().all(J::is_object) {
                grid(xs.iter().map(|x| {
                    let mut r = vec![];
                    flatten("", x, &mut r);
                    r
                }).collect())
            } else {
                ResultSet { columns: vec!["value".into()], rows: xs.iter().map(|x| vec![cell(x)]).collect(), ..Default::default() }
            }
        }
        J::Object(_) => {
            let mut fields = vec![];
            flatten("", &v, &mut fields);
            ResultSet { columns: vec!["field".into(), "value".into()], rows: fields.iter().map(|(k, x)| vec![Value::Text(k.clone()), cell(x)]).collect(), ..Default::default() }
        }
        other => ResultSet { columns: vec!["value".into()], rows: vec![vec![cell(&other)]], ..Default::default() },
    }
}

/// The search a sidebar click on an index runs.
fn peek(index: &str) -> String {
    format!("GET /{index}/_search\n{{\n  \"size\": {PEEK},\n  \"query\": {{ \"match_all\": {{}} }}\n}}")
}

impl ElasticConn {
    fn send(&self, method: &str, path: &str, body: Option<&str>) -> std::result::Result<(u16, String), ureq::Error> {
        let mut b = ureq::http::Request::builder().method(method).uri(format!("{}{path}", self.base));
        if let Some(a) = &self.auth {
            b = b.header("Authorization", a);
        }
        if body.is_some() {
            b = b.header("Content-Type", if is_ndjson(path) { "application/x-ndjson" } else { "application/json" });
        }
        let mut res = match body {
            Some(t) => self.agent.run(b.body(t.as_bytes().to_vec())?),
            None => self.agent.run(b.body(())?),
        }?;
        let status = res.status().as_u16();
        let text = res.body_mut().with_config().limit(BODY_LIMIT).read_to_string()?;
        Ok((status, text))
    }

    /// A request's reply as JSON; error replies (HTTP 4xx / 5xx with an `error`) become errors.
    fn call(&self, r: &Req) -> Result<(u16, J, String)> {
        let (status, text) = self.send(&r.method, &r.path, r.body.as_deref()).map_err(|e| Error::Query(e.to_string()))?;
        let v: J = if text.trim().is_empty() { J::Null } else { serde_json::from_str(&text).unwrap_or(J::Null) };
        if status >= 400 && (!v.is_object() || !v["error"].is_null() || v["found"].is_null()) && r.method != "HEAD" {
            return Err(Error::Query(error_text(status, &v, &text)));
        }
        Ok((status, v, text))
    }

    fn get(&self, path: &str) -> Result<J> {
        Ok(self.call(&Req { method: "GET".into(), path: path.into(), body: None })?.1)
    }

    /// Fetches further SQL pages until more than `limit` rows are in, then closes the cursor if one is still open, so
    /// the server frees it at once. Returns whether rows were left on the server.
    fn sql_pages(&self, path: &str, mut cursor: Option<String>, rows_key: &str, rs: &mut ResultSet, limit: usize) -> Result<bool> {
        while let Some(c) = cursor.take() {
            if rs.rows.len() > limit {
                let close = format!("{}/close", path.split('?').next().unwrap_or(path));
                // Best effort: an unclosed cursor still expires on its own.
                let _ = self.call(&Req { method: "POST".into(), path: close, body: Some(json!({ "cursor": c }).to_string()) });
                return Ok(true);
            }
            let next = self.call(&Req { method: "POST".into(), path: path.into(), body: Some(json!({ "cursor": c }).to_string()) })?.1;
            rs.rows.extend(next[rows_key].as_array().into_iter().flatten().map(|r| r.as_array().map(|r| r.iter().map(cell).collect()).unwrap_or_default()));
            cursor = next["cursor"].as_str().map(str::to_string);
        }
        Ok(rs.rows.len() > limit)
    }
}

impl Connection for ElasticConn {
    /// Runs every request of the console in turn and shows the last reply.
    fn execute(&mut self, sql: &str, limit: usize) -> Result<ResultSet> {
        let start = Instant::now();
        let mut rs = ResultSet::default();
        for mut r in requests(sql, self.opensearch)? {
            let sql = is_sql(&r.path);
            // SQL pages through a cursor; without a page size OpenSearch returns at most its size limit (200) and no cursor.
            let unpaged = r.body.as_deref().and_then(|b| serde_json::from_str::<J>(b).ok()).filter(|b| sql && b["query"].is_string() && b.get("fetch_size").is_none());
            if let Some(mut b) = unpaged {
                b["fetch_size"] = json!(SQL_PAGE);
                r.body = Some(b.to_string());
            }
            let (status, v, text) = match self.call(&r) {
                // Plain SQL sent to the other server's endpoint (the server could not be told at connect): switch, keep.
                // Elasticsearch has no `_plugins/_sql` ("no handler found", 7.x "Invalid index name [_plugins]"); OpenSearch reads `_sql` as an index name
                // ("Incorrect HTTP method").
                Err(e) if (r.path == ES_SQL || r.path == OS_SQL) && ["no handler found", "Invalid index name [_plugins]", "Incorrect HTTP method"].iter().any(|m| e.to_string().contains(m)) => {
                    self.opensearch = r.path == ES_SQL;
                    r.path = if self.opensearch { OS_SQL } else { ES_SQL }.into();
                    self.call(&r)?
                }
                other => other?,
            };
            let cursor = v["cursor"].as_str().map(str::to_string);
            let rows_key = if v["datarows"].is_array() { "datarows" } else { "rows" };
            rs = match &v {
                _ if r.method == "HEAD" => ResultSet { columns: vec!["status".into()], rows: vec![vec![Value::Int(status.into())]], ..Default::default() },
                // Not JSON (`?format=txt`, `_cat` asked for `v`): one row per line.
                J::Null => ResultSet { columns: vec!["value".into()], rows: text.lines().filter(|l| !l.trim().is_empty()).map(|l| vec![Value::Text(l.into())]).collect(), ..Default::default() },
                _ => to_result(v),
            };
            if sql {
                rs.truncated = self.sql_pages(&r.path, cursor, rows_key, &mut rs, limit)?;
            }
        }
        rs.truncated |= rs.rows.len() > limit;
        rs.rows.truncate(limit);
        rs.elapsed_ms = start.elapsed().as_millis();
        Ok(rs)
    }

    fn tables(&mut self) -> Result<Vec<TableInfo>> {
        Ok(vec![])
    }

    fn columns(&mut self, _table: &datrix_core::TableRef) -> Result<Vec<ColumnInfo>> {
        Ok(vec![])
    }

    fn objects(&mut self) -> Result<Vec<DbObject>> {
        let mut out = vec![];
        // Hidden and system indices (`.kibana`, data stream backing indices `.ds-*`) stay out; their data streams are listed.
        // A key limited to some indices may not list them (`monitor` privilege): the console still works, so the sidebar
        // goes on with what it can show.
        let cat = match self.get("/_cat/indices?format=json&h=index,status,health,docs.count,store.size&s=index") {
            Err(e) if e.to_string().contains("security_exception") => J::Null,
            r => r?,
        };
        for i in cat.as_array().into_iter().flatten() {
            let name = i["index"].as_str().unwrap_or_default();
            if name.is_empty() || name.starts_with('.') {
                continue;
            }
            // A closed index reports no counts. The sidebar keeps the last part when the row is narrow: the doc count.
            let detail = if i["status"] == "close" {
                "closed".to_string()
            } else {
                [i["health"].as_str().unwrap_or_default().to_string(), i["store.size"].as_str().unwrap_or_default().to_string(), format!("{} docs", i["docs.count"].as_str().unwrap_or("0"))]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" \u{b7} ")
            };
            out.push(DbObject::new("docindex", "", name, &detail, &peek(name)));
        }
        // Best effort: older servers and some managed services have no data stream API.
        if let Ok(ds) = self.get("/_data_stream") {
            for d in ds["data_streams"].as_array().into_iter().flatten() {
                let name = d["name"].as_str().unwrap_or_default();
                if !name.is_empty() && !name.starts_with('.') {
                    out.push(DbObject::new("docindex", "", name, "data stream", &peek(name)));
                }
            }
        }
        let tool = |n: &str, req: &str| DbObject::new("tool", "", n, req, req);
        out.extend([
            tool("Cluster Health", "GET /_cluster/health"),
            tool("Nodes", "GET /_cat/nodes?h=name,ip,version,node.role,master,heap.percent,ram.percent,cpu,load_1m,disk.used_percent"),
            tool("Shards", "GET /_cat/shards"),
            tool("Session Manager", "GET /_cat/tasks?detailed"),
            tool("Pending Tasks", "GET /_cluster/pending_tasks"),
            tool("Cluster Settings", "GET /_cluster/settings?flat_settings=true"),
            tool("Allocation", "GET /_cat/allocation"),
        ]);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(m: &str, p: &str, b: Option<&str>) -> Req {
        Req { method: m.into(), path: p.into(), body: b.map(str::to_string) }
    }

    #[test]
    fn console_splits_into_requests() {
        let t = "# list\nGET _cat/indices\n\npost /logs/_search\n{\n  \"size\": 1\n}\n// done\nDELETE /old";
        assert_eq!(
            requests(t, false).unwrap(),
            [req("GET", "/_cat/indices?format=json", None), req("POST", "/logs/_search", Some("{\n  \"size\": 1\n}")), req("DELETE", "/old", None)]
        );
        let bulk = requests("POST _bulk\n{\"index\":{\"_index\":\"a\"}}\n{\"x\":1}", false).unwrap();
        assert_eq!(bulk[0].body.as_deref(), Some("{\"index\":{\"_index\":\"a\"}}\n{\"x\":1}\n"), "NDJSON ends with a newline");
        assert_eq!(with_defaults("/_cat/nodes?v"), "/_cat/nodes?v&format=json");
        assert_eq!(with_defaults("/_cat/nodes?format=txt"), "/_cat/nodes?format=txt");
        assert!(requests("{}\nGET /", false).is_err() && requests("GET", false).is_err() && requests("GET / {}", false).is_err());
        // No request line: SQL.
        let sql = requests("SELECT * FROM \"logs\";", false).unwrap();
        assert_eq!((sql[0].path.as_str(), sql[0].body.as_deref()), ("/_sql?format=json", Some(r#"{"query":"SELECT * FROM \"logs\""}"#)));
        assert_eq!(requests("SELECT 1", true).unwrap()[0].path, "/_plugins/_sql?format=jdbc");
        assert!(requests("  \n# only a comment", false).unwrap().is_empty());
        // The sidebar's search is a request of the console.
        assert_eq!(requests(&peek("logs-1"), false).unwrap()[0].path, "/logs-1/_search");
    }

    #[test]
    fn replies_become_grids() {
        let rs = to_result(json!({"hits": {"total": {"value": 5, "relation": "eq"}, "hits": [
            {"_index": "a", "_id": "1", "_source": {"user": {"name": "x"}, "n": 2}},
            {"_index": "a", "_id": "2", "_source": {"tags": ["p", "q"], "n": 2.5}}
        ]}}));
        // Fields keep the server's order (serde_json `preserve_order`).
        assert_eq!(rs.columns, ["_id", "user.name", "n", "tags"]);
        assert_eq!(rs.rows[1], vec![Value::Text("2".into()), Value::Null, Value::Float(2.5), Value::Text(r#"["p","q"]"#.into())]);
        assert!(rs.truncated, "5 hits, 2 shown");
        let rs = to_result(json!({"hits": {"total": 0, "hits": []}}));
        assert_eq!((rs.columns, rs.rows.len(), rs.truncated), (vec!["_id".to_string()], 0, false));
        let rs = to_result(json!({"hits": {"hits": []}, "aggregations": {"by": {"buckets": [{"key": "a", "doc_count": 3}]}, "avg": {"value": 1.5}}}));
        assert_eq!(rs.columns, ["aggregation", "key", "doc_count", "value"]);
        assert_eq!(rs.rows[1], vec![Value::Text("avg".into()), Value::Null, Value::Null, Value::Float(1.5)]);
        let rs = to_result(json!({"columns": [{"name": "a", "type": "long"}], "rows": [[1], [null]], "cursor": "x"}));
        assert_eq!((rs.columns, rs.rows, rs.truncated), (vec!["a".to_string()], vec![vec![Value::Int(1)], vec![Value::Null]], true));
        let rs = to_result(json!({"schema": [{"name": "a", "alias": "b"}], "datarows": [[true]], "total": 1, "size": 1}));
        assert_eq!((rs.columns, rs.rows, rs.truncated), (vec!["b".to_string()], vec![vec![Value::Text("true".into())]], false));
        let rs = to_result(json!([{"index": "a", "docs.count": "1"}, {"index": "b", "health": "green"}]));
        assert_eq!((rs.columns.len(), rs.rows[1][1].clone()), (3, Value::Null));
        let rs = to_result(json!({"name": "n", "version": {"number": "8.15.0"}}));
        assert_eq!(rs.rows[1], vec![Value::Text("version.number".into()), Value::Text("8.15.0".into())]);
        assert_eq!(to_result(json!({"_id": "1", "result": "created"})).affected, Some(1));
        assert_eq!(to_result(json!({"took": 3, "batches": 1, "deleted": 4, "total": 4})).affected, Some(4));
        assert_eq!(to_result(json!({"took": 3, "errors": false, "items": [{}, {}]})).affected, Some(2));
        assert_eq!(to_result(json!({"acknowledged": true, "shards_acknowledged": true, "index": "x"})).affected, Some(1));
        assert_eq!(to_result(json!({"acknowledged": true, "persistent": {}})).affected, None, "settings replies stay results");
        assert_eq!(error_text(404, &json!({"error": {"root_cause": [{"type": "index_not_found_exception", "reason": "no such index [x]"}]}, "status": 404}), ""), "index_not_found_exception: no such index [x]");
        assert_eq!(error_text(502, &J::Null, ""), "HTTP 502");
    }

    #[test]
    fn nothing_the_server_sent_is_hidden() {
        // Bulk with a failed item: the failures, not a count claiming both were written.
        let rs = to_result(json!({"errors": true, "items": [
            {"index": {"_index": "a", "_id": "1", "status": 201, "result": "created"}},
            {"index": {"_index": "a", "_id": "2", "status": 400, "error": {"type": "document_parsing_exception", "reason": "bad age"}}}
        ]}));
        assert_eq!((rs.affected, rs.columns[0].as_str(), rs.rows.len()), (None, "failed item (of 2)", 1));
        assert!(rs.rows[0].contains(&Value::Text("bad age".into())), "{rs:?}");
        // Hits and aggregations together: both.
        let rs = to_result(json!({"hits": {"total": 1, "hits": [{"_id": "1", "_source": {"n": 1}}]}, "aggregations": {"avg": {"value": 1.0}}}));
        assert_eq!((rs.columns, rs.rows.len()), (vec!["_id".to_string(), "n".into(), "aggregation".into(), "value".into()], 2));
        // A literal dotted field beside a nested one of the same path: two columns.
        let rs = to_result(json!({"hits": {"hits": [{"_id": "1", "_source": {"a.b": 1, "a": {"b": 2}}}]}}));
        assert_eq!((rs.columns, &rs.rows[0][1..]), (vec!["_id".to_string(), "a.b".into(), "a.b (2)".into()], &[Value::Int(1), Value::Int(2)][..]));
        assert_eq!(cell(&json!(u64::MAX)), Value::Text(u64::MAX.to_string()), "unsigned_long stays exact");
        // Pretty-printed bulk documents are sent one per line.
        let bulk = requests("POST /_bulk\n{ \"index\": {} }\n{\n  \"x\": 1\n}", false).unwrap();
        assert_eq!(bulk[0].body.as_deref(), Some("{\"index\":{}}\n{\"x\":1}\n"));
        assert!(is_sql("/_sql?format=json") && is_sql("/_plugins/_sql") && !is_sql("/logs/_search"));
    }

    /// Needs an Elasticsearch 8 with its default security: DATRIX_TEST_ELASTIC_TLS="host:port" (HTTPS with the
    /// self-signed certificate it makes, user `elastic`, password `datrix`).
    #[test]
    fn live_https_with_password() {
        let Ok(hp) = std::env::var("DATRIX_TEST_ELASTIC_TLS") else { return };
        let (h, p) = hp.rsplit_once(':').unwrap();
        let cfg = |verify: &str, pw: &str| ConnectionConfig {
            name: "t".into(),
            driver: "elastic".into(),
            options: [("host", h), ("port", p), ("user", "elastic"), ("password", pw), ("verify", verify)].into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
        };
        assert!(ElasticDriver.connect(&cfg("on", "datrix")).is_err(), "a self-signed certificate fails verification");
        let e = ElasticDriver.connect(&cfg("off", "wrong")).err().unwrap().to_string();
        assert!(e.contains("Authentication failed"), "{e}");
        let mut c = ElasticDriver.connect(&cfg("off", "datrix")).unwrap();
        assert!(c.execute("GET /_cluster/health", 100).unwrap().rows.iter().any(|r| r[0] == Value::Text("status".into())));
        // An API key that may only read one index (no cluster `monitor`, so `GET /` is forbidden) still connects,
        // searches its index, and gets a sidebar.
        c.execute("PUT /dx_limited/_doc/1?refresh=true\n{\"a\": 1}", 1).unwrap();
        let key = c.execute("POST /_security/api_key\n{\"name\": \"dx-limited\", \"role_descriptors\": {\"r\": {\"indices\": [{\"names\": [\"dx_limited\"], \"privileges\": [\"read\"]}]}}}", 100).unwrap();
        let encoded = key.rows.iter().find(|r| r[0] == Value::Text("encoded".into())).map(|r| r[1].to_string()).unwrap();
        let mut opts = cfg("off", "").options;
        opts.remove("user");
        opts.insert("api_key".into(), encoded);
        let mut k = ElasticDriver.connect(&ConnectionConfig { options: opts, ..cfg("off", "") }).unwrap();
        assert_eq!(k.execute("GET /dx_limited/_search", 10).unwrap().rows.len(), 1);
        assert!(k.objects().unwrap().iter().any(|o| o.kind == "tool"));
        let sql = k.execute("SELECT a FROM dx_limited", 10);
        assert!(sql.is_ok(), "plain SQL reaches _sql: {sql:?}");
        c.execute("DELETE /dx_limited", 1).unwrap();
    }

    /// Needs a server: DATRIX_TEST_ELASTIC="host:port" (security off, plain HTTP). Works with Elasticsearch and OpenSearch.
    #[test]
    fn live_roundtrip() {
        let Ok(hp) = std::env::var("DATRIX_TEST_ELASTIC") else { return };
        let (h, p) = hp.rsplit_once(':').unwrap();
        let cfg = ConnectionConfig {
            name: "t".into(),
            driver: "elastic".into(),
            options: [("host", h), ("port", p), ("tls", "off")].into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
        };
        let mut c = ElasticDriver.connect(&cfg).unwrap();
        let os = c.execute("GET /", 100).unwrap().rows.iter().any(|r| r[1] == Value::Text("opensearch".into()));
        let _ = c.execute("DELETE /dx_test", 1);
        assert_eq!(c.execute("PUT /dx_test", 1).unwrap().affected, Some(1));
        let bulk = "POST /dx_test/_bulk?refresh=true\n{\"index\":{\"_id\":\"1\"}}\n{\"name\":\"ann\",\"age\":30,\"tags\":[\"a\"]}\n{\"index\":{\"_id\":\"2\"}}\n{\"name\":\"bob\",\"age\":41}";
        assert_eq!(c.execute(bulk, 1).unwrap().affected, Some(2));
        let rs = c.execute("GET /dx_test/_search\n{\"sort\": [{\"age\": \"asc\"}]}", 100).unwrap();
        assert_eq!(rs.rows.len(), 2, "{rs:?}");
        let age = rs.columns.iter().position(|c| c == "age").unwrap();
        assert_eq!(rs.rows[0][age], Value::Int(30));
        let rs = c.execute("GET /dx_test/_search\n{\"size\": 1}", 100).unwrap();
        assert!(rs.truncated && rs.rows.len() == 1);
        let rs = c.execute("POST /dx_test/_search\n{\"size\": 0, \"aggs\": {\"avg_age\": {\"avg\": {\"field\": \"age\"}}}}", 100).unwrap();
        assert_eq!(rs.rows[0][rs.columns.iter().position(|c| c == "value").unwrap()], Value::Float(35.5));
        assert!(c.execute("GET /dx-nope/_search", 1).unwrap_err().to_string().contains("index_not_found"));
        assert!(c.execute("GET /_cat/indices", 100).unwrap().columns.contains(&"index".to_string()));
        assert_eq!(c.execute("HEAD /dx-nope", 1).unwrap().rows, vec![vec![Value::Int(404)]]);
        assert_eq!(c.execute("GET /dx_test/_doc/9", 10).unwrap().rows.iter().find(|r| r[0] == Value::Text("found".into())).map(|r| r[1].clone()), Some(Value::Text("false".into())), "a missing document is a reply, not an error");
        // Text without a request line is SQL (Elasticsearch's own; OpenSearch's SQL plugin, in its default image).
        let rs = c.execute("SELECT name FROM dx_test ORDER BY age DESC", 100).unwrap();
        assert_eq!(rs.rows.first(), Some(&vec![Value::Text("bob".into())]), "{rs:?}");
        // Plain SQL recovers from a wrong guess of the server (a key that may not read `GET /`): it switches endpoint.
        let agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
        let mut wrong = ElasticConn { agent, base: format!("http://{h}:{p}"), auth: None, opensearch: !os };
        assert_eq!(wrong.execute("SELECT name FROM dx_test ORDER BY age DESC", 100).unwrap().rows.first(), Some(&vec![Value::Text("bob".into())]));
        assert_eq!(wrong.opensearch, os, "the right endpoint is kept");
        // A real SQL error is shown as it is, without a switch.
        let e = wrong.execute("SELECT FROM WHERE", 1).unwrap_err().to_string();
        assert!(!["no handler found", "Invalid index name", "Incorrect HTTP method"].iter().any(|m| e.contains(m)) && wrong.opensearch == os, "{e}");
        // SQL pages through the cursor: page size 1, so every row after the first comes from a further page.
        let mut paged = |limit| c.execute(&format!("POST {}\n{{\"query\": \"SELECT name FROM dx_test\", \"fetch_size\": 1}}", if os { "/_plugins/_sql?format=jdbc" } else { "/_sql?format=json" }), limit).unwrap();
        let all = paged(100);
        assert_eq!((all.rows.len(), all.truncated), (2, false), "{all:?}");
        let cut = paged(1);
        assert_eq!((cut.rows.len(), cut.truncated), (1, true), "{cut:?}");
        // A bulk request with a failed item shows the failure.
        let rs = c.execute("POST /dx_test/_bulk\n{\"index\":{\"_id\":\"3\"}}\n{\"age\": 5}\n{\"index\":{\"_id\":\"4\"}}\n{\"age\": \"not a number\"}", 10).unwrap();
        assert_eq!((rs.affected, rs.rows.len(), rs.columns[0].as_str()), (None, 1, "failed item (of 2)"), "{rs:?}");
        c.execute("DELETE /dx_test/_doc/3?refresh=true", 1).unwrap();
        c.execute("POST /dx_test/_close", 1).unwrap();
        assert_eq!(c.objects().unwrap().iter().find(|o| o.name == "dx_test").map(|o| o.detail.as_str()), Some("closed"));
        c.execute("POST /dx_test/_open?wait_for_active_shards=1", 1).unwrap();
        let objs = c.objects().unwrap();
        let i = objs.iter().find(|o| o.kind == "docindex" && o.name == "dx_test").unwrap_or_else(|| panic!("{objs:?}"));
        assert!(i.detail.ends_with("2 docs"), "{}", i.detail);
        for o in objs.iter().filter(|o| o.kind == "tool" || o.name == "dx_test") {
            c.execute(&o.ddl, 100).unwrap_or_else(|e| panic!("{}: {e}", o.ddl));
        }
        assert_eq!(c.execute("POST /dx_test/_delete_by_query?refresh=true\n{\"query\": {\"term\": {\"age\": 30}}}", 1).unwrap().affected, Some(1));
        assert_eq!(c.execute("DELETE /dx_test", 1).unwrap().affected, Some(1));
    }
}
