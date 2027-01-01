//! DuckDB needs neither a server nor a tool.

use datrix_backup::{Control, STOPPED, duckdb};
use datrix_core::{Connection, ConnectionConfig, Driver};
use std::path::{Path, PathBuf};

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Self {
        let d = std::env::temp_dir().join(format!("datrix-duck-backup-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        Self(d)
    }
    fn files(&self) -> Vec<String> {
        let mut v: Vec<_> = std::fs::read_dir(&self.0).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(path: &Path) -> Box<dyn Connection> {
    let options = [("path".to_string(), path.to_string_lossy().into_owned())].into();
    datrix_duckdb::DuckDbDriver.connect(&ConnectionConfig { name: "t".into(), driver: "duckdb".into(), options }).unwrap()
}

fn all(c: &mut dyn Connection, sql: &str) -> Vec<String> {
    c.execute(sql, 1000).unwrap_or_else(|e| panic!("{sql}: {e}")).rows.iter().map(|r| r.iter().map(ToString::to_string).collect::<Vec<_>>().join("|")).collect()
}

const SHOP: &[&str] = &[
    "CREATE SCHEMA \"s 1\"",
    "CREATE TYPE mood AS ENUM ('ok', 'bad')",
    "CREATE SEQUENCE q START 7",
    "CREATE TABLE a(id INTEGER PRIMARY KEY DEFAULT nextval('q'), m mood, up INTEGER REFERENCES a(id))",
    "CREATE TABLE b(a_id INTEGER REFERENCES a(id), twice INTEGER GENERATED ALWAYS AS (a_id * 2))",
    "CREATE TABLE log(n BIGINT)",
    "INSERT INTO a(m) VALUES ('ok'), ('bad')",
    "INSERT INTO b(a_id) VALUES (7), (8)",
    "CREATE INDEX i ON b(a_id)",
    "CREATE TABLE \"s 1\".\"t\"\"x\" AS SELECT * FROM range(1000) r(n)",
    "CREATE VIEW \"s 1\".v AS SELECT count(*) AS n FROM main.b",
    "CREATE MACRO plus(x, y := 1) AS x + y",
    "CREATE MACRO few(x) AS TABLE SELECT * FROM range(x)",
    "CREATE TRIGGER g AFTER INSERT ON b REFERENCING NEW TABLE AS fresh FOR EACH STATEMENT INSERT INTO log SELECT count(*) FROM fresh",
    "COMMENT ON TABLE a IS 'it''s'",
];

/// What makes SHOP, seen from inside; also uses the parts, among them the trigger.
fn state(c: &mut dyn Connection) -> Vec<String> {
    let mut out = vec![];
    for sql in [
        "SELECT schema_name, table_name, sql, comment FROM duckdb_tables() WHERE database_name = current_database() ORDER BY 1, 2",
        "SELECT schema_name, view_name, sql FROM duckdb_views() WHERE database_name = current_database() AND NOT internal ORDER BY 1, 2",
        "SELECT sql FROM duckdb_indexes() WHERE database_name = current_database()",
        "SELECT sql FROM duckdb_triggers() WHERE database_name = current_database()",
        "SELECT * FROM a ORDER BY id",
        "SELECT * FROM b ORDER BY a_id",
        "SELECT * FROM log",
        "SELECT sum(n) FROM \"s 1\".\"t\"\"x\"",
        "SELECT * FROM \"s 1\".v",
        "SELECT plus(1), plus(1, y := 5), (SELECT count(*) FROM few(3))",
    ] {
        out.extend(all(c, sql));
    }
    out
}

#[test]
fn a_database_comes_back_whole() {
    let d = Dir::new("whole");
    let (db, file, other) = (d.0.join("shop.duckdb"), d.0.join("shop.backup"), d.0.join("new.duckdb"));
    let ctl = Control::default();
    let mut c = open(&db);
    for sql in SHOP {
        c.execute(sql, 1).unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let want = state(c.as_mut());
    // Through the session that has the file open, standing in another schema.
    c.execute("USE \"s 1\"", 1).unwrap();
    let place = "SELECT current_database(), current_schema()";
    let before = all(c.as_mut(), place);
    duckdb::backup(c.as_mut(), &db, &file, &ctl).unwrap();
    assert_eq!(all(c.as_mut(), place), before);
    assert_eq!(datrix_backup::inspect(&file).unwrap().engine, datrix_backup::Engine::DuckDb);
    assert!(duckdb::backup(c.as_mut(), &db, &db, &ctl).is_err() && duckdb::restore(c.as_mut(), &db, &db, &ctl, &|_| Ok(())).is_err());

    // Into a file that is not there, over a connection in memory.
    let mut m = open(Path::new(":memory:"));
    assert_eq!(duckdb::objects(m.as_mut(), &other).unwrap(), None);
    duckdb::restore(m.as_mut(), &other, &file, &ctl, &|n| if n.is_none() { Ok(()) } else { Err("not new".into()) }).unwrap();
    assert_eq!(state(open(&other).as_mut()), want);

    // Over what is there, in the session, and it goes on in the restored database.
    let n = duckdb::objects(c.as_mut(), &db).unwrap().unwrap();
    for sql in ["USE main", "DELETE FROM b", "DROP TABLE log CASCADE", "CREATE TABLE extra(x mood)", "CREATE TABLE \"s 1\".c(a INTEGER)", "CREATE SCHEMA gone", "USE gone"] {
        let _ = c.execute(sql, 1);
    }
    duckdb::restore(c.as_mut(), &db, &file, &ctl, &|_| Ok(())).unwrap();
    assert_eq!((state(c.as_mut()), duckdb::objects(c.as_mut(), &db).unwrap()), (want, Some(n)));
    c.execute("INSERT INTO b(a_id) VALUES (7)", 1).unwrap();
    assert_eq!(all(c.as_mut(), "SELECT * FROM log"), ["1"]);
    assert_eq!(all(c.as_mut(), "SELECT nextval('q')"), ["9"]);
    assert_eq!(all(c.as_mut(), "SELECT count(*) FROM duckdb_databases() WHERE NOT internal"), ["1"], "nothing stays attached");
    drop(c);
    assert_eq!(d.files(), ["new.duckdb", "shop.backup", "shop.duckdb"]);
}

/// What is in the way of dropping: a trigger into a table that comes before its own, and a type made of another.
#[test]
fn a_restore_replaces_things_that_depend_on_each_other() {
    let d = Dir::new("order");
    let (db, file) = (d.0.join("a.duckdb"), d.0.join("a.backup"));
    let mut c = open(&db);
    for sql in [
        "CREATE SCHEMA s", "CREATE TABLE audit(n INTEGER)", "CREATE TABLE orders(x INTEGER)", "CREATE TRIGGER \"t r\" AFTER INSERT ON orders FOR EACH STATEMENT INSERT INTO audit VALUES (1)",
        "CREATE TYPE mood AS ENUM ('ok')", "CREATE TYPE person AS STRUCT(m mood)", "CREATE TYPE s.pair AS STRUCT(p person)", "CREATE TABLE p(p person)", "CREATE SEQUENCE q", "CREATE MACRO f(x) AS x", "CREATE MACRO g(x) AS TABLE SELECT x",
    ] {
        c.execute(sql, 1).unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let n = duckdb::objects(c.as_mut(), &db).unwrap();
    // The new backup does not get the log of the one it replaces.
    std::fs::write(&file, "older").unwrap();
    std::fs::write(d.0.join("a.backup.wal"), "older").unwrap();
    duckdb::backup(c.as_mut(), &db, &file, &Control::default()).unwrap();
    for _ in 0..2 {
        duckdb::restore(c.as_mut(), &db, &file, &Control::default(), &|_| Ok(())).unwrap();
        assert_eq!(duckdb::objects(c.as_mut(), &db).unwrap(), n);
    }
    c.execute("INSERT INTO orders VALUES (1)", 1).unwrap();
    assert_eq!(all(c.as_mut(), "SELECT n FROM audit"), ["1"]);
    drop(c);
    assert_eq!(d.files(), ["a.backup", "a.duckdb"]);
}

/// Refuses to let go of the restored file.
struct Clings(Box<dyn Connection>);
impl Connection for Clings {
    fn execute(&mut self, sql: &str, limit: usize) -> datrix_core::Result<datrix_core::ResultSet> {
        if sql == "DETACH \"datrix_db\"" { Err(datrix_core::Error::Query("disk full".into())) } else { self.0.execute(sql, limit) }
    }
    fn tables(&mut self) -> datrix_core::Result<Vec<datrix_core::TableInfo>> {
        self.0.tables()
    }
    fn columns(&mut self, t: &datrix_core::TableRef) -> datrix_core::Result<Vec<datrix_core::ColumnInfo>> {
        self.0.columns(t)
    }
}

#[test]
fn what_was_restored_stays_when_cleaning_up_fails() {
    let d = Dir::new("cling");
    let (db, file, new) = (d.0.join("a.duckdb"), d.0.join("a.backup"), d.0.join("new.duckdb"));
    let mut c = open(&db);
    c.execute("CREATE TABLE t AS SELECT 1 AS a", 1).unwrap();
    duckdb::backup(c.as_mut(), &db, &file, &Control::default()).unwrap();
    let mut m = Clings(open(Path::new(":memory:")));
    let e = duckdb::restore(&mut m, &new, &file, &Control::default(), &|_| Ok(())).unwrap_err();
    assert!(e.starts_with("Everything was restored") && e.contains("disk full"), "{e}");
    drop(m);
    assert_eq!(all(open(&new).as_mut(), "SELECT a FROM t"), ["1"]);
}

#[test]
fn a_failure_changes_nothing() {
    let d = Dir::new("fail");
    let (db, file, new) = (d.0.join("a.duckdb"), d.0.join("a.backup"), d.0.join("new.duckdb"));
    let mut c = open(&db);
    c.execute("CREATE TABLE t AS SELECT 1 AS a", 1).unwrap();
    std::fs::write(&file, "older").unwrap();
    let stopped = Control::default();
    stopped.stop();
    assert_eq!(duckdb::backup(c.as_mut(), &db, &file, &stopped).unwrap_err(), STOPPED);
    assert_eq!(std::fs::read(&file).unwrap(), b"older");
    // A transaction the user typed is seen, and left as it is.
    let ctl = Control::default();
    c.execute("BEGIN", 1).unwrap();
    c.execute("INSERT INTO t VALUES (2)", 1).unwrap();
    assert!(duckdb::backup(c.as_mut(), &db, &file, &ctl).unwrap_err().contains("open transaction"));
    c.execute("COMMIT", 1).unwrap();
    duckdb::backup(c.as_mut(), &db, &file, &ctl).unwrap();

    c.execute("INSERT INTO t VALUES (3)", 1).unwrap();
    assert_eq!(duckdb::restore(c.as_mut(), &db, &file, &ctl, &|n| Err(format!("{n:?}"))).unwrap_err(), "Some(1)");
    assert_eq!(duckdb::restore(c.as_mut(), &db, &file, &stopped, &|_| Ok(())).unwrap_err(), STOPPED);
    let mut m = open(Path::new(":memory:"));
    assert!(duckdb::restore(m.as_mut(), &new, &file, &stopped, &|_| Ok(())).is_err());
    std::fs::write(d.0.join("x"), "not a database").unwrap();
    assert!(duckdb::restore(c.as_mut(), &db, &d.0.join("x"), &ctl, &|_| Ok(())).is_err());
    assert_eq!(all(c.as_mut(), "SELECT a FROM t ORDER BY a"), ["1", "2", "3"]);
    assert_eq!(all(c.as_mut(), "SELECT count(*) FROM duckdb_databases() WHERE NOT internal"), ["1"]);
    drop(c);
    assert_eq!(d.files(), ["a.backup", "a.duckdb", "x"]);
}

/// What a plain `COPY FROM DATABASE` cannot do. Nothing may hang on the original: the backup is used where that is not open.
#[test]
fn macros_in_tables_rows_with_parents_and_bare_names_come_back() {
    let d = Dir::new("hard");
    let (db, file, alone, new) = (d.0.join("a.duckdb"), d.0.join("a.backup"), d.0.join("alone.backup"), d.0.join("new.duckdb"));
    let mut c = open(&db);
    for sql in [
        "CREATE MACRO z(x) AS x + 1", "CREATE TABLE q(i INTEGER DEFAULT (z(1)), \"g,\" INTEGER GENERATED ALWAYS AS (z(i)), CHECK (z(i) > 0))", "INSERT INTO q VALUES (5)", "CREATE INDEX qi ON q(i)",
        "CREATE TABLE p(id INTEGER PRIMARY KEY, up INTEGER REFERENCES p(id))", "INSERT INTO p SELECT i, NULL FROM range(3000) r(i)", "INSERT INTO p SELECT i, i - 3000 FROM range(3000, 6000) r(i)", "INSERT INTO p VALUES (7000, 5999)",
        "CREATE TABLE two(a INTEGER, \"b b\" INTEGER, x INTEGER, y INTEGER, n INTEGER UNIQUE, m INTEGER REFERENCES two(n), UNIQUE (a, \"b b\"), FOREIGN KEY (x, y) REFERENCES two(a, \"b b\"))",
        "INSERT INTO two VALUES (1, 1, NULL, 9, NULL, NULL)", "INSERT INTO two VALUES (1, 2, 1, 1, 5, NULL)", "INSERT INTO two VALUES (1, 3, 1, 2, NULL, 5)",
        "CREATE TYPE mood AS ENUM ('ok')", "CREATE TYPE person AS STRUCT(m mood)", "CREATE TABLE people(p person)", "INSERT INTO people VALUES ({'m': 'ok'})",
        "CREATE SCHEMA \"s \"\"1\"", "USE \"s \"\"1\"", "CREATE MACRO zz(x) AS x + 2", "CREATE TABLE a(x INTEGER DEFAULT (zz(1)))", "CREATE TABLE l(n INTEGER)",
        "CREATE TRIGGER g AFTER INSERT ON a FOR EACH STATEMENT INSERT INTO l VALUES (1)", "CREATE TRIGGER h AFTER INSERT ON a FOR EACH STATEMENT INSERT INTO main.q VALUES (8)", "USE main",
    ] {
        c.execute(sql, 1).unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let state = |c: &mut dyn Connection| ["SELECT * FROM q", "SELECT * FROM p ORDER BY id", "SELECT * FROM two ORDER BY ALL", "SELECT * FROM people", "SELECT sql FROM duckdb_tables() WHERE database_name = current_database() ORDER BY 1", "SELECT sql FROM duckdb_triggers() ORDER BY 1"].map(|q| all(c, q));
    let want = state(c.as_mut());
    let ctl = Control::default();
    duckdb::backup(c.as_mut(), &db, &file, &ctl).unwrap();
    duckdb::restore(c.as_mut(), &db, &file, &ctl, &|_| Ok(())).unwrap();
    assert_eq!(state(c.as_mut()), want);
    drop(c);
    // With nobody in the file.
    let mut m = open(Path::new(":memory:"));
    duckdb::backup(m.as_mut(), &db, &alone, &ctl).unwrap();
    duckdb::restore(m.as_mut(), &new, &alone, &ctl, &|_| Ok(())).unwrap();
    assert_eq!(all(m.as_mut(), "SELECT count(*) FROM duckdb_tables()"), ["0"], "the list of copied rows is gone");
    for f in [&db, &new] {
        let mut c = open(f);
        assert_eq!(state(c.as_mut()), want);
        c.execute("INSERT INTO q DEFAULT VALUES", 1).unwrap();
        c.execute("USE \"s \"\"1\"", 1).unwrap();
        c.execute("INSERT INTO a DEFAULT VALUES", 1).unwrap();
        assert_eq!((all(c.as_mut(), "SELECT x FROM a"), all(c.as_mut(), "SELECT n FROM l"), all(c.as_mut(), "SELECT * FROM main.q")), (vec!["3".to_string()], vec!["1".into()], vec!["5|6".into(), "2|3".into(), "8|9".into()]));
    }
}

/// Names that mean something else in another place, keys typed in another letter case, and a struct that looks like a table.
#[test]
fn names_that_clash_come_back() {
    let d = Dir::new("names");
    let (db, file, new) = (d.0.join("a.duckdb"), d.0.join("a.backup"), d.0.join("new.duckdb"));
    let mut c = open(&db);
    for sql in [
        "CREATE TABLE Aa(id INTEGER PRIMARY KEY)", "CREATE TABLE z(x INTEGER REFERENCES aa(ID))", "INSERT INTO Aa VALUES (1)", "INSERT INTO z VALUES (1)",
        "CREATE TABLE P(s STRUCT(up INTEGER, rowid INTEGER), id INTEGER PRIMARY KEY, up INTEGER REFERENCES p(ID))", "INSERT INTO P VALUES (NULL, 1, NULL)", "INSERT INTO P VALUES ({'up': 9, 'rowid': 9}, 2, 1)",
        "CREATE TABLE r(ROWID INTEGER, id INTEGER PRIMARY KEY, up INTEGER REFERENCES r(id))", "INSERT INTO r VALUES (5, 1, NULL)", "INSERT INTO r VALUES (5, 2, 1)",
        "CREATE SCHEMA s", "CREATE MACRO F(x, y := 7) AS x + y", "CREATE MACRO s.f(x) AS x || 'a'", "CREATE TABLE m(a INTEGER, CHECK (f(a, y := 2) > 0))", "INSERT INTO m VALUES (1)", "USE s",
        "CREATE TABLE t(a VARCHAR, g VARCHAR GENERATED ALWAYS AS (f(a)), d VARCHAR DEFAULT (f('q')), CHECK (f(a) <> 'qa'))", "CREATE UNIQUE INDEX i ON t((f(a)))", "COMMENT ON INDEX i IS 'it''s'", "INSERT INTO t(a) VALUES ('b'), ('c')", "USE main",
    ] {
        c.execute(sql, 1).unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let state = |c: &mut dyn Connection| {
        let mut v = ["FROM z", "FROM P ORDER BY id", "FROM r ORDER BY id", "FROM m", "SELECT sql FROM duckdb_tables() WHERE database_name = current_database() ORDER BY 1", "SELECT sql, comment FROM duckdb_indexes() ORDER BY 1"].map(|q| all(c, q)).to_vec();
        c.execute("USE s", 1).unwrap();
        v.push(all(c, "FROM t ORDER BY a"));
        for bad in ["INSERT INTO t(a) VALUES ('b')", "INSERT INTO t(a) VALUES ('q')"] {
            assert!(c.execute(bad, 1).is_err(), "{bad}");
        }
        c.execute("USE main", 1).unwrap();
        v
    };
    let want = state(c.as_mut());
    let ctl = Control::default();
    duckdb::backup(c.as_mut(), &db, &file, &ctl).unwrap();
    duckdb::restore(c.as_mut(), &db, &file, &ctl, &|_| Ok(())).unwrap();
    assert_eq!(state(c.as_mut()), want);
    assert_eq!(all(c.as_mut(), "SELECT count(*) FROM duckdb_functions() WHERE database_name = 'temp' AND NOT internal"), ["0"]);
    let mut m = open(Path::new(":memory:"));
    duckdb::restore(m.as_mut(), &new, &file, &ctl, &|_| Ok(())).unwrap();
    assert_eq!(state(open(&new).as_mut()), want);
}

/// As many steps as rows, and a second key that leads straight to the first row.
#[test]
fn a_long_chain_of_rows_comes_back() {
    let d = Dir::new("chain");
    let (db, file) = (d.0.join("a.duckdb"), d.0.join("a.backup"));
    let mut c = open(&db);
    c.execute("CREATE TABLE p(id INTEGER PRIMARY KEY, up INTEGER REFERENCES p(id), root INTEGER REFERENCES p(id))", 1).unwrap();
    let rows: Vec<String> = (0..450).map(|i| if i == 0 { "INSERT INTO p VALUES (0, NULL, NULL)".into() } else { format!("INSERT INTO p VALUES ({i}, {}, 0)", i - 1) }).collect();
    c.execute(&format!("BEGIN; {}; COMMIT", rows.join("; ")), 1).unwrap();
    let want = all(c.as_mut(), "FROM p ORDER BY id");
    duckdb::backup(c.as_mut(), &db, &file, &Control::default()).unwrap();
    assert_eq!(all(open(&file).as_mut(), "FROM p ORDER BY id"), want);
}
