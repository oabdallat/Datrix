//! Backup and restore of a DuckDB file by DuckDB itself: one file is copied into another over a connection that has both
//! attached. That is the open session's where there is one, as DuckDB lets nobody else in beside it, or one in memory.

use crate::{Control, STOPPED};
use datrix_core::{Connection, Dialect, ForeignKey, Value};
use std::path::{Path, PathBuf};

const COPY: &str = "datrix_copy";

fn lit(s: &str) -> String {
    Dialect::DuckDb.quote_str(s)
}

fn id(s: &str) -> String {
    Dialect::DuckDb.quote_ident(s)
}

fn run(c: &mut dyn Connection, sql: &str) -> Result<(), String> {
    c.execute(sql, 1).map(drop).map_err(|e| e.to_string())
}

fn rows(c: &mut dyn Connection, sql: &str) -> Result<Vec<Vec<String>>, String> {
    let text = |v: &Value| if *v == Value::Null { String::new() } else { v.to_string() };
    Ok(c.execute(sql, usize::MAX).map_err(|e| e.to_string())?.rows.iter().map(|r| r.iter().map(text).collect()).collect())
}

fn one(c: &mut dyn Connection, sql: &str) -> Result<String, String> {
    Ok(rows(c, sql)?.into_iter().flatten().next().unwrap_or_default())
}

fn beside(p: &Path, more: &str) -> PathBuf {
    let mut name = p.as_os_str().to_owned();
    name.push(more);
    name.into()
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || a.canonicalize().is_ok_and(|a| b.canonicalize().is_ok_and(|b| a == b))
}

/// Errors here would end a transaction of the user's, and what is written would hang on it. (The app knows of those it
/// opened, not of a typed BEGIN. Outside of one, every statement has a number of its own.)
fn no_transaction(c: &mut dyn Connection) -> Result<(), String> {
    let mut number = || one(c, "SELECT txid_current()");
    if number()? == number()? { Err("The connection has an open transaction: commit it or roll it back first".into()) } else { Ok(()) }
}

/// A file attached under a name. Only what was attached here is detached.
struct Attached {
    name: String,
    ours: bool,
}

impl Attached {
    /// `file` as `name`, unless the connection has it open already.
    fn new(c: &mut dyn Connection, file: &Path, name: &str, read_only: bool) -> Result<Self, String> {
        let open = rows(c, "SELECT database_name, path FROM duckdb_databases() WHERE path IS NOT NULL")?;
        if let Some(r) = open.iter().find(|r| !r[1].is_empty() && same_file(Path::new(&r[1]), file)) {
            return Ok(Self { name: r[0].clone(), ours: false });
        }
        run(c, &format!("ATTACH {} AS {}{}", lit(&file.to_string_lossy()), id(name), if read_only { " (READ_ONLY)" } else { "" }))?;
        Ok(Self { name: name.into(), ours: true })
    }

    fn close(&self, c: &mut dyn Connection) -> Result<(), String> {
        if self.ours { run(c, &format!("DETACH {}", id(&self.name))) } else { Ok(()) }
    }
}

/// Tables, views and so on in an attached file.
fn count(c: &mut dyn Connection, db: &str) -> Result<u64, String> {
    let of = |list: &str| format!("(SELECT count(*) FROM {list}() WHERE database_name = {} AND NOT internal)", lit(db));
    let sequences = format!("(SELECT count(*) FROM duckdb_sequences() WHERE database_name = {})", lit(db));
    let all = ["duckdb_tables", "duckdb_views", "duckdb_schemas", "duckdb_types", "duckdb_functions"].map(of).join(" + ");
    one(c, &format!("SELECT {all} + {sequences}"))?.parse().map_err(|_| "cannot count what the database holds".into())
}

/// How many objects the file `db` holds; None: there is no such file.
pub fn objects(c: &mut dyn Connection, db: &Path) -> Result<Option<u64>, String> {
    if !db.exists() {
        return Ok(None);
    }
    let a = Attached::new(c, db, "datrix_db", true)?;
    let n = count(c, &a.name);
    a.close(c)?;
    n.map(Some)
}

/// The statement that leads back to where the connection stands now. (`USE s` is kept as a bare `s`, which means something
/// else from inside another file.)
fn way_back(c: &mut dyn Connection) -> Result<String, String> {
    let r = rows(c, "SELECT current_setting('search_path'), current_database(), current_schema()")?.pop().unwrap_or_default();
    let [path, db, schema] = &r[..] else { return Err("DuckDB does not say which schema is in use".into()) };
    // shortcut: of a search path with several schemas the first stays; keep them all if someone uses that
    Ok(if path.is_empty() { "RESET search_path".into() } else { format!("USE {}.{}", id(db), id(schema)) })
}

/// Outside a transaction, as the schema may be gone.
fn go_back(c: &mut dyn Connection, way: &str) -> Result<(), String> {
    run(c, way).or_else(|_| run(c, "RESET search_path"))
}

/// Makes bare names mean what they do inside `db`: first in the schema `first`, then in the others. [`go_back`] undoes it.
fn stand_in(c: &mut dyn Connection, db: &str, first: &str) -> Result<(), String> {
    let all = rows(c, &format!("SELECT schema_name FROM duckdb_schemas() WHERE database_name = {} AND schema_name NOT IN ('information_schema', 'pg_catalog') ORDER BY schema_name <> {}, 1", lit(db), lit(first)))?;
    let path: Vec<String> = all.iter().map(|r| format!("{}.{}", id(db), id(&r[0]))).collect();
    run(c, &format!("SET search_path = {}", lit(&path.join(","))))
}

/// Whether the key belongs to the table `t` (schema, name).
fn of(k: &ForeignKey, t: &[String]) -> bool {
    k.table.parts().eq(t.iter().map(String::as_str))
}

/// The tables of `db` (schema, name), each before those that its foreign keys lead to, and those keys. Ends up inside `db`.
fn tables(c: &mut dyn Connection, db: &str) -> Result<(Vec<Vec<String>>, Vec<ForeignKey>), String> {
    stand_in(c, db, "main")?;
    let mut left = rows(c, &format!("SELECT schema_name, table_name FROM duckdb_tables() WHERE database_name = {} AND NOT internal", lit(db)))?;
    let keys = c.foreign_keys().map_err(|e| e.to_string())?;
    let mut out = vec![];
    while !left.is_empty() {
        let wanted = |t: &Vec<String>| keys.iter().any(|k| k.ref_table.parts().eq(t.iter().map(String::as_str)) && k.table != k.ref_table && left.iter().any(|o| of(k, o)));
        let (later, now): (Vec<_>, Vec<_>) = left.iter().cloned().partition(wanted);
        if now.is_empty() {
            return Err("The tables of the database cannot be put in order: their foreign keys form a circle".into());
        }
        out.extend(now);
        left = later;
    }
    Ok((out, keys))
}

/// Statements that DuckDB gets at once: each would cost a round trip and a look at what kind it is.
const TOGETHER: u64 = 200;

/// Copies the rows of the table `t` (schema, name), inside a transaction.
fn copy_rows(c: &mut dyn Connection, from: &str, to: &str, t: &[String], keys: &[ForeignKey], ctl: &Control) -> Result<(), String> {
    let (source, target) = (format!("{}.{}.{}", id(from), id(&t[0]), id(&t[1])), format!("{}.{}.{}", id(to), id(&t[0]), id(&t[1])));
    let this = format!("database_name = {} AND schema_name = {} AND table_name = {}", lit(from), lit(&t[0]), lit(&t[1]));
    let all = rows(c, &format!("SELECT column_name, is_generated FROM duckdb_columns() WHERE {this} ORDER BY column_index"))?;
    let columns: Vec<String> = all.iter().filter(|r| r[1] != "true").map(|r| id(&r[0])).collect();
    let list = columns.join(", ");
    let own_keys: Vec<&ForeignKey> = keys.iter().filter(|k| of(k, t) && k.table == k.ref_table).collect();
    if own_keys.is_empty() {
        return run(c, &format!("INSERT INTO {target} ({list}) SELECT {list} FROM {source}"));
    }
    // A column called `rowid` hides DuckDB's own: then the rows are numbered in a copy.
    let hidden = all.iter().any(|r| r[0].eq_ignore_ascii_case("rowid"));
    let (source, row) = if hidden { ("temp.main.datrix_all".to_string(), "datrix_row") } else { (source, "rowid") };
    if hidden {
        run(c, &format!("CREATE TEMP TABLE datrix_all AS SELECT row_number() OVER () AS datrix_row, {list} FROM {}.{}.{}", id(from), id(&t[0]), id(&t[1])))?;
    }
    let links: Vec<String> = own_keys
        .iter()
        .map(|k| {
            let same: Vec<String> = k.columns.iter().zip(&k.ref_columns).map(|(a, b)| format!("datrix_p.{} = datrix_c.{}", id(b), id(a))).collect();
            format!("SELECT datrix_c.{row} AS child, datrix_p.{row} AS parent FROM {source} datrix_c JOIN {source} datrix_p ON {}", same.join(" AND "))
        })
        .collect();
    // The table refers to itself, and DuckDB does not find a row that the same statement inserts. So each row gets the number
    // of steps down to it, the most if there are several ways, and the rows go in step by step.
    run(c, &format!("CREATE TEMP TABLE datrix_links AS {}", links.join(" UNION ")))?;
    let all = one(c, &format!("SELECT count(*) FROM {source}"))?;
    // shortcut: with several keys a row is visited once per way length, slow for long chains with shortcuts; sort topologically if that matters
    let steps = format!(
        "WITH RECURSIVE w(r, n) USING KEY (r) AS (SELECT {row}, 0 FROM {source} WHERE {row} NOT IN (SELECT child FROM temp.main.datrix_links) \
         UNION SELECT l.child, max(w.n + 1) FROM w JOIN temp.main.datrix_links l ON l.parent = w.r WHERE w.n < {all} GROUP BY l.child)"
    );
    let own: Vec<String> = columns.iter().map(|n| format!("datrix_c.{n}")).collect();
    run(c, &format!("CREATE TEMP TABLE datrix_rows AS {steps} SELECT w.n AS datrix_step, {} FROM {source} datrix_c JOIN w ON w.r = datrix_c.{row} ORDER BY w.n", own.join(", ")))?;
    let found = rows(c, "SELECT count(*), coalesce(max(datrix_step), 0) FROM temp.main.datrix_rows")?.pop().unwrap_or_default();
    if found[0] != all {
        return Err(format!("Not every row of {}.{} could be copied, as its rows refer to each other", t[0], t[1]));
    }
    let last: u64 = found[1].parse().map_err(|_| "cannot put the rows in order")?;
    for first in (0..=last).step_by(TOGETHER as usize) {
        if ctl.stopped() {
            return Err(STOPPED.into());
        }
        let some: Vec<String> = (first..=last.min(first + TOGETHER - 1)).map(|n| format!("INSERT INTO {target} ({list}) SELECT {list} FROM temp.main.datrix_rows WHERE datrix_step = {n}")).collect();
        run(c, &some.join(";\n"))?;
    }
    run(c, "DROP TABLE IF EXISTS temp.main.datrix_all")?;
    run(c, "DROP TABLE temp.main.datrix_rows")?;
    run(c, "DROP TABLE temp.main.datrix_links")
}

/// Macros that several schemas have: (name, statement that makes one for all of them). DuckDB copies every table from one
/// place, where a name can only mean one of them, and it only needs to find something that fits: the table keeps its text.
// shortcut: a call that names a parameter fails if only another schema's macro with as many has it; add those if it happens
fn shared_macros(c: &mut dyn Connection, db: &str) -> Result<Vec<Vec<String>>, String> {
    let quoted = |s: &str| format!("'\"' || replace({s}, '\"', '\"\"') || '\"'");
    rows(
        c,
        &format!(
            "WITH m AS (SELECT lower(function_name) AS f, schema_name AS s, parameters AS p FROM duckdb_functions() WHERE database_name = {} AND function_type = 'macro' AND NOT internal), \
             clash AS (SELECT f, max(len(p)) AS most FROM m WHERE f NOT IN (SELECT lower(function_name) FROM duckdb_functions() WHERE database_name = 'temp') GROUP BY f HAVING count(DISTINCT s) > 1), \
             forms AS (SELECT f, n, arg_min(p, len(p))[1:n] AS p FROM clash JOIN m USING (f), LATERAL (SELECT unnest(range(most + 1)) AS n) WHERE n <= len(p) GROUP BY f, n) \
             SELECT f, 'CREATE TEMP MACRO ' || {} || string_agg('(' || array_to_string([{} for x in p], ', ') || ') AS NULL', ', ' ORDER BY n) FROM forms GROUP BY f",
            lit(db),
            quoted("f"),
            quoted("x")
        ),
    )
}

/// Copies everything, inside a transaction, and ends up inside one of them: see [`go_back`].
fn copy(c: &mut dyn Connection, from: &str, to: &str, ctl: &Control) -> Result<(), String> {
    // DuckDB makes the tables before the macros that their defaults and checks may call: until then it finds those in `from`.
    let (tables, keys) = tables(c, from)?;
    let shared = shared_macros(c, from)?;
    for m in &shared {
        run(c, &m[1])?;
    }
    run(c, &format!("COPY FROM DATABASE {} TO {} (SCHEMA)", id(from), id(to)))?;
    for m in &shared {
        run(c, &format!("DROP MACRO temp.main.{}", id(&m[0])))?;
    }
    // An index is made of what its expression means at that moment, so these have to be made again.
    let indexes = if shared.is_empty() { vec![] } else { rows(c, &format!("SELECT schema_name, index_name, sql, comment FROM duckdb_indexes() WHERE database_name = {}", lit(to)))? };
    for i in &indexes {
        run(c, &format!("DROP INDEX {}.{}.{}", id(to), id(&i[0]), id(&i[1])))?;
    }
    for t in tables.iter().rev() {
        if ctl.stopped() {
            return Err(STOPPED.into());
        }
        stand_in(c, to, &t[0])?;
        copy_rows(c, from, to, t, &keys, ctl)?;
    }
    for i in &indexes {
        stand_in(c, to, &i[0])?;
        run(c, &i[2])?;
        if !i[3].is_empty() {
            run(c, &format!("COMMENT ON INDEX {}.{}.{} IS {}", id(to), id(&i[0]), id(&i[1]), lit(&i[3])))?;
        }
    }
    // COPY leaves the triggers out; they come last, or they would fire. Their text has the names as they were typed.
    for t in rows(c, &format!("SELECT schema_name, sql FROM duckdb_triggers() WHERE database_name = {} ORDER BY trigger_oid", lit(from)))? {
        stand_in(c, to, &t[0])?;
        run(c, &t[1])?;
    }
    Ok(())
}

/// Runs `f` in a transaction: all of it or, after an error, nothing.
fn whole(c: &mut dyn Connection, ctl: &Control, f: impl FnOnce(&mut dyn Connection) -> Result<(), String>) -> Result<(), String> {
    run(c, "BEGIN TRANSACTION")?;
    let r = f(c).and_then(|()| if ctl.stopped() { Err(STOPPED.into()) } else { run(c, "COMMIT") });
    if r.is_err() {
        let _ = run(c, "ROLLBACK");
    }
    r
}

/// Removes a database file and what DuckDB may have left beside it.
fn remove(file: &Path) {
    let _ = std::fs::remove_file(file);
    let _ = std::fs::remove_file(beside(file, ".wal"));
}

/// Copies the database file `db` to the new file `to`.
pub fn backup(c: &mut dyn Connection, db: &Path, to: &Path, ctl: &Control) -> Result<(), String> {
    if same_file(db, to) {
        return Err("The backup cannot replace the database itself: choose another file".into());
    }
    no_transaction(c)?;
    let part = beside(to, ".part");
    remove(&part);
    let way = way_back(c)?;
    let from = Attached::new(c, db, "datrix_db", true)?;
    let r = Attached::new(c, &part, COPY, false).and_then(|a| {
        let r = ctl.interruptible(c.canceller(), || whole(c, ctl, |c| copy(c, &from.name, COPY, ctl)));
        let back = go_back(c, &way);
        let closed = a.close(c);
        r.and(back).and(closed)
    });
    let closed = from.close(c);
    let r = r.and(closed).and_then(|()| if ctl.stopped() { Err(STOPPED.into()) } else { Ok(()) });
    let r = r.and_then(|()| std::fs::rename(&part, to).map_err(|e| format!("cannot finish {}: {e}", to.display()))).and_then(|()| {
        // What a crash left beside the file that was replaced: DuckDB would take it for this one's.
        let old = beside(to, ".wal");
        match std::fs::remove_file(&old) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("The backup is complete, but delete {} before you use it, as it belongs to the file that was replaced: {e}", old.display())),
            _ => Ok(()),
        }
    });
    if r.is_err() {
        let _ = run(c, &format!("DETACH DATABASE IF EXISTS {COPY}"));
        remove(&part);
    }
    r
}

/// Drops everything in `db`, inside a transaction. No statement here may fail, as that would end it.
fn clear(c: &mut dyn Connection, db: &str) -> Result<(), String> {
    let (cat, own) = (id(db), lit(db));
    for r in rows(c, &format!("SELECT schema_name, view_name FROM duckdb_views() WHERE database_name = {own} AND NOT internal"))? {
        run(c, &format!("DROP VIEW {cat}.{}.{}", id(&r[0]), id(&r[1])))?;
    }
    // (A table cannot go while a trigger of another one writes to it.)
    for r in rows(c, &format!("SELECT schema_name, table_name, trigger_name FROM duckdb_triggers() WHERE database_name = {own}"))? {
        run(c, &format!("DROP TRIGGER {} ON {cat}.{}.{}", id(&r[2]), id(&r[0]), id(&r[1])))?;
    }
    for t in tables(c, db)?.0 {
        run(c, &format!("DROP TABLE {cat}.{}.{}", id(&t[0]), id(&t[1])))?;
    }
    for r in rows(c, &format!("SELECT schema_name FROM duckdb_schemas() WHERE database_name = {own} AND NOT internal"))? {
        run(c, &format!("DROP SCHEMA {cat}.{} CASCADE", id(&r[0])))?;
    }
    let rest = format!(
        "SELECT DISTINCT CASE function_type WHEN 'table_macro' THEN 'MACRO TABLE' ELSE 'MACRO' END, schema_name, function_name FROM duckdb_functions() WHERE database_name = {own} AND NOT internal \
         UNION ALL SELECT 'SEQUENCE', schema_name, sequence_name FROM duckdb_sequences() WHERE database_name = {own} \
         UNION ALL SELECT 'TYPE', schema_name, type_name FROM duckdb_types() WHERE database_name = {own} AND NOT internal"
    );
    // (A type can be made of others, which take it along.)
    for r in rows(c, &rest)? {
        run(c, &format!("DROP {} IF EXISTS {cat}.{}.{} CASCADE", r[0], id(&r[1]), id(&r[2])))?;
    }
    Ok(())
}

/// Replaces everything in the file `db`, which is made if it is not there, by the backup `from`: all of it or, after an
/// error, nothing. `check` is told what `db` holds before anything changes, as [`objects`] tells it.
pub fn restore(c: &mut dyn Connection, db: &Path, from: &Path, ctl: &Control, check: &dyn Fn(Option<u64>) -> Result<(), String>) -> Result<(), String> {
    if same_file(db, from) {
        return Err("This file is the database itself: choose a backup of it".into());
    }
    no_transaction(c)?;
    let new = !db.exists();
    let way = way_back(c)?;
    let source = Attached::new(c, from, COPY, true)?;
    let mut committed = false;
    let r = Attached::new(c, db, "datrix_db", false).and_then(|to| {
        let r = ctl.interruptible(c.canceller(), || {
            let n = count(c, &to.name)?;
            check(if new && n == 0 { None } else { Some(n) })?;
            let r = whole(c, ctl, |c| clear(c, &to.name).and_then(|()| copy(c, &source.name, &to.name, ctl)));
            committed = r.is_ok();
            r
        });
        let back = go_back(c, &way);
        let closed = to.close(c);
        r.and(back).and(closed)
    });
    let r = r.and(source.close(c));
    if committed {
        return r.map_err(|e| format!("Everything was restored, but cleaning up afterwards failed: {e}"));
    }
    if r.is_err() && new {
        remove(db);
    }
    r
}
