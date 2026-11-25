//! Splits a script into statements at top-level `;`, ignoring semicolons inside strings, quoted
//! identifiers, comments and `$$` bodies. Used by "Run" (statement under the cursor) and "Run script".

/// Lower-cased words of the SQL itself: comments, string literals, quoted identifiers and `$$` bodies are
/// skipped, so `-- note` before a statement does not hide its keyword and `WHERE a = 'delete'` is not a write.
fn code_words(sql: &str) -> Vec<String> {
    let b = sql.as_bytes();
    let (mut out, mut i) = (vec![], 0usize);
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80;
    while i < b.len() {
        match b[i] {
            q @ (b'\'' | b'"' | b'`') => {
                i += 1;
                while i < b.len() && !(b[i] == q && b.get(i + 1) != Some(&q)) {
                    i += if b[i] == q { 2 } else { 1 }; // a doubled quote is an escape
                }
            }
            b'-' if b.get(i + 1) == Some(&b'-') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 1;
            }
            b'$' if b.get(i + 1) == Some(&b'$') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'$' && b[i + 1] == b'$') {
                    i += 1;
                }
                i += 1;
            }
            c if word(c) => {
                let start = i;
                while i + 1 < b.len() && word(b[i + 1]) {
                    i += 1;
                }
                out.push(sql[start..=i].to_ascii_lowercase());
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// True for a statement that may add, remove or change tables and other objects. With `console` (a Redis / Valkey
/// command console, one command per line) true for a command that adds, removes or renames keys instead, since the
/// sidebar lists keys there.
pub fn changes_schema(sql: &str, console: bool) -> bool {
    if console {
        return commands(sql).iter().any(|l| {
            let first = l.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
            matches!(
                first.as_str(),
                "del" | "unlink" | "rename" | "renamenx" | "copy" | "move" | "restore" | "set" | "setex" | "psetex" | "setnx" | "mset" | "msetnx" | "expire" | "pexpire"
                    | "expireat" | "pexpireat" | "persist" | "flushdb" | "flushall" | "swapdb"
            )
        });
    }
    // A script batched in one editor run can hold DDL anywhere, so look at every statement.
    statements(sql).iter().any(|(a, b)| {
        let first = code_words(&sql[*a..*b]).into_iter().next().unwrap_or_default();
        matches!(first.as_str(), "create" | "alter" | "drop" | "rename" | "comment" | "grant" | "revoke")
    })
}

/// The commands of a Redis / Valkey console: one per non-empty line, without `#` / `--` comment lines. A console
/// is never split on `;`, which may sit inside a quoted value (`"a\"; b"`).
pub fn commands(text: &str) -> Vec<&str> {
    text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("--")).collect()
}

/// Why a statement deserves a second look before it runs: one that wipes a whole Redis / Valkey database or
/// server, or stops the server. None for everything else.
pub fn destructive(sql: &str) -> Option<&'static str> {
    sql.lines().find_map(|l| match code_words(l).first().map(String::as_str) {
        Some("flushall") => Some("FLUSHALL deletes every key in every database of this server."),
        Some("flushdb") => Some("FLUSHDB deletes every key in this database."),
        Some("shutdown") => Some("SHUTDOWN stops the server."),
        _ => None,
    })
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
        match b[i] {
            q @ (b'\'' | b'"' | b'`') => {
                i += 1;
                while i < b.len() {
                    if b[i] == q {
                        if b.get(i + 1) == Some(&q) {
                            i += 1; // doubled quote is an escape
                        } else {
                            break;
                        }
                    }
                    i += 1;
                }
            }
            b'-' if b.get(i + 1) == Some(&b'-') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 1;
            }
            b'$' if b.get(i + 1) == Some(&b'$') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'$' && b[i + 1] == b'$') {
                    i += 1;
                }
                i += 1;
            }
            b';' => {
                push(start, i, &mut out);
                start = i + 1;
            }
            _ => {}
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

/// Byte offset of a (line, char column) editor position.
pub fn offset(sql: &str, line: usize, column: usize) -> usize {
    let mut off = 0;
    for (n, l) in sql.split('\n').enumerate() {
        if n == line {
            return off + l.char_indices().nth(column).map_or(l.len(), |(i, _)| i);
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
        for yes in ["CREATE TABLE t(a int)", "  alter table t add b int", "DROP VIEW v", "INSERT INTO t VALUES (1); DROP TABLE t"] {
            assert!(changes_schema(yes, false), "{yes}");
        }
        assert!(changes_schema("-- new table
CREATE TABLE t(a int)", false));
        assert!(changes_schema("/* x */ DROP TABLE t", false));
        assert!(!changes_schema("-- create table
SELECT 1", false));
        for no in ["INSERT INTO t VALUES (1)", "UPDATE t SET a = 1", "DELETE FROM t", "SELECT 1", "BEGIN", "COMMIT"] {
            assert!(!changes_schema(no, false), "{no}");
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
    fn offsets_count_chars_not_bytes() {
        assert_eq!(offset("a\u{e9}b\nxy", 0, 2), 3);
        assert_eq!(offset("ab\ncd", 1, 1), 4);
    }

    #[test]
    fn wiping_commands_are_flagged_and_key_writes_refresh_the_sidebar() {
        assert!(destructive("GET a\nflushall").is_some() && destructive("FLUSHDB ASYNC").is_some());
        assert!(destructive("SELECT 1").is_none() && destructive("GET flushall").is_none());
        assert!(changes_schema("SET a 1", true) && changes_schema("GET x\nDEL a", true) && changes_schema("CREATE TABLE t(a int)", false));
        assert!(!changes_schema("GET a", true) && !changes_schema("SELECT * FROM t", false));
        // SQL keeps looking at each statement's first word: a SET clause on its own line is no schema change.
        assert!(!changes_schema("UPDATE t\nSET a = 1\nWHERE id = 2", false) && !changes_schema("SET search_path = x", false));
        assert_eq!(commands("GET a\n\n# note\n  SET k \"a\\\"; b\"  \n-- x"), ["GET a", "SET k \"a\\\"; b\""]);
    }
}
