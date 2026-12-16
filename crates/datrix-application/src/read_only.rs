//! Read-only connections: a wrapper every use case and the console go through, so no path to the database can skip it.

use crate::queries::sqlsplit::{code_words, commands, requests, statements};
use datrix_core::{Canceller, Capabilities, ColumnInfo, Connection, DbObject, Dialect, Error, ForeignKey, Result, ResultSet, Sink, StreamEnd, TableInfo, TableRef};

pub const REFUSED: &str = "Not run: this connection is read-only, and only statements known to read are allowed. Turn Read-only off in the connection's settings to change data.";

/// Refuses everything [`reads`] does not recognise. `session` also makes the server refuse writes, where it can.
struct ReadOnly {
    inner: Box<dyn Connection>,
    lang: &'static str,
    session: Option<&'static str>,
}

/// Makes `inner` read-only. `lang` is the console's language: "SQL", "CMD" (Redis / Valkey) or "REST" (Elasticsearch / OpenSearch).
pub fn wrap(inner: Box<dyn Connection>, lang: &'static str, caps: Capabilities, d: Dialect) -> Box<dyn Connection> {
    // ODBC and JDBC only know their database by its dialect.
    let mut c = ReadOnly { inner, lang, session: caps.read_only_session.or_else(|| d.read_only_session()) };
    c.lock_session();
    Box::new(c)
}

impl ReadOnly {
    /// Best effort: a server that only speaks the dialect may not know the statement, and [`reads`] still holds.
    fn lock_session(&mut self) {
        if let Some(sql) = self.session
            && let Err(e) = self.inner.execute(sql, 1)
        {
            tracing::warn!(%e, "the server did not make the session read-only");
        }
    }

    fn check(&self, sql: &str) -> Result<()> {
        if reads(sql, self.lang) { Ok(()) } else { Err(Error::Query(REFUSED.into())) }
    }
}

impl Connection for ReadOnly {
    fn execute(&mut self, sql: &str, limit: usize) -> Result<ResultSet> {
        self.check(sql)?;
        self.inner.execute(sql, limit)
    }
    fn stream(&mut self, sql: &str, limit: usize, sink: Sink) -> Result<StreamEnd> {
        self.check(sql)?;
        self.inner.stream(sql, limit, sink)
    }
    fn canceller(&self) -> Option<Canceller> {
        self.inner.canceller()
    }
    fn reopen(&mut self) -> Result<bool> {
        let new = self.inner.reopen()?;
        if new {
            self.lock_session();
        }
        Ok(new)
    }
    fn tables(&mut self) -> Result<Vec<TableInfo>> {
        self.inner.tables()
    }
    fn objects(&mut self) -> Result<Vec<DbObject>> {
        self.inner.objects()
    }
    fn columns(&mut self, table: &TableRef) -> Result<Vec<ColumnInfo>> {
        self.inner.columns(table)
    }
    fn foreign_keys(&mut self) -> Result<Vec<ForeignKey>> {
        self.inner.foreign_keys()
    }
}

/// Every statement of `text` is known to only read. Anything unrecognised counts as a write.
///
/// shortcut: judged by its words, so a SELECT calling a function that writes passes; only the server's own read-only
/// session (PostgreSQL, MySQL, SQLite) stops that one.
pub fn reads(text: &str, lang: &str) -> bool {
    match lang {
        "CMD" => commands(text).into_iter().all(command_reads),
        "REST" if !requests(text).is_empty() => requests(text).iter().all(|(_, r)| request_reads(r)),
        _ => {
            // MySQL runs what is in `/*! .. */`.
            !text.contains("/*!")
                // `\'` and `['` end a string in one database and not in another: it has to read either way.
                && [text.to_string(), without_escapes(text), without_brackets(text)].iter().all(|t| statements(t).iter().all(|&(a, b)| statement_reads(&code_words(&t[a..b]))))
        }
    }
}

fn without_escapes(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            it.next();
        } else {
            out.push(c);
        }
    }
    out
}

/// `[..]` is a quoted name on SQL Server.
fn without_brackets(s: &str) -> String {
    let mut inside = false;
    s.chars()
        .filter(|c| {
            let was = inside;
            inside = if was { *c != ']' } else { *c == '[' };
            !was && !inside
        })
        .collect()
}

fn statement_reads(words: &[String]) -> bool {
    let w: Vec<&str> = words.iter().map(String::as_str).collect();
    let Some(first) = w.first() else { return true };
    // Looked for everywhere: in a CTE, after EXPLAIN ANALYZE, and because SQL Server needs no `;` between statements.
    let writes = w.iter().any(|x| matches!(*x, "insert" | "update" | "delete" | "merge" | "into" | "call" | "exec" | "execute" | "create" | "alter" | "drop" | "grant" | "revoke"))
        || w.windows(2).any(|p| p == ["truncate", "table"]); // TRUNCATE(x, 2) is a function
    match *first {
        "select" | "with" | "values" | "table" | "use" => !writes,
        "show" => true,
        "explain" | "describe" | "desc" => !writes || !w.iter().any(|x| matches!(*x, "analyze" | "analyse")),
        "pragma" => pragma_reads(&w),
        // Manual commit. `BEGIN READ WRITE` and a block (`BEGIN DELETE .. END`) have other words.
        "begin" | "start" | "commit" | "rollback" | "end" => w[1..].iter().all(|x| matches!(*x, "transaction" | "tran" | "work" | "read" | "only")),
        _ => false,
    }
}

fn pragma_reads(w: &[&str]) -> bool {
    const ASKS: [&str; 13] = [
        "table_info", "table_xinfo", "table_list", "index_list", "index_info", "index_xinfo", "foreign_key_list", "foreign_key_check", "integrity_check", "quick_check", "database_list",
        "collation_list", "compile_options",
    ];
    // The name may follow a schema. Any other pragma only reads while it is given no value.
    w.iter().skip(1).take(2).any(|x| ASKS.contains(x)) || (w.len() == 2 && !matches!(w[1], "optimize" | "wal_checkpoint" | "incremental_vacuum" | "shrink_memory"))
}

/// A Redis / Valkey command.
fn command_reads(line: &str) -> bool {
    let line = line.trim_end_matches(';').to_ascii_lowercase();
    let mut w = line.split_whitespace();
    let (first, second) = (w.next().unwrap_or_default(), w.next().unwrap_or_default());
    match first {
        "get" | "mget" | "strlen" | "getrange" | "substr" | "getbit" | "bitcount" | "bitpos" | "bitfield_ro" | "exists" | "type" | "ttl" | "pttl" | "expiretime" | "pexpiretime" | "keys" | "scan"
        | "dbsize" | "randomkey" | "dump" | "object" | "sort_ro" | "hget" | "hmget" | "hgetall" | "hkeys" | "hvals" | "hlen" | "hexists" | "hstrlen" | "hscan" | "hrandfield" | "httl" | "llen"
        | "lrange" | "lindex" | "lpos" | "smembers" | "sismember" | "smismember" | "scard" | "sscan" | "srandmember" | "sinter" | "sunion" | "sdiff" | "sintercard" | "zrange" | "zrangebyscore"
        | "zrevrange" | "zrevrangebyscore" | "zrangebylex" | "zrevrangebylex" | "zscore" | "zmscore" | "zcard" | "zcount" | "zlexcount" | "zrank" | "zrevrank" | "zscan" | "zrandmember" | "zinter"
        | "zunion" | "zdiff" | "zintercard" | "xrange" | "xrevrange" | "xlen" | "xread" | "xinfo" | "xpending" | "pfcount" | "geopos" | "geodist" | "geohash" | "geosearch" | "georadius_ro"
        | "georadiusbymember_ro" | "json.get" | "json.mget" | "json.type" | "json.strlen" | "json.arrlen" | "json.objkeys" | "json.objlen" | "eval_ro" | "evalsha_ro" | "fcall_ro" | "info" | "ping"
        | "echo" | "select" | "time" | "lastsave" | "role" | "lolwut" => true,
        "config" => second == "get",
        "memory" => matches!(second, "usage" | "stats" | "doctor"),
        "slowlog" => matches!(second, "get" | "len"),
        "latency" => matches!(second, "latest" | "history" | "doctor"),
        "client" => matches!(second, "list" | "info" | "id" | "getname"),
        "acl" => matches!(second, "list" | "users" | "whoami" | "getuser" | "cat"),
        "cluster" => matches!(second, "info" | "nodes" | "slots" | "shards" | "keyslot" | "myid" | "countkeysinslot" | "getkeysinslot"),
        "command" => matches!(second, "" | "count" | "docs" | "info" | "list" | "getkeys"),
        "pubsub" => true,
        "module" | "function" => second == "list",
        "script" => second == "exists",
        _ => false,
    }
}

/// An Elasticsearch / OpenSearch console request.
fn request_reads(r: &str) -> bool {
    let mut w = r.split_whitespace();
    let (method, path) = (w.next().unwrap_or_default().to_ascii_uppercase(), w.next().unwrap_or_default());
    if matches!(method.as_str(), "GET" | "HEAD") {
        return true;
    }
    // The first endpoint decides: `/logs/_doc/_search` writes a document called `_search`.
    let path = path.split('?').next().unwrap_or_default();
    method == "POST"
        && match path.split('/').find(|s| s.starts_with('_') && !matches!(*s, "_plugins" | "_opendistro" | "_all")) {
            // OpenSearch SQL can delete.
            Some("_sql") => !r.to_ascii_lowercase().contains("delete"),
            Some(s) => matches!(s, "_search" | "_msearch" | "_count" | "_mget" | "_validate" | "_explain" | "_analyze" | "_field_caps" | "_query" | "_ppl" | "_render" | "_termvectors" | "_rank_eval"),
            None => false,
        }
}

/// `text` updates, deletes, drops or truncates something, so a production connection asks first.
pub fn destroys(text: &str, lang: &str) -> bool {
    match lang {
        "CMD" => commands(text).iter().any(|l| {
            let first = l.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
            matches!(first.as_str(), "del" | "unlink" | "getdel" | "hdel" | "flushdb" | "flushall")
        }),
        "REST" if !requests(text).is_empty() => requests(text).iter().any(|(_, r)| {
            let mut w = r.split_whitespace();
            w.next().is_some_and(|m| m.eq_ignore_ascii_case("DELETE")) || (!request_reads(r) && w.next().is_some_and(|p| p.contains("_by_query") || p.contains("_sql")))
        }),
        _ => statements(text).iter().any(|&(a, b)| {
            let mut words = code_words(&text[a..b]);
            // SELECT .. FOR UPDATE and FOR NO KEY UPDATE only lock rows.
            for i in (1..words.len()).rev() {
                if words[i] == "update" && matches!(words[i - 1].as_str(), "for" | "key") {
                    words.remove(i);
                }
            }
            // `ON DELETE CASCADE` in a CREATE and GRANT DELETE touch no rows.
            !matches!(words.first().map(String::as_str), Some("insert" | "create" | "grant" | "revoke" | "comment"))
                && !statement_reads(&words)
                && words.iter().any(|w| matches!(w.as_str(), "update" | "delete" | "drop" | "truncate" | "merge"))
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use datrix_core::{ConnectionConfig, Driver};

    #[test]
    fn only_known_reads_pass() {
        for ok in [
            "SELECT * FROM t WHERE a = 'delete' -- drop", "(SELECT 1) UNION (SELECT 2)", "WITH a AS (SELECT 1) SELECT * FROM a", "SHOW CREATE TABLE t", "SELECT TRUNCATE(1.23, 1)", "EXPLAIN DELETE FROM t",
            "EXPLAIN ANALYZE SELECT 1", "EXPLAIN QUERY PLAN SELECT 1", "PRAGMA table_info(t)", "PRAGMA main.table_info('t')", "PRAGMA user_version", "BEGIN", "BEGIN TRANSACTION", "COMMIT", "ROLLBACK", "USE db",
            "SELECT 'it\\'s'", "SELECT a[1] FROM t", "SELECT REPLACE(a, 'x', 'y') FROM t", "",
        ] {
            assert!(reads(ok, "SQL"), "{ok}");
        }
        for bad in [
            "DELETE FROM t", "-- c\nUPDATE t SET a = 1", "SELECT 1; DROP TABLE t", "SELECT 1 DELETE FROM t", "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d", "SELECT * INTO u FROM t",
            "EXPLAIN ANALYZE DELETE FROM t", "explain (analyse) delete from t", "CALL p()", "EXEC sp_who2", "TRUNCATE t", "PRAGMA query_only = OFF", "PRAGMA query_only(0)", "PRAGMA user_version(5)", "PRAGMA optimize",
            "BEGIN READ WRITE", "BEGIN DELETE FROM t END", "BEGIN p", "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE", "VACUUM", "/*! DELETE FROM t */", "DO $$ BEGIN DELETE FROM t; END $$", "COPY t FROM '/x'",
            // Hidden behind what another database reads as the end of a string.
            "SELECT '\\''; DELETE FROM t; -- '", "SELECT 1 AS [']; DELETE FROM t --']",
        ] {
            assert!(!reads(bad, "SQL"), "{bad}");
        }
        for (text, ok) in [("GET a\n# note\nHGETALL h", true), ("CONFIG GET *", true), ("SELECT 3", true), ("GET a\nDEL a", false), ("CONFIG SET a b", false), ("\"DEL\" a", false), ("GETDEL a", false), ("EVAL x 0", false)] {
            assert_eq!(reads(text, "CMD"), ok, "{text}");
        }
        for (text, ok) in [
            ("GET /_cat/indices", true), ("POST /logs/_search?size=1\n{}", true), ("POST /_plugins/_sql\n{\"query\": \"SELECT 1\"}", true), ("SELECT * FROM logs", true), ("DELETE /logs", false),
            ("POST /logs/_doc/_search\n{}", false), ("GET /a\nPUT /b", false), ("POST /_plugins/_sql\n{\"query\": \"DELETE FROM a\"}", false), ("POST /logs/_delete_by_query\n{}", false), ("DELETE FROM logs", false),
        ] {
            assert_eq!(reads(text, "REST"), ok, "{text}");
        }
    }

    #[test]
    fn production_asks_before_data_goes() {
        for yes in ["UPDATE t SET a = 1 WHERE b = 2", "DELETE FROM t WHERE a = 1", "SELECT 1; DROP TABLE t", "TRUNCATE t", "TRUNCATE TABLE t", "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d", "ALTER TABLE t DELETE WHERE a = 1"] {
            assert!(destroys(yes, "SQL"), "{yes}");
        }
        for no in ["SELECT * FROM t FOR UPDATE", "SELECT 1 FROM t FOR NO KEY UPDATE", "INSERT INTO t VALUES (1)", "CREATE TABLE c(a int REFERENCES t ON DELETE CASCADE)", "EXPLAIN DELETE FROM t", "SELECT 'drop'"] {
            assert!(!destroys(no, "SQL"), "{no}");
        }
        assert!(destroys("GET a\nunlink a", "CMD") && !destroys("SET a 1", "CMD"));
        assert!(destroys("DELETE /logs/_doc/1", "REST") && destroys("POST /a/_update_by_query\n{}", "REST") && !destroys("POST /a/_search", "REST"));
    }

    fn sqlite() -> Box<dyn Connection> {
        let cfg = ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
        let mut c = datrix_sqlite::SqliteDriver.connect(&cfg).unwrap();
        c.execute("CREATE TABLE t(a INTEGER PRIMARY KEY)", 1).unwrap();
        c.execute("INSERT INTO t VALUES (1)", 1).unwrap();
        c
    }

    #[test]
    fn nothing_is_written_through_a_read_only_connection() {
        let mut c = wrap(sqlite(), "SQL", Capabilities::for_driver("sqlite"), Dialect::Ansi);
        let t = TableRef::new("", "t");
        let e = crate::commands::insert_row::execute(c.as_mut(), Dialect::Ansi, &t, &[("a".to_string(), "2".to_string())].into()).unwrap_err();
        assert!(e.to_string().contains("read-only"), "{e}");
        assert!(c.stream("DELETE FROM t", 1, &mut |_| std::ops::ControlFlow::Continue(())).is_err());
        assert_eq!(c.execute("SELECT count(*) FROM t", 1).unwrap().rows[0][0], datrix_core::Value::Int(1));
        assert_eq!(c.tables().unwrap().len(), 1);
        // The database refuses too, should a write ever look like a read.
        assert_eq!(c.execute("PRAGMA query_only", 1).unwrap().rows[0][0], datrix_core::Value::Int(1));
    }

    /// The server itself refuses writes, also in a transaction. Needs DATRIX_TEST_PG / DATRIX_TEST_MYSQL.
    #[test]
    fn servers_hold_the_session_read_only() {
        for (mut inner, d) in crate::live::servers() {
            let t = "dx_read_only";
            inner.execute(&format!("DROP TABLE IF EXISTS {t}"), 1).unwrap();
            inner.execute(&format!("CREATE TABLE {t}(a int)"), 1).unwrap();
            let mut c = ReadOnly { inner, lang: "SQL", session: d.read_only_session() };
            c.lock_session();
            assert!(c.inner.execute(&format!("INSERT INTO {t} VALUES (1)"), 1).is_err(), "{d:?}");
            c.execute("BEGIN", 1).unwrap();
            assert!(c.inner.execute(&format!("INSERT INTO {t} VALUES (1)"), 1).is_err(), "{d:?} in a transaction");
            c.execute("ROLLBACK", 1).unwrap();
            assert!(c.execute(&format!("SELECT * FROM {t}"), 1).unwrap().rows.is_empty());
            let write = if d == Dialect::MySql { "SET SESSION TRANSACTION READ WRITE" } else { "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE" };
            c.inner.execute(write, 1).unwrap();
            c.inner.execute(&format!("DROP TABLE {t}"), 1).unwrap();
        }
    }
}
