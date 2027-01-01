//! Splits a script into statements at top-level `;`, ignoring semicolons inside strings, quoted
//! identifiers, comments and `$$` bodies. Used by "Run" (statement under the cursor) and "Run script".

use datrix_core::Dialect;

/// What one database takes as a string, a quoted name or a comment, beyond `'..'`, `".."`, `-- ..` and `/* .. */`.
#[derive(Clone, Copy)]
pub(crate) struct Lexis {
    /// `\` escapes the next character of every string.
    backslash: bool,
    /// `\` escapes in `E'..'` only.
    e_strings: bool,
    backtick: bool,
    brackets: bool,
    /// `$$ .. $$` and `$tag$ .. $tag$`.
    dollar: bool,
    hash: bool,
    nested: bool,
    /// `--` starts a comment only before a space: `5--1` is 6.
    spaced_dashes: bool,
    /// What is in `/*! .. */` (MariaDB also `/*M! .. */`) runs.
    live_comments: bool,
}

/// For the editor, which splits and colours text without asking which database it is for.
const ANY: Lexis = Lexis { backtick: true, dollar: true, ..NONE };
const NONE: Lexis =
    Lexis { backslash: false, e_strings: false, backtick: false, brackets: false, dollar: false, hash: false, nested: false, spaced_dashes: false, live_comments: false };

/// Every way a server of this dialect may read a text: a setting can change what a backslash does, and the generic
/// dialects stand for databases that are not known. A safety check has to hold for all of them.
pub(crate) fn readings(d: Dialect) -> Vec<Lexis> {
    let postgres = Lexis { e_strings: true, dollar: true, nested: true, ..NONE };
    let mysql = Lexis { backslash: true, backtick: true, hash: true, spaced_dashes: true, live_comments: true, ..NONE };
    let mssql = Lexis { brackets: true, nested: true, ..NONE };
    let clickhouse = Lexis { backslash: true, backtick: true, hash: true, dollar: true, ..NONE };
    match d {
        Dialect::Postgres => vec![postgres, Lexis { backslash: true, ..postgres }],
        Dialect::DuckDb => vec![postgres],
        Dialect::MySql => vec![mysql, Lexis { backslash: false, ..mysql }],
        Dialect::SqlServer => vec![mssql],
        Dialect::ClickHouse => vec![clickhouse, Lexis { nested: true, ..clickhouse }],
        // `--x` is a comment everywhere but in MySQL, which is recognised by its banner.
        Dialect::Ansi | Dialect::Fetch => {
            let mysql = Lexis { spaced_dashes: false, ..mysql };
            let sqlite = Lexis { brackets: true, backtick: true, ..NONE };
            vec![ANY, postgres, Lexis { backslash: true, ..postgres }, mysql, Lexis { backslash: false, ..mysql }, mssql, sqlite, clickhouse]
        }
    }
}

fn word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

/// The end of the string, quoted name, comment or `$$` body that starts at `i`; None when none does.
fn skip(b: &[u8], i: usize, l: Lexis) -> Option<usize> {
    let at = |n: usize| b.get(n).copied();
    let line_end = || b[i..].iter().position(|c| *c == b'\n').map_or(b.len(), |n| i + n);
    let quoted = |close: u8, escapes: bool| {
        let mut j = i + 1;
        while let Some(c) = at(j) {
            if c == close && at(j + 1) != Some(close) {
                return j + 1;
            }
            j += if c == close || (escapes && c == b'\\') { 2 } else { 1 }; // a doubled quote is an escape
        }
        b.len()
    };
    match b[i] {
        b'\'' => {
            let e = l.e_strings && i > 0 && b[i - 1].eq_ignore_ascii_case(&b'e') && (i == 1 || !word(b[i - 2]));
            Some(quoted(b'\'', l.backslash || e))
        }
        b'"' => Some(quoted(b'"', l.backslash && !l.e_strings)), // always a name in PostgreSQL
        b'`' if l.backtick => Some(quoted(b'`', false)),
        b'[' if l.brackets => Some(quoted(b']', false)),
        b'#' if l.hash => Some(line_end()),
        b'-' if at(i + 1) == Some(b'-') && (!l.spaced_dashes || at(i + 2).is_none_or(|c| c <= b' ')) => Some(line_end()),
        b'/' if at(i + 1) == Some(b'*') => {
            if l.live_comments && (b[i + 2..].starts_with(b"!") || b[i + 2..].starts_with(b"M!")) {
                return None;
            }
            let (mut j, mut depth) = (i + 2, 1);
            while j < b.len() {
                if b[j..].starts_with(b"*/") {
                    depth -= 1;
                    j += 2;
                    if depth == 0 {
                        return Some(j);
                    }
                } else if l.nested && b[j..].starts_with(b"/*") {
                    depth += 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            Some(b.len())
        }
        // `a$$` is a name.
        b'$' if l.dollar && !(i > 0 && (word(b[i - 1]) || b[i - 1] == b'$')) => {
            let n = b[i + 1..].iter().position(|c| !word(*c))?;
            if at(i + 1 + n) != Some(b'$') || b[i + 1].is_ascii_digit() {
                return None;
            }
            let (tag, body) = (&b[i..i + n + 2], i + n + 2);
            Some(b[body..].windows(tag.len()).position(|w| w == tag).map_or(b.len(), |p| body + p + tag.len()))
        }
        _ => None,
    }
}

/// The statements of `sql` as one database reads it: byte range, and the lower-cased words of the SQL itself. Comments,
/// string literals, quoted identifiers and `$$` bodies have no words, so `-- note` before a statement does not hide its
/// keyword and `WHERE a = 'delete'` is not a write. A statement without words is left out.
pub(crate) fn worded(sql: &str, l: Lexis) -> Vec<(usize, usize, Vec<String>)> {
    let b = sql.as_bytes();
    let (mut out, mut words, mut start, mut i) = (vec![], vec![], 0, 0);
    while i < b.len() {
        if let Some(end) = skip(b, i, l) {
            i = end;
        } else if word(b[i]) {
            let from = i;
            while i < b.len() && (word(b[i]) || b[i] == b'$') {
                i += 1;
            }
            words.push(sql[from..i].to_ascii_lowercase());
        } else {
            if b[i] == b';' {
                out.push((start, i, std::mem::take(&mut words)));
                start = i + 1;
            }
            i += 1;
        }
    }
    out.push((start, b.len(), words));
    out.retain(|(_, _, w)| !w.is_empty());
    out
}

pub(crate) fn code_words(sql: &str) -> Vec<String> {
    worded(sql, ANY).into_iter().flat_map(|(_, _, w)| w).collect()
}

/// True for a statement that may add, remove or change tables and other objects. On a Redis / Valkey command console
/// (`lang` "CMD", one command per line) true for a command that adds, removes or renames keys instead, since the
/// sidebar lists keys there; on an Elasticsearch / OpenSearch console ("REST") for any request that writes.
pub fn changes_schema(sql: &str, lang: &str) -> bool {
    if lang == "REST" {
        return requests(sql).iter().any(|(_, r)| !matches!(rest_method(r), Some("GET" | "HEAD") | None));
    }
    if lang == "JSON" {
        return !crate::read_only::reads(sql, lang, datrix_core::Dialect::Ansi);
    }
    if lang == "CMD" {
        return commands(sql).iter().any(|l| {
            let first = l.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
            matches!(
                first.as_str(),
                "del" | "unlink" | "rename" | "renamenx" | "copy" | "move" | "restore" | "set" | "setex" | "psetex" | "setnx" | "mset" | "msetnx" | "expire" | "pexpire"
                    | "expireat" | "pexpireat" | "persist" | "flushdb" | "flushall" | "swapdb"
                    // The first item makes the key, taking the last one out removes it.
                    | "append" | "incr" | "incrby" | "incrbyfloat" | "decr" | "decrby" | "setrange" | "setbit" | "getdel" | "getex" | "hset" | "hsetnx" | "hmset" | "hincrby" | "hdel"
                    | "lpush" | "rpush" | "lpop" | "rpop" | "lrem" | "ltrim" | "lmove" | "rpoplpush" | "sadd" | "srem" | "spop" | "smove" | "zadd" | "zincrby" | "zrem" | "zpopmin"
                    | "zpopmax" | "xadd" | "xtrim" | "pfadd" | "geoadd" | "json.set" | "json.del"
            )
        });
    }
    // A script batched in one editor run can hold DDL anywhere, so look at every statement.
    statements(sql).iter().any(|(a, b)| {
        let words = code_words(&sql[*a..*b]);
        matches!(words.first().map(String::as_str), Some("create" | "alter" | "drop" | "rename" | "comment" | "grant" | "revoke" | "use"))
            || words.iter().any(|w| w == "sp_rename") // SQL Server renames through a procedure
    })
}

/// True if a statement is `USE`, or a setting that does the same on DuckDB: the names of tables that are open then mean
/// those of another database.
pub fn moves(sql: &str, lang: &str, d: Dialect) -> bool {
    lang == "SQL"
        && statements(sql).iter().any(|(a, b)| {
            let words = code_words(&sql[*a..*b]);
            match words.first().map(String::as_str) {
                Some("use") => true,
                // (A scope such as SESSION can come before the name.)
                Some("set" | "reset" | "pragma") if d == Dialect::DuckDb => words.iter().skip(1).take(2).any(|w| w == "schema" || w == "search_path"),
                _ => false,
            }
        })
}

/// The commands of a Redis / Valkey console: one per non-empty line, without `#` / `--` comment lines. A console
/// is never split on `;`, which may sit inside a quoted value (`"a\"; b"`).
pub fn commands(text: &str) -> Vec<&str> {
    text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("--")).collect()
}

/// Why a statement deserves a second look before it runs: a DELETE or UPDATE without WHERE; one that wipes a whole Redis / Valkey database or
/// server, or stops the server; on an Elasticsearch / OpenSearch console (`lang` "REST") one that deletes whole
/// indices or every document a query matches. None for everything else.
pub fn destructive(sql: &str, lang: &str) -> Option<&'static str> {
    if lang == "REST" {
        return requests(sql).iter().find_map(|(_, r)| {
            let mut words = r.split_whitespace();
            let (m, path) = (words.next()?.to_ascii_uppercase(), words.next()?.split('?').next()?.trim_matches('/'));
            let segs: Vec<&str> = path.split('/').collect();
            match m.as_str() {
                // `DELETE /logs`, `/a,b`, `/logs-*`, `/_all`: whole indices (documents are `/index/_doc/id`, and other
                // `_` endpoints such as `/_search/scroll` delete no data).
                "DELETE" if segs.len() == 1 && !path.is_empty() && (!path.starts_with('_') || path == "_all") => Some("This DELETE removes whole indices with all their documents."),
                "DELETE" if segs.len() == 2 && segs[0] == "_data_stream" && !segs[1].is_empty() => Some("This DELETE removes data streams with all their documents."),
                "POST" if path.ends_with("_delete_by_query") => Some("_delete_by_query deletes every document the query matches."),
                _ => None,
            }
        });
    }
    if lang == "JSON" {
        return documents(sql).iter().find_map(|(_, d)| match command_name(d)? {
            "dropDatabase" => Some("dropDatabase deletes the database with all its collections."),
            "drop" => Some("drop deletes the whole collection with its documents and indexes."),
            // shortcut: an empty filter anywhere in it counts; parse the deletes if that asks too often.
            "delete" if d.split_whitespace().collect::<String>().contains("\"q\":{}") => Some("This delete has an empty filter, so it can remove every document of the collection."),
            _ => None,
        });
    }
    if lang == "SQL" {
        // shortcut: a WHERE anywhere in the statement counts, also one in a subquery; parse it if that lets too much by.
        let all = statements(sql).iter().find_map(|&(a, b)| {
            let words = code_words(&sql[a..b]);
            match words.first().map(String::as_str) {
                _ if words.iter().any(|w| w == "where") => None,
                Some("delete") => Some("This DELETE has no WHERE, so it can remove every row of the table."),
                Some("update") => Some("This UPDATE has no WHERE, so it can change every row of the table."),
                _ => None,
            }
        });
        if all.is_some() {
            return all;
        }
    }
    sql.lines().find_map(|l| match code_words(l).first().map(String::as_str) {
        Some("flushall") => Some("FLUSHALL deletes every key in every database of this server."),
        Some("flushdb") => Some("FLUSHDB deletes every key in this database."),
        Some("shutdown") => Some("SHUTDOWN stops the server."),
        _ => None,
    })
}

/// Method of a console request line (`GET /_search` -> GET); None for any other line.
fn rest_method(line: &str) -> Option<&'static str> {
    let mut w = line.split_whitespace();
    let m = w.next()?;
    w.next()?;
    ["GET", "POST", "PUT", "DELETE", "HEAD", "PATCH"].into_iter().find(|x| m.eq_ignore_ascii_case(x))
}

/// The requests of an Elasticsearch / OpenSearch console with the line each starts on: a request line (`GET /x`)
/// and its body, up to the next request line. `#` / `//` comment lines before a request are left out. Text with
/// no request line at all is SQL and has no requests.
pub fn requests(text: &str) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = vec![];
    for (n, l) in text.split('\n').enumerate() {
        if rest_method(l).is_some() {
            out.push((n, l.trim().to_string()));
        } else if let Some((_, r)) = out.last_mut() {
            r.push('\n');
            r.push_str(l);
        }
    }
    for (_, r) in &mut out {
        r.truncate(r.trim_end().len());
    }
    out
}

/// The console request the cursor's line is in (before the first one: the first); None when there are none.
pub fn request_at(text: &str, line: usize) -> Option<String> {
    let all = requests(text);
    all.iter().rev().find(|(n, _)| *n <= line).or(all.first()).map(|(_, r)| r.clone())
}

/// The commands of a MongoDB console (`lang` "JSON") with the line each starts on: each top-level JSON object, and
/// each run of other text outside them (so the driver can say what is wrong with it). `//` and `#` comment lines are
/// left out, as the driver leaves them out.
pub fn documents(text: &str) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = vec![];
    let (mut depth, mut in_str, mut esc, mut junk) = (0usize, false, false, false);
    for (n, l) in text.split('\n').enumerate() {
        if l.trim_start().starts_with("//") || l.trim_start().starts_with('#') {
            continue;
        }
        for ch in l.chars() {
            // An object behind other text on its line belongs to that text, which the driver then rejects as a whole.
            if depth == 0 && !ch.is_whitespace() && !junk {
                out.push((n, String::new()));
                junk = ch != '{';
            }
            if let (Some((_, d)), true) = (out.last_mut(), depth > 0 || !ch.is_whitespace() || junk) {
                d.push(ch);
            }
            if in_str {
                (esc, in_str) = (!esc && ch == '\\', esc || ch != '"');
            } else if depth > 0 || (ch == '{' && !junk) {
                match ch {
                    '"' => in_str = true,
                    '{' | '[' => depth += 1,
                    '}' | ']' => depth -= 1,
                    _ => {}
                }
            }
        }
        junk = false;
        if let (Some((_, d)), true) = (out.last_mut(), depth > 0) {
            d.push('\n');
        }
    }
    for (_, d) in &mut out {
        d.truncate(d.trim_end().len());
    }
    out
}

/// The MongoDB console command the cursor's line is in (before the first one: the first); None when there are none.
pub fn document_at(text: &str, line: usize) -> Option<String> {
    let all = documents(text);
    all.iter().rev().find(|(n, _)| *n <= line).or(all.first()).map(|(_, d)| d.clone())
}

/// The name of a MongoDB command (its first key); None when it has none or spells it with escapes.
pub fn command_name(doc: &str) -> Option<&str> {
    let rest = doc.strip_prefix('{')?.trim_start().strip_prefix('"')?;
    let name = &rest[..rest.find('"')?];
    (!name.contains('\\')).then_some(name)
}

/// True for a statement that only reads, so re-running it (Refresh, after an edit or import) cannot
/// repeat a write. Anything unrecognised counts as a write.
pub fn replayable(sql: &str) -> bool {
    let mut words = code_words(sql).into_iter();
    let Some(first) = words.next() else { return false };
    let rest: Vec<String> = words.collect();
    let writes = |r: &[String]| r.iter().any(|w| matches!(w.as_str(), "insert" | "update" | "delete" | "merge" | "into" | "call" | "exec" | "execute" | "analyze"));
    match first.as_str() {
        "select" | "with" => !writes(&rest),
        "show" | "values" | "table" | "describe" | "desc" => true,
        "explain" => !writes(&rest),
        _ => false,
    }
}

/// Whether `sql` has an `ORDER BY` (also one inside a subquery) outside strings and comments.
pub fn has_order_by(sql: &str) -> bool {
    code_words(sql).windows(2).any(|w| w[0] == "order" && w[1] == "by")
}

/// Byte ranges of the non-empty statements (no trailing `;`, no surrounding whitespace).
pub fn statements(sql: &str) -> Vec<(usize, usize)> {
    let b = sql.as_bytes();
    let (mut out, mut start, mut i) = (vec![], 0usize, 0usize);
    let push = |s: usize, e: usize, out: &mut Vec<(usize, usize)>| {
        let t = &sql[s..e];
        let lead = t.len() - t.trim_start().len();
        let t = t.trim();
        // A chunk holding only comments is not a statement.
        if !t.is_empty() && !only_comments(t) {
            out.push((s + lead, s + lead + t.len()));
        }
    };
    while i < b.len() {
        if let Some(end) = skip(b, i, ANY) {
            i = end;
            continue;
        }
        if b[i] == b';' {
            push(start, i, &mut out);
            start = i + 1;
        }
        i += 1;
    }
    push(start, b.len().min(sql.len()), &mut out);
    out
}

fn only_comments(t: &str) -> bool {
    let mut rest = t.trim_start();
    loop {
        if let Some(r) = rest.strip_prefix("--") {
            rest = r.split_once('\n').map_or("", |(_, x)| x).trim_start();
        } else if let Some(r) = rest.strip_prefix("/*") {
            rest = r.split_once("*/").map_or("", |(_, x)| x).trim_start();
        } else {
            return rest.is_empty();
        }
    }
}

/// The statement the cursor is in (or right after its `;`); between statements, the previous one.
pub fn at(sql: &str, offset: usize) -> Option<&str> {
    let all = statements(sql);
    let hit = all.iter().find(|(s, e)| offset >= *s && offset <= e + 1).or_else(|| all.iter().rev().find(|(_, e)| *e < offset)).or_else(|| all.first());
    hit.map(|&(s, e)| &sql[s..e])
}

/// Byte offset of an editor position, whose column counts bytes.
pub fn offset(sql: &str, line: usize, column: usize) -> usize {
    let mut off = 0;
    for (n, l) in sql.split('\n').enumerate() {
        if n == line {
            return off + column.min(l.len());
        }
        off += l.len() + 1;
    }
    sql.len()
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_ddl_triggers_a_metadata_refresh() {
        use super::changes_schema;
        for yes in ["CREATE TABLE t(a int)", "  alter table t add b int", "DROP VIEW v", "INSERT INTO t VALUES (1); DROP TABLE t", "USE other"] {
            assert!(changes_schema(yes, "SQL"), "{yes}");
        }
        assert!(changes_schema("-- new table
CREATE TABLE t(a int)", "SQL"));
        assert!(changes_schema("/* x */ DROP TABLE t", "SQL"));
        assert!(!changes_schema("-- create table
SELECT 1", "SQL"));
        use super::{Dialect::{DuckDb, Postgres}, moves};
        assert!(moves("SELECT 1;\n-- there\nuse other", "SQL", Postgres) && !moves("SELECT 'use' AS use", "SQL", DuckDb) && !moves("use x", "CMD", Postgres));
        for sql in ["SET schema = 'other.main'", "set session search_path='other.main'", "RESET search_path", "PRAGMA search_path='a'"] {
            assert!(moves(sql, "SQL", DuckDb) && !moves(sql, "SQL", Postgres), "{sql}");
        }
        assert!(!moves("SET threads = 2", "SQL", DuckDb) && !moves("UPDATE t SET schema = 1", "SQL", DuckDb));
        for no in ["INSERT INTO t VALUES (1)", "UPDATE t SET a = 1", "DELETE FROM t", "SELECT 1", "BEGIN", "COMMIT"] {
            assert!(!changes_schema(no, "SQL"), "{no}");
        }
    }

    #[test]
    fn only_reads_are_replayable() {
        use super::replayable;
        for ok in ["SELECT * FROM t", "  select 1", "WITH a AS (SELECT 1) SELECT * FROM a", "SHOW TABLES", "EXPLAIN SELECT 1"] {
            assert!(replayable(ok), "{ok}");
        }
        assert!(replayable("-- latest rows
SELECT * FROM t"));
        assert!(replayable("SELECT * FROM log WHERE action = 'delete' AND \"update\" = 1 /* insert */"));
        for bad in ["-- c
DELETE FROM t", "INSERT INTO t VALUES (1)", "UPDATE t SET a=1", "DELETE FROM t", "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d", "SELECT * INTO u FROM t", "EXPLAIN ANALYZE DELETE FROM t", "CALL p()", "DROP TABLE t", ""] {
            assert!(!replayable(bad), "{bad}");
        }
    }

    use super::*;

    fn texts(s: &str) -> Vec<&str> {
        statements(s).into_iter().map(|(a, b)| &s[a..b]).collect()
    }

    #[test]
    fn splits_on_top_level_semicolons_only() {
        let s = "select 'a;b'; -- c; d\nselect \"x;\" ; /* ; */ select 1;;\n  ";
        assert_eq!(texts(s), ["select 'a;b'", "-- c; d
select \"x;\"", "/* ; */ select 1"]);
        assert_eq!(texts("select 'it''s;'; select 2"), ["select 'it''s;'", "select 2"]);
        assert_eq!(texts("do $$ begin x; y; end $$; select 3"), ["do $$ begin x; y; end $$", "select 3"]);
        assert!(texts("-- only a comment\n").is_empty());
        assert!(texts("").is_empty());
    }

    #[test]
    fn statement_under_the_cursor() {
        let s = "select 1;\nselect 2;\n\nselect 3";
        assert_eq!(at(s, 3), Some("select 1"));
        assert_eq!(at(s, 9), Some("select 1")); // right after the `;`
        assert_eq!(at(s, offset(s, 1, 2)), Some("select 2"));
        assert_eq!(at(s, offset(s, 2, 0)), Some("select 2")); // blank line: previous statement
        assert_eq!(at(s, s.len()), Some("select 3"));
        assert_eq!(at("   ", 1), None);
    }

    #[test]
    fn console_request_under_the_cursor() {
        let t = "# list\nGET /_cat/indices\n\nPOST /logs/_search\n{\n  \"size\": 1\n}\n";
        assert_eq!(requests(t), [(1, "GET /_cat/indices".to_string()), (3, "POST /logs/_search\n{\n  \"size\": 1\n}".to_string())]);
        assert_eq!(request_at(t, 0).as_deref(), Some("GET /_cat/indices"), "above the first request");
        assert_eq!(request_at(t, 2).as_deref(), Some("GET /_cat/indices"));
        assert_eq!(request_at(t, 5).unwrap().lines().next(), Some("POST /logs/_search"));
        assert_eq!(request_at("SELECT * FROM logs", 0), None, "SQL");
        assert!(requests("GET").is_empty(), "a method alone is not a request line");
    }

    #[test]
    fn mongo_console_command_under_the_cursor() {
        let t = "// list\n{\"find\": \"u\"} {\"ping\": 1}\n\n{\"insert\": \"u\",\n # note {\n \"documents\": [{\"s\": \"}\\\"{\"}]}\njunk here\n";
        let all = documents(t);
        assert_eq!(all.iter().map(|(n, _)| *n).collect::<Vec<_>>(), [1, 1, 3, 6]);
        assert_eq!(all[2].1, "{\"insert\": \"u\",\n \"documents\": [{\"s\": \"}\\\"{\"}]}", "braces and escaped quotes in strings, a comment line left out");
        assert_eq!(all[3].1, "junk here", "text that is no object is a command too, which the driver rejects");
        assert_eq!(documents("find {\"drop\": \"u\"}"), [(0, "find {\"drop\": \"u\"}".to_string())], "not run as the object alone");
        assert_eq!(document_at(t, 0).as_deref(), Some("{\"find\": \"u\"}"), "above the first command");
        assert_eq!(document_at(t, 4).unwrap().lines().next(), Some("{\"insert\": \"u\","));
        assert_eq!((command_name("{ \"find\": 1}"), command_name("{\"\\u0066\": 1}"), command_name("[]")), (Some("find"), None, None));
        assert!(destructive("{\"find\": \"u\"}\n{\"dropDatabase\": 1}", "JSON").is_some() && destructive("{\"delete\": \"u\", \"deletes\": [{\"q\": { }, \"limit\": 0}]}", "JSON").is_some());
        assert!(destructive("{\"delete\": \"u\", \"deletes\": [{\"q\": {\"a\": 1}, \"limit\": 1}]}", "JSON").is_none());
        assert!(changes_schema("{\"insert\": \"u\", \"documents\": []}", "JSON") && !changes_schema("{\"find\": \"u\"}", "JSON"));
    }

    #[test]
    fn offsets_count_bytes_like_the_editor() {
        assert_eq!(offset("a\u{e9}b\nxy", 0, 3), 3);
        assert_eq!(offset("ab\ncd", 1, 1), 4);
    }

    #[test]
    fn wiping_commands_are_flagged_and_key_writes_refresh_the_sidebar() {
        assert!(destructive("GET a\nflushall", "CMD").is_some() && destructive("FLUSHDB ASYNC", "CMD").is_some());
        assert!(destructive("SELECT 1", "CMD").is_none() && destructive("GET flushall", "CMD").is_none());
        assert!(changes_schema("SET a 1", "CMD") && changes_schema("GET x\nDEL a", "CMD") && changes_schema("CREATE TABLE t(a int)", "SQL") && changes_schema("EXEC sp_rename 'a', 'b';", "SQL"));
        assert!(changes_schema("HSET h f v", "CMD") && changes_schema("rpush l 1", "CMD") && !changes_schema("HGETALL h", "CMD"));
        assert!(!changes_schema("GET a", "CMD") && !changes_schema("SELECT * FROM t", "SQL"));
        // SQL keeps looking at each statement's first word: a SET clause on its own line is no schema change.
        assert!(!changes_schema("UPDATE t\nSET a = 1\nWHERE id = 2", "SQL") && !changes_schema("SET search_path = x", "SQL"));
        // Elasticsearch / OpenSearch console: whole-index deletes ask, document deletes do not; writes refresh.
        assert!(destructive("GET /a\nDELETE /logs-*", "REST").is_some() && destructive("POST /a/_delete_by_query\n{}", "REST").is_some());
        assert!(destructive("DELETE /logs/_doc/1", "REST").is_none() && destructive("DELETE /_search/scroll", "REST").is_none());
        assert!(destructive("DELETE /_all", "REST").is_some() && destructive("delete /_data_stream/logs-app", "REST").is_some() && destructive("DELETE /*?expand_wildcards=all", "REST").is_some());
        assert!(destructive("DELETE /_index_template/t", "REST").is_none());
        for all in ["DELETE FROM t", "SELECT 1; update t set a = 'no where'", "-- all of it\nDELETE FROM t -- where"] {
            assert!(destructive(all, "SQL").is_some(), "{all}");
        }
        for some in ["DELETE FROM t WHERE a = 1", "UPDATE t SET a = 1\nwhere b = 2", "INSERT INTO t VALUES ('delete')", "EXPLAIN DELETE FROM t", "SELECT 1"] {
            assert!(destructive(some, "SQL").is_none(), "{some}");
        }
        assert!(changes_schema("PUT /logs", "REST") && !changes_schema("GET /logs/_search\n{\"query\": {}}", "REST") && !changes_schema("SELECT 1", "REST"));
        assert_eq!(commands("GET a\n\n# note\n  SET k \"a\\\"; b\"  \n-- x"), ["GET a", "SET k \"a\\\"; b\""]);
    }
}
