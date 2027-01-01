//! Read-only connections: a wrapper every use case and the console go through, so no path to the database can skip it.

use crate::queries::sqlsplit::{code_words, command_name, commands, documents, readings, requests, worded};
use datrix_core::{Canceller, Capabilities, ColumnInfo, Connection, DbObject, Dialect, Error, ForeignKey, Result, ResultSet, Sink, StreamEnd, TableInfo, TableRef};

pub const REFUSED: &str = "Not run: this connection is read-only, and only statements known to read are allowed. Turn Read-only off in the connection's settings to change data.";

const TX_IN_SCRIPT: &str = "Not run: on a read-only connection, run BEGIN, COMMIT and ROLLBACK as statements of their own (Run script does).";

/// Refuses everything [`reads`] does not recognise. The server refuses writes too, where it can: `session` sets that
/// once, and PostgreSQL runs each statement in a read-only transaction, which leaves nothing behind on a connection
/// that PgBouncer shares with others.
struct ReadOnly {
    inner: Box<dyn Connection>,
    lang: &'static str,
    dialect: Dialect,
    session: Option<&'static str>,
    /// The user's own transaction is open (PostgreSQL).
    in_tx: bool,
}

/// Makes `inner` read-only. What it lets through is judged in the driver's query language (`caps.query_language`).
pub fn wrap(inner: Box<dyn Connection>, caps: Capabilities, d: Dialect) -> Box<dyn Connection> {
    // ODBC and JDBC only know their database by its dialect.
    let mut c = ReadOnly { inner, lang: caps.query_language.label(), dialect: d, session: caps.read_only_session.or_else(|| d.read_only_session()), in_tx: false };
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

    fn guarded<T>(&mut self, sql: &str, run: impl FnOnce(&mut dyn Connection, &str) -> Result<T>) -> Result<T> {
        if !reads(sql, self.lang, self.dialect) {
            return Err(Error::Query(REFUSED.into()));
        }
        if self.dialect != Dialect::Postgres {
            return run(self.inner.as_mut(), sql);
        }
        let first_words: Vec<Vec<String>> = readings(self.dialect).into_iter().map(|l| worded(sql, l).into_iter().map(|(_, _, mut w)| w.swap_remove(0)).collect()).collect();
        let is_tx = |w: &String| matches!(w.as_str(), "begin" | "start" | "commit" | "rollback" | "end");
        if let Some(words) = first_words.iter().find(|w| w.iter().any(is_tx)) {
            // What follows a COMMIT in the same text would run outside the read-only transaction.
            if first_words.iter().any(|w| w.len() > 1) {
                return Err(Error::Query(TX_IN_SCRIPT.into()));
            }
            let opens = matches!(words[0].as_str(), "begin" | "start");
            let r = run(self.inner.as_mut(), if opens { "BEGIN READ ONLY" } else { sql });
            self.in_tx = if opens { self.in_tx || r.is_ok() } else { false };
            return r;
        }
        if self.in_tx {
            return run(self.inner.as_mut(), sql);
        }
        self.inner.execute("BEGIN READ ONLY", 1)?;
        let r = run(self.inner.as_mut(), sql);
        if let Err(e) = self.inner.execute("ROLLBACK", 1) {
            tracing::warn!(%e, "the read-only transaction did not end");
        }
        r
    }
}

impl Connection for ReadOnly {
    fn execute(&mut self, sql: &str, limit: usize) -> Result<ResultSet> {
        self.guarded(sql, |c, sql| c.execute(sql, limit))
    }
    fn stream(&mut self, sql: &str, limit: usize, sink: Sink) -> Result<StreamEnd> {
        self.guarded(sql, |c, sql| c.stream(sql, limit, sink))
    }
    fn canceller(&self) -> Option<Canceller> {
        self.inner.canceller()
    }
    fn in_transaction(&self) -> Option<bool> {
        self.inner.in_transaction()
    }
    fn closed(&self) -> bool {
        self.inner.closed()
    }
    fn lost(&self) -> bool {
        self.inner.lost()
    }
    fn reopen(&mut self) -> Result<bool> {
        let new = self.inner.reopen()?;
        if new {
            self.in_tx = false;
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
/// mode (PostgreSQL, MySQL, SQLite, DuckDB) stops that one.
pub fn reads(text: &str, lang: &str, d: Dialect) -> bool {
    match lang {
        "CMD" => commands(text).into_iter().all(command_reads),
        "REST" if !requests(text).is_empty() => requests(text).iter().all(|(_, r)| request_reads(r)),
        "JSON" => documents(text).iter().all(|(_, d)| document_reads(d)),
        // MySQL and MariaDB run what is in these comments.
        _ => !text.contains("/*!") && !text.contains("/*M!") && readings(d).into_iter().all(|l| worded(text, l).iter().all(|(a, b, w)| statement_reads(&text[*a..*b], w, d))),
    }
}

/// `words` are those of the statement `sql`.
fn statement_reads(sql: &str, words: &[String], d: Dialect) -> bool {
    let w: Vec<&str> = words.iter().map(String::as_str).collect();
    let Some(first) = w.first() else { return true };
    // Looked for everywhere: in a CTE, after EXPLAIN ANALYZE, and because SQL Server needs no `;` between statements.
    let writes = w.iter().any(|x| matches!(*x, "insert" | "update" | "delete" | "merge" | "into" | "call" | "exec" | "execute" | "create" | "alter" | "drop" | "grant" | "revoke"))
        || w.windows(2).any(|p| p == ["truncate", "table"]) // TRUNCATE(x, 2) is a function
        // Ansi is also every database that is not recognised.
        || (matches!(d, Dialect::SqlServer | Dialect::Ansi) && starts_tsql(&w));
    match *first {
        "select" | "with" | "values" | "table" | "use" => !writes,
        "from" | "summarize" | "pivot" | "unpivot" if d == Dialect::DuckDb => !writes,
        "show" => true,
        // DuckDB runs a COPY .. TO a file there, on a read-only database too.
        "explain" if d == Dialect::DuckDb && !explains_read(&w) => !w.iter().any(|x| matches!(*x, "analyze" | "analyse" | "copy")),
        "explain" | "describe" | "desc" => !writes || !w.iter().any(|x| matches!(*x, "analyze" | "analyse")),
        "pragma" => pragma_reads(sql),
        // Manual commit. `BEGIN READ WRITE` and a block (`BEGIN DELETE .. END`) have other words.
        "begin" | "start" | "commit" | "rollback" | "end" => w[1..].iter().all(|x| matches!(*x, "transaction" | "tran" | "work" | "read" | "only")),
        _ => false,
    }
}

/// The statement after EXPLAIN and its options is a query.
fn explains_read(w: &[&str]) -> bool {
    let options = ["analyze", "analyse", "verbose", "format", "text", "json", "html", "graphviz", "yaml", "mermaid"];
    w[1..].iter().find(|x| !options.contains(x)).is_some_and(|x| matches!(*x, "select" | "with" | "values" | "table" | "from" | "summarize" | "pivot" | "unpivot"))
}

/// The other SQL Server statements that change something. All but the pairs are reserved words there, so they cannot be
/// a column without quotes.
fn starts_tsql(w: &[&str]) -> bool {
    w.iter().any(|x| matches!(*x, "backup" | "restore" | "dbcc" | "kill" | "shutdown" | "deny" | "reconfigure" | "set" | "revert" | "writetext" | "updatetext"))
        || w.windows(2).any(|p| matches!(p, ["disable" | "enable", "trigger"] | ["send", "on"] | ["begin" | "end" | "move", "conversation" | "dialog"]))
        || w.contains(&"receive")
}

fn pragma_reads(sql: &str) -> bool {
    const ASKS: [&str; 13] = [
        "table_info", "table_xinfo", "table_list", "index_list", "index_info", "index_xinfo", "foreign_key_list", "foreign_key_check", "integrity_check", "quick_check", "database_list",
        "collation_list", "compile_options",
    ];
    // The name may follow a schema, and a value (also a quoted one) follows `=` or `(`. Any other pragma only reads
    // while it is given none.
    let (name, value) = sql.split_once(['=', '(']).map_or((sql, false), |(n, _)| (n, true));
    let w = code_words(name);
    let Some(name) = w.get(1..).and_then(<[String]>::last) else { return false };
    ASKS.contains(&name.as_str()) || (!value && !matches!(name.as_str(), "optimize" | "wal_checkpoint" | "incremental_vacuum" | "shrink_memory"))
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
    let plugin = path.contains("/_plugins/") || path.contains("/_opendistro/");
    method == "POST"
        // `%5Fdoc` is `_doc`.
        && !path.to_ascii_lowercase().contains("%5f")
        && match path.split('/').find(|s| s.starts_with('_') && !matches!(*s, "_plugins" | "_opendistro" | "_all")) {
            // OpenSearch SQL can delete, and JSON can spell a letter as `\u0044`.
            Some("_sql") => !r.to_ascii_lowercase().contains("delete") && !r.contains("\\u"),
            // ES|QL; in OpenSearch `_plugins/_query` manages data sources.
            Some("_query") => !plugin,
            Some(s) => matches!(s, "_search" | "_msearch" | "_count" | "_mget" | "_validate" | "_explain" | "_analyze" | "_field_caps" | "_ppl" | "_render" | "_termvectors" | "_rank_eval"),
            None => false,
        }
}

/// A MongoDB console command, by its name. An aggregation that writes its result (`$out`, `$merge`) is a write, and
/// JSON can spell a letter as `\u0024`.
fn document_reads(d: &str) -> bool {
    let reads = matches!(
        command_name(d).unwrap_or_default(),
        "find" | "aggregate" | "count" | "distinct" | "explain" | "listCollections" | "listDatabases" | "listIndexes" | "dbStats" | "collStats" | "dataSize" | "serverStatus"
            | "buildInfo" | "hostInfo" | "ping" | "hello" | "isMaster" | "ismaster" | "currentOp" | "connectionStatus" | "usersInfo" | "rolesInfo" | "replSetGetStatus" | "getLog"
            | "top" | "getParameter" | "getCmdLineOpts" | "listCommands" | "whatsmyuri"
    );
    reads && !d.contains("\\u") && !d.contains("\"$out\"") && !d.contains("\"$merge\"")
}

/// `text` updates, deletes, drops or truncates something, so a production connection asks first.
pub fn destroys(text: &str, lang: &str, d: Dialect) -> bool {
    match lang {
        "CMD" => commands(text).into_iter().any(command_destroys),
        "REST" if !requests(text).is_empty() => requests(text).iter().any(|(_, r)| request_destroys(r)),
        // Anything but a read or a command that only adds.
        "JSON" => documents(text).iter().any(|(_, d)| !document_reads(d) && !matches!(command_name(d), Some("insert" | "create" | "createIndexes"))),
        _ => readings(d).into_iter().any(|l| worded(text, l).into_iter().any(|(a, b, w)| statement_destroys(&text[a..b], w, d))),
    }
}

fn destroying(word: &str) -> bool {
    matches!(word, "update" | "delete" | "drop" | "truncate" | "merge")
}

fn statement_destroys(sql: &str, mut words: Vec<String>, d: Dialect) -> bool {
    match words[0].as_str() {
        // The SQL they run is in a string or a `$$` body.
        "do" | "exec" | "execute" => return sql.split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| destroying(&w.to_ascii_lowercase())),
        // It drops the one that is there.
        "create" if words[1..].starts_with(&["or".into(), "replace".into(), "table".into()]) => return true,
        // Only defines what would run later, and takes the rest of the batch on SQL Server.
        "create" if words.iter().skip(1).take(6).any(|w| matches!(w.as_str(), "trigger" | "function" | "procedure" | "proc" | "event" | "rule" | "policy" | "package")) => return false,
        "comment" => return false,
        // The privileges come before TO / FROM.
        "grant" | "revoke" | "deny" => {
            let n = words.iter().position(|w| matches!(w.as_str(), "to" | "from")).unwrap_or(words.len());
            words.drain(1..n);
        }
        _ => {}
    }
    // These touch no rows, or are an upsert: FOR UPDATE, FOR NO KEY UPDATE, ON DUPLICATE KEY UPDATE, ON CONFLICT DO UPDATE,
    // ON DELETE CASCADE, ON UPDATE CURRENT_TIMESTAMP.
    for i in (1..words.len()).rev() {
        let before = words[i - 1].as_str();
        if (words[i] == "update" && matches!(before, "for" | "key" | "do" | "on")) || (words[i] == "delete" && before == "on") {
            words.remove(i);
        }
    }
    !statement_reads(sql, &words, d) && words.iter().any(|w| destroying(w))
}

/// A Redis / Valkey command that removes keys, or values from one.
fn command_destroys(line: &str) -> bool {
    // redis-cli takes a quoted command name too.
    let first = line.split_whitespace().next().unwrap_or_default().replace(['"', '\''], "").to_ascii_lowercase();
    matches!(
        first.as_str(),
        "del" | "unlink" | "getdel" | "hdel" | "hgetdel" | "flushdb" | "flushall" | "srem" | "spop" | "lrem" | "ltrim" | "lpop" | "rpop" | "lmpop" | "blpop" | "brpop" | "blmpop" | "zrem"
            | "zremrangebyrank" | "zremrangebyscore" | "zremrangebylex" | "zpopmin" | "zpopmax" | "zmpop" | "bzpopmin" | "bzpopmax" | "bzmpop" | "xdel" | "xdelex" | "xackdel" | "xtrim"
            | "json.del" | "json.forget" | "json.clear"
    )
}

/// An Elasticsearch / OpenSearch request that deletes or changes documents that are there.
fn request_destroys(r: &str) -> bool {
    let mut w = r.split_whitespace();
    let (method, path) = (w.next().unwrap_or_default(), w.next().unwrap_or_default());
    let bulk = || {
        r.lines().skip(1).any(|l| {
            let l: String = l.split_whitespace().collect();
            l.starts_with("{\"delete\"") || l.starts_with("{\"update\"")
        })
    };
    method.eq_ignore_ascii_case("DELETE") || (!request_reads(r) && (path.contains("_by_query") || path.contains("_sql") || (path.contains("_bulk") && bulk())))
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
            assert!(reads(ok, "SQL", Dialect::Ansi), "{ok}");
        }
        for bad in [
            "DELETE FROM t", "-- c\nUPDATE t SET a = 1", "SELECT 1; DROP TABLE t", "SELECT 1 DELETE FROM t", "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d", "SELECT * INTO u FROM t",
            "EXPLAIN ANALYZE DELETE FROM t", "explain (analyse) delete from t", "CALL p()", "EXEC sp_who2", "TRUNCATE t", "PRAGMA query_only = OFF", "PRAGMA query_only(0)", "PRAGMA user_version(5)", "PRAGMA optimize",
            "BEGIN READ WRITE", "BEGIN DELETE FROM t END", "BEGIN p", "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE", "VACUUM", "/*! DELETE FROM t */", "DO $$ BEGIN DELETE FROM t; END $$", "COPY t FROM '/x'",
            // Hidden behind what another database reads as the end of a string.
            "SELECT '\\''; DELETE FROM t; -- '", "SELECT 1 AS [']; DELETE FROM t --']",
        ] {
            assert!(!reads(bad, "SQL", Dialect::Ansi), "{bad}");
        }
        for (text, ok) in [("GET a\n# note\nHGETALL h", true), ("CONFIG GET *", true), ("SELECT 3", true), ("GET a\nDEL a", false), ("CONFIG SET a b", false), ("\"DEL\" a", false), ("GETDEL a", false), ("EVAL x 0", false)] {
            assert_eq!(reads(text, "CMD", Dialect::Ansi), ok, "{text}");
        }
        for (text, ok) in [
            ("GET /_cat/indices", true), ("POST /logs/_search?size=1\n{}", true), ("POST /_plugins/_sql\n{\"query\": \"SELECT 1\"}", true), ("SELECT * FROM logs", true), ("DELETE /logs", false),
            ("POST /logs/_doc/_search\n{}", false), ("GET /a\nPUT /b", false), ("POST /_plugins/_sql\n{\"query\": \"DELETE FROM a\"}", false), ("POST /logs/_delete_by_query\n{}", false), ("DELETE FROM logs", false),
        ] {
            assert_eq!(reads(text, "REST", Dialect::Ansi), ok, "{text}");
        }
        for (text, ok) in [
            ("{\"find\": \"u\", \"filter\": {\"a\": \"delete\"}}\n// {\"drop\": \"u\"}", true), ("{\"aggregate\": \"u\", \"pipeline\": [], \"$db\": \"x\"}", true), ("{\"serverStatus\": 1}", true), ("", true),
            ("{\"find\": \"u\"}\n{\"delete\": \"u\", \"deletes\": []}", false), ("{\"aggregate\": \"u\", \"pipeline\": [{\"$out\": \"v\"}]}", false), ("{\"aggregate\": \"u\", \"pipeline\": [{\"\\u0024merge\": \"v\"}]}", false),
            ("{\"\\u0066ind\": \"u\"}", false), ("{\"Find\": \"u\"}", false), ("find users", false), ("{\"$db\": \"a\", \"drop\": \"u\"}", false), ("{\"insert\": \"u\", \"documents\": [{\"x\": \"}{\\\"find\"}]}", false),
        ] {
            assert_eq!(reads(text, "JSON", Dialect::Ansi), ok, "{text}");
        }
    }

    #[test]
    fn production_asks_before_data_goes() {
        for yes in ["UPDATE t SET a = 1 WHERE b = 2", "DELETE FROM t WHERE a = 1", "SELECT 1; DROP TABLE t", "TRUNCATE t", "TRUNCATE TABLE t", "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d", "ALTER TABLE t DELETE WHERE a = 1"] {
            assert!(destroys(yes, "SQL", Dialect::Ansi), "{yes}");
        }
        for no in ["SELECT * FROM t FOR UPDATE", "SELECT 1 FROM t FOR NO KEY UPDATE", "INSERT INTO t VALUES (1)", "CREATE TABLE c(a int REFERENCES t ON DELETE CASCADE)", "EXPLAIN DELETE FROM t", "SELECT 'drop'"] {
            assert!(!destroys(no, "SQL", Dialect::Ansi), "{no}");
        }
        for (text, yes) in [("GET a\nunlink a", true), ("SET a 1", false), ("LTRIM jobs 1 0", true), ("ZREMRANGEBYRANK board 0 -1", true), ("JSON.DEL doc", true), ("\"DEL\" a", true), ("SADD a 1", false)] {
            assert_eq!(destroys(text, "CMD", Dialect::Ansi), yes, "{text}");
        }
        for (text, yes) in [
            ("DELETE /logs/_doc/1", true), ("POST /a/_update_by_query\n{}", true), ("POST /a/_search", false), ("POST /logs/_bulk\n{ \"delete\": {\"_id\": \"1\"}}", true),
            ("POST /_bulk\n{\"update\":{\"_id\":\"1\"}}\n{\"doc\":{}}", true), ("POST /logs/_bulk\n{\"index\":{}}\n{\"a\":\"delete\"}", false),
        ] {
            assert_eq!(destroys(text, "REST", Dialect::Ansi), yes, "{text}");
        }
        for (text, yes) in [("{\"update\": \"u\", \"updates\": []}", true), ("{\"drop\": \"u\"}", true), ("{\"nosuch\": 1}", true), ("{\"insert\": \"u\", \"documents\": []}", false), ("{\"find\": \"u\"}", false)] {
            assert_eq!(destroys(text, "JSON", Dialect::Ansi), yes, "{text}");
        }
    }

    /// Each text does something else in the database it is written for than a reader of plain SQL expects.
    #[test]
    fn a_text_is_read_the_way_its_database_does() {
        use Dialect::*;
        for (bad, d) in [
            ("SELECT 1 RESTORE DATABASE a FROM DISK = 'x'", SqlServer), ("SELECT 1 SHUTDOWN", SqlServer), ("SELECT 1 SET NOCOUNT ON", SqlServer), ("SELECT 1 DISABLE TRIGGER x ON t", SqlServer),
            ("SELECT 1 AS a$$; DELETE FROM t", SqlServer), ("SELECT 1 AS a$$; DELETE FROM t", Postgres), ("SELECT 1 /* /* */ ' */ DELETE FROM t --'", SqlServer), ("SELECT 1 AS [a'], 2 AS a$$; DELETE FROM t --']", SqlServer),
            ("SELECT E'\\''; DELETE FROM t --'", Postgres), ("SELECT '\\''; DELETE FROM t -- '", MySql), ("SELECT '\\'; DELETE FROM t -- '", MySql), ("SELECT 5--1; DELETE FROM t", MySql),
            ("/*M! DELETE FROM t */", MySql), ("SELECT 1 # '\n; DELETE FROM t -- '", MySql), ("PRAGMA query_only = 'off'", Ansi), ("PRAGMA query_only = table_list", Ansi), ("PRAGMA query_only /* table_info */ ('off')", Ansi),
        ] {
            assert!(!reads(bad, "SQL", d), "{d:?}: {bad}");
            assert!(!reads(bad, "SQL", Ansi) || bad.contains("--1"), "unknown database: {bad}");
        }
        for (ok, d) in [
            ("SELECT 'it\\'s'", MySql), ("SELECT 1 # don't delete", MySql), ("SELECT [update] FROM t", SqlServer), ("SELECT $a$ delete; $a$", Postgres), ("SELECT E'it\\'s'", Postgres), ("SELECT a /* /* */ delete */ FROM t", Postgres),
            ("SELECT set, backup FROM t", Postgres), ("SELECT a FROM t --update later", Ansi), ("PRAGMA table_info = 't'", Ansi), ("PRAGMA main.user_version", Ansi),
        ] {
            assert!(reads(ok, "SQL", d), "{d:?}: {ok}");
        }
        for (text, ok) in [("FROM t", true), ("SUMMARIZE t", true), ("PIVOT t ON a USING sum(b)", true), ("SELECT E'it\\'s'", true), ("FROM t; DROP TABLE t", false), ("COPY t TO 'x.csv'", false), ("ATTACH 'x' AS y", false), ("INSTALL httpfs", false), ("EXPLAIN ANALYZE COPY t TO 'x.csv'", false), ("EXPLAIN (\"ANALYZE\") COPY t TO 'x.csv'", false), ("EXPLAIN ANALYZE SET threads = 1", false),
            ("EXPLAIN ANALYZE SELECT copy FROM t", true), ("EXPLAIN (ANALYZE, FORMAT json) FROM t", true), ("EXPLAIN DELETE FROM t", true), ("EXPLAIN ANALYZE DELETE FROM t", false), ("SELECT $$'$$; DELETE FROM t --'", false)] {
            assert_eq!(reads(text, "SQL", DuckDb), ok, "{text}");
        }
        assert!(!reads("FROM t", "SQL", Ansi));
        for text in ["POST /_plugins/_query/_datasources\n{}", "POST /logs/%5fdoc/_search\n{}", "POST /_plugins/_sql\n{\"query\": \"\\u0044ELETE FROM a\"}"] {
            assert!(!reads(text, "REST", Ansi), "{text}");
        }
        assert!(reads("POST /_query\n{\"query\": \"FROM logs\"}", "REST", Ansi));

        for (yes, d) in [
            ("INSERT INTO n VALUES ('it\\'s'); DELETE FROM u WHERE id = 1", MySql), ("# don't\nDELETE FROM u WHERE id = 1", MySql), ("/*!50000 DELETE FROM u WHERE id = 1 */", MySql),
            ("DO $$ BEGIN DELETE FROM u WHERE id < 9; END $$", Postgres), ("DO 'BEGIN DROP TABLE u; END'", Postgres), ("EXEC('DELETE FROM u WHERE id = 1')", SqlServer), ("CREATE OR REPLACE TABLE function AS SELECT 1", DuckDb), ("create or replace table t(a int)", MySql),
            ("INSERT INTO a SELECT * FROM o\nDELETE FROM o WHERE y < 2020", SqlServer), ("CREATE TABLE b(a int) DROP TABLE u", SqlServer), ("GRANT SELECT ON t TO x DELETE FROM u WHERE id = 1", SqlServer),
        ] {
            assert!(destroys(yes, "SQL", d), "{d:?}: {yes}");
        }
        for (no, d) in [
            ("GRANT SELECT, DELETE ON t TO x", Postgres), ("REVOKE UPDATE (a) ON t FROM x", Postgres), ("CREATE TRIGGER x AFTER DELETE ON t FOR EACH ROW EXECUTE FUNCTION f()", Postgres), ("DO $$ BEGIN PERFORM 1; END $$", Postgres),
            ("INSERT INTO t VALUES (1) ON CONFLICT (a) DO UPDATE SET a = 2", Postgres), ("INSERT INTO t VALUES (1) ON DUPLICATE KEY UPDATE a = 2", MySql), ("CREATE TABLE t(a timestamp ON UPDATE CURRENT_TIMESTAMP)", MySql),
            ("CREATE OR ALTER PROCEDURE p AS DELETE FROM t", SqlServer), ("EXEC sp_update_stats", SqlServer), ("CREATE OR REPLACE VIEW v AS SELECT 1", DuckDb), ("CREATE TABLE t AS SELECT 1", DuckDb),
        ] {
            assert!(!destroys(no, "SQL", d), "{d:?}: {no}");
        }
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
        let mut c = wrap(sqlite(), Capabilities::for_driver("sqlite"), Dialect::Ansi);
        let t = TableRef::new("", "t");
        let e = crate::commands::insert_row::execute(c.as_mut(), Dialect::Ansi, &t, &[("a".to_string(), "2".to_string())].into()).unwrap_err();
        assert!(e.to_string().contains("read-only"), "{e}");
        assert!(c.stream("DELETE FROM t", 1, &mut |_| std::ops::ControlFlow::Continue(())).is_err());
        assert_eq!(c.execute("SELECT count(*) FROM t", 1).unwrap().rows[0][0], datrix_core::Value::Int(1));
        assert_eq!(c.tables().unwrap().len(), 1);
        // The database refuses too, should a write ever look like a read.
        assert_eq!(c.execute("PRAGMA query_only", 1).unwrap().rows[0][0], datrix_core::Value::Int(1));
    }

    #[test]
    fn the_driver_language_decides_what_reads() {
        // A MongoDB connection: its commands are judged as MongoDB commands, not as SQL.
        let caps = Capabilities::for_driver("mongodb");
        let mut c = wrap(sqlite(), Capabilities { read_only_session: None, ..caps }, Dialect::Ansi);
        assert_eq!(c.execute("{\"drop\": \"t\"}", 1).unwrap_err().to_string(), REFUSED);
        assert_eq!(c.execute("SELECT 1", 1).unwrap_err().to_string(), REFUSED, "SQL is no MongoDB command");
        assert_ne!(c.execute("{\"find\": \"t\"}", 1).unwrap_err().to_string(), REFUSED, "a read gets through (SQLite then fails on it)");
    }

    /// The server itself refuses writes, also in a transaction, and PostgreSQL keeps nothing of it afterwards. Needs
    /// DATRIX_TEST_PG / DATRIX_TEST_MYSQL.
    #[test]
    fn servers_hold_the_connection_read_only() {
        for (mut inner, d) in crate::live::servers() {
            let setup = |sql: &str, c: &mut dyn Connection| c.execute(sql, 1).map(|_| ()).unwrap_or_else(|e| panic!("{d:?} {sql}: {e}"));
            setup("DROP TABLE IF EXISTS dx_read_only", inner.as_mut());
            setup("CREATE TABLE dx_read_only(a int)", inner.as_mut());
            let mut c = ReadOnly { inner, lang: "SQL", dialect: d, session: d.read_only_session(), in_tx: false };
            c.lock_session();
            if d == Dialect::Postgres {
                // A SELECT that writes: only the server can tell.
                setup("CREATE OR REPLACE FUNCTION dx_writes() RETURNS int LANGUAGE sql AS $$ INSERT INTO dx_read_only VALUES (1) RETURNING a $$", c.inner.as_mut());
                let refused = |c: &mut ReadOnly| {
                    let e = c.execute("SELECT dx_writes()", 1).unwrap_err().to_string();
                    assert!(e.contains("read-only transaction"), "{e}");
                };
                refused(&mut c);
                c.execute("BEGIN", 1).unwrap();
                refused(&mut c);
                c.execute("ROLLBACK", 1).unwrap();
                refused(&mut c);
                assert!(c.execute("COMMIT; SELECT dx_writes()", 1).is_err());
                let e = c.execute("SELECT * FROM dx_no_such", 1).unwrap_err().to_string();
                assert!(e.contains("dx_no_such"), "the reason, not just an aborted transaction: {e}");
                assert!(c.execute("SELECT * FROM dx_read_only", 1).unwrap().rows.is_empty());
                assert_eq!(c.execute("SHOW server_version", 1).unwrap().rows.len(), 1);
                // The next user of a pooled connection can write.
                setup("INSERT INTO dx_read_only VALUES (1)", c.inner.as_mut());
                setup("DROP FUNCTION dx_writes()", c.inner.as_mut());
            } else {
                assert!(c.inner.execute("INSERT INTO dx_read_only VALUES (1)", 1).is_err());
                c.execute("BEGIN", 1).unwrap();
                assert!(c.inner.execute("INSERT INTO dx_read_only VALUES (1)", 1).is_err());
                c.execute("ROLLBACK", 1).unwrap();
                assert!(c.execute("SELECT * FROM dx_read_only", 1).unwrap().rows.is_empty());
                setup("SET SESSION TRANSACTION READ WRITE", c.inner.as_mut());
            }
            setup("DROP TABLE dx_read_only", c.inner.as_mut());
        }
    }
}
