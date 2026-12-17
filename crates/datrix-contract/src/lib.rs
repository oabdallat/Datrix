//! One behavioural contract for every [`Driver`]. A new driver is done when this passes.
//!
//! Panics with a message naming the broken clause, so it can be called from any test.

use datrix_core::{Connection, ConnectionConfig, Driver, Error, Value, BATCH_ROWS};
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

pub fn run(driver: &dyn Driver, cfg: &ConnectionConfig) {
    let id = driver.id();
    let mut c = driver.connect(cfg).unwrap_or_else(|e| panic!("{id}: connect: {e}"));

    // clean slate (child first because of the foreign key)
    for t in ["ct_child", "ct_parent"] {
        let _ = c.execute(&format!("DROP TABLE IF EXISTS {t}"), 1);
    }
    let ddl = [
        "CREATE TABLE ct_parent(id INTEGER PRIMARY KEY)",
        "CREATE TABLE ct_child(id INTEGER PRIMARY KEY, name VARCHAR(50), parent_id INTEGER, \
         FOREIGN KEY (parent_id) REFERENCES ct_parent(id))",
        "INSERT INTO ct_parent VALUES (1)",
        "INSERT INTO ct_child VALUES (1, 'it''s', 1), (2, NULL, 1), (3, 'c', 1)",
    ];
    for s in ddl {
        c.execute(s, 10).unwrap_or_else(|e| panic!("{id}: `{s}`: {e}"));
    }

    // 1. rows, ordering of columns, NULL and text/int mapping
    let rs = c.execute("SELECT id, name FROM ct_child ORDER BY id", 100).unwrap();
    assert_eq!(rs.columns, ["id", "name"], "{id}: column names");
    assert_eq!(rs.rows[0], [Value::Int(1), Value::Text("it's".into())], "{id}: int + text");
    assert_eq!(rs.rows[1][1], Value::Null, "{id}: NULL");
    assert!(!rs.truncated, "{id}: not truncated");

    // 2. the row limit
    let rs = c.execute("SELECT id FROM ct_child ORDER BY id", 2).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (2, true), "{id}: limit sets truncated");

    // 3. affected rows for writes
    let rs = c.execute("UPDATE ct_child SET name = 'z' WHERE id = 3", 1).unwrap();
    assert_eq!(rs.affected, Some(1), "{id}: affected");

    // 4. errors are errors, and the connection survives them
    assert!(c.execute("SELEKT nonsense", 1).is_err(), "{id}: bad SQL must fail");
    assert!(c.execute("SELECT 1", 1).is_ok(), "{id}: connection usable after an error");

    // 5. schema metadata
    let tables = c.tables().unwrap();
    assert!(tables.iter().any(|t| t.name.name == "ct_child" && !t.is_view), "{id}: tables() lists ct_child");
    let cols = c.columns(&"ct_child".into()).unwrap();
    let names: Vec<_> = cols.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["id", "name", "parent_id"], "{id}: columns() order");
    assert!(cols[0].primary_key && !cols[1].primary_key, "{id}: primary key flag");

    // 6. foreign keys, when the driver says it can report them
    if driver.capabilities().foreign_keys {
        let fks = c.foreign_keys().unwrap();
        let fk = fks.iter().find(|k| k.table.name == "ct_child").unwrap_or_else(|| panic!("{id}: foreign_keys() misses ct_child"));
        assert_eq!((fk.columns.as_slice(), fk.ref_columns.as_slice()), (&["parent_id".to_string()][..], &["id".to_string()][..]), "{id}: fk columns");
        assert!(fk.ref_table.name == "ct_parent", "{id}: fk target");
    }

    for t in ["ct_child", "ct_parent"] {
        let _ = c.execute(&format!("DROP TABLE {t}"), 1);
    }

    dotted_name(driver, c.as_mut());
    streaming(id, c.as_mut());
    cancelling(id, c);
}

/// 6b. A dot in a table's name is part of the name: the listed table can be described, read and written.
fn dotted_name(driver: &dyn Driver, c: &mut dyn Connection) {
    let (id, d) = (driver.id(), driver.dialect());
    let q = d.quote_ident("v1.0_ct");
    let _ = c.execute(&format!("DROP TABLE IF EXISTS {q}"), 1);
    for s in [format!("CREATE TABLE {q}(id INTEGER PRIMARY KEY, up INTEGER, FOREIGN KEY (up) REFERENCES {q}(id))"), format!("INSERT INTO {q} VALUES (1, NULL)")] {
        c.execute(&s, 1).unwrap_or_else(|e| panic!("{id}: `{s}`: {e}"));
    }
    let name = c.tables().unwrap().into_iter().map(|t| t.name).find(|n| n.to_string() == "v1.0_ct").unwrap_or_else(|| panic!("{id}: tables() lists v1.0_ct"));
    let cols = c.columns(&name).unwrap();
    assert!(cols.len() == 2 && cols[0].primary_key, "{id}: columns() of a dotted name: {cols:?}");
    let table = d.quote_table(&name);
    let rs = c.execute(&format!("UPDATE {table} SET up = 1 WHERE id = 1"), 1).unwrap_or_else(|e| panic!("{id}: write {table}: {e}"));
    assert_eq!(rs.affected, Some(1), "{id}: write {table}");
    if driver.capabilities().foreign_keys {
        assert!(c.foreign_keys().unwrap().iter().any(|k| k.table == name && k.ref_table == name), "{id}: foreign_keys() spells v1.0_ct as tables() does");
    }
    c.execute(&format!("DROP TABLE {table}"), 1).unwrap_or_else(|e| panic!("{id}: drop {table}: {e}"));
}

/// 1 200 rows with no recursion (MySQL caps recursive CTEs at 1 000 iterations) and no CTE at all
/// (MySQL 5.7 has none): four copies of a ten-digit derived table.
const SERIES: &str = "SELECT a.i + 10 * b.i + 100 * c.i + 1000 * e.i AS n FROM \
     (SELECT 0 AS i UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9) a, \
     (SELECT 0 AS i UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9) b, \
     (SELECT 0 AS i UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9) c, \
     (SELECT 0 AS i UNION ALL SELECT 1) e \
     WHERE a.i + 10 * b.i + 100 * c.i + 1000 * e.i < 1200";

fn streaming(id: &str, c: &mut dyn Connection) {
    // 7. every row arrives, in bounded batches, header first
    let (mut batches, mut total, mut cols, mut biggest) = (0, 0, vec![], 0);
    let end = c
        .stream(SERIES, 100_000, &mut |b| {
            batches += 1;
            if batches == 1 {
                cols = b.columns.clone();
            } else {
                assert!(b.columns.is_empty(), "{id}: only the first batch carries columns");
            }
            total += b.rows.len();
            biggest = biggest.max(b.rows.len());
            ControlFlow::Continue(())
        })
        .unwrap_or_else(|e| panic!("{id}: stream: {e}"));
    assert_eq!((cols.len(), total, end.truncated), (1, 1200, false), "{id}: stream delivers every row");
    assert!(biggest <= BATCH_ROWS && batches >= 3, "{id}: rows are batched ({batches} batches, largest {biggest})");

    // 8. the row limit applies to streams
    let mut n = 0;
    let end = c
        .stream(SERIES, 700, &mut |b| {
            n += b.rows.len();
            ControlFlow::Continue(())
        })
        .unwrap();
    assert_eq!((n, end.truncated), (700, true), "{id}: stream honours the limit");

    // 9. stopping early is clean and leaves the connection usable
    let mut seen = 0;
    let end = c
        .stream(SERIES, 100_000, &mut |b| {
            seen += b.rows.len();
            if seen >= BATCH_ROWS { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
        })
        .unwrap_or_else(|e| panic!("{id}: early stop: {e}"));
    assert!(end.truncated && seen < 1200, "{id}: early stop is reported as truncated");
    assert_eq!(c.execute("SELECT 1", 1).unwrap().rows.len(), 1, "{id}: connection usable after an early stop");
}

/// 10. A query that never finishes can be interrupted from another thread.
fn cancelling(id: &str, mut c: Box<dyn Connection>) {
    let Some(cancel) = c.canceller() else { return };
    let slow = match id {
        "sqlite" => "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c",
        "postgres" => "SELECT pg_sleep(60)",
        "mysql" => "SELECT SLEEP(60)",
        _ => return,
    };
    let t = Instant::now();
    let worker = std::thread::spawn(move || {
        let _ = c.stream(slow, 10, &mut |_| ControlFlow::Continue(()));
        c
    });
    std::thread::sleep(Duration::from_millis(500));
    cancel();
    let mut c = worker.join().unwrap();
    assert!(t.elapsed() < Duration::from_secs(20), "{id}: cancel did not interrupt the query");
    assert_eq!(c.execute("SELECT 1", 1).unwrap().rows.len(), 1, "{id}: connection usable after cancel");
}

/// A connection that the server ended is told apart from a statement that failed. `kill`: ends the session it runs in.
pub fn losing(driver: &dyn Driver, cfg: &ConnectionConfig, kill: &str) {
    let mut c = driver.connect(cfg).unwrap();
    assert!(matches!(c.execute("SELEC nope", 1), Err(Error::Query(_))));
    c.execute("SELECT 1", 1).expect("an error does not cost the connection");
    let _ = c.execute(kill, 1);
    let r = c.execute("SELECT 1", 1);
    assert!(matches!(r, Err(Error::Connect(_))), "{r:?}");
}

/// `sql` cannot be sent, or fails with words about some other connection: this one is not lost by that.
pub fn refused(driver: &dyn Driver, cfg: &ConnectionConfig, sql: &str) {
    let mut c = driver.connect(cfg).unwrap();
    let r = c.execute(sql, 1);
    assert!(matches!(r, Err(Error::Query(_))), "{r:?}");
    c.execute("SELECT 1", 1).expect("the connection stays");
}
