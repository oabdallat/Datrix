use super::*;
use std::ops::ControlFlow;

fn open(path: &str, extra: &[(&str, &str)]) -> Result<Box<dyn Connection>> {
    let options = [("path", path)].iter().chain(extra).map(|(k, v)| (k.to_string(), v.to_string())).collect();
    DuckDbDriver.connect(&ConnectionConfig { name: "t".into(), driver: "duckdb".into(), options })
}

fn mem() -> Box<dyn Connection> {
    open(":memory:", &[]).unwrap()
}

fn text(c: &mut Box<dyn Connection>, sql: &str) -> Vec<String> {
    c.execute(sql, 100).unwrap_or_else(|e| panic!("{sql}: {e}")).rows.iter().map(|r| r.iter().map(Value::to_string).collect::<Vec<_>>().join("|")).collect()
}

/// `test_all_types()` has the smallest value, the largest and NULL of every type there is.
#[test]
fn every_type_is_shown_as_duckdb_writes_it() {
    let mut c = mem();
    let types = c.execute("SELECT column_name FROM (DESCRIBE SELECT * FROM test_all_types())", 500).unwrap().rows;
    assert!(types.len() > 50, "{}", types.len());
    for t in types {
        let name = Dialect::Ansi.quote_ident(&t[0].to_string());
        let rs = c.execute(&format!("SELECT {name}, CAST({name} AS VARCHAR) FROM test_all_types()"), 10).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(rs.columns[0], t[0].to_string());
        for r in &rs.rows {
            match (&r[0], &r[1]) {
                (Value::Blob(_), Value::Text(_)) => assert_eq!(name, "\"blob\""),
                (Value::Float(x), Value::Text(s)) => assert_eq!(x.to_string().parse::<f64>().unwrap(), s.parse::<f64>().unwrap(), "{name}"),
                (a, b) => assert_eq!(a.to_string(), b.to_string(), "{name}"),
            }
        }
    }
    let rs = c.execute("SELECT 0.1::FLOAT, sum(x), 1 AS a, 2 AS a, 18446744073709551615::UBIGINT, DATE '2020-01-02' FROM (VALUES (1), (2)) v(x)", 1).unwrap();
    assert_eq!(rs.rows[0], [Value::Float(0.1), Value::Int(3), Value::Int(1), Value::Int(2), Value::Text("18446744073709551615".into()), Value::Text("2020-01-02".into())]);
    assert_eq!(rs.columns[2..4], ["a", "a"]);
}

#[test]
fn returning_beyond_the_limit_still_writes_everything() {
    let mut c = mem();
    c.execute("CREATE TABLE t(id INTEGER, ts TIMESTAMP, z TIMESTAMPTZ, d DECIMAL(9,2))", 1).unwrap();
    let mut rows = 0;
    let end = c
        .stream("INSERT INTO t SELECT i, '2020-01-02 03:04:05.5', '2020-01-02 03:04:05+00', 1.5 FROM range(100000) r(i) RETURNING *", 100_000, &mut |b| {
            rows += b.rows.len();
            ControlFlow::Break(())
        })
        .unwrap();
    assert_eq!((rows, end.truncated, end.affected), (BATCH_ROWS, true, Some(100_000)));
    assert_eq!(text(&mut c, "SELECT count(*) FROM t"), ["100000"]);
    assert_eq!(text(&mut c, "DELETE FROM t WHERE id = 7 RETURNING ts, z, d"), ["2020-01-02 03:04:05.500|2020-01-02 03:04:05+00|1.50"]);
    assert_eq!(c.execute("WITH x AS (SELECT 8 AS i) DELETE FROM t WHERE id IN (SELECT i FROM x)", 1).unwrap().affected, Some(1));
    assert_eq!(c.execute("SELECT count(*) AS \"Count\" FROM t", 1).unwrap().rows[0], [Value::Int(99_998)], "a query, not a count of changes");
}

/// A word in a string or a comment changes nothing about how a statement is run.
#[test]
fn a_query_stops_at_the_limit_and_a_write_reports_its_rows() {
    let mut c = mem();
    c.execute("CREATE TABLE t AS SELECT i AS a, 'x' AS s, DATE '2020-01-02' AS d FROM range(10000) r(i)", 1).unwrap();
    for sql in ["SELECT * FROM t; -- all", "SELECT * FROM t WHERE s <> 'returning'", "PIVOT t ON s USING count(*) GROUP BY a", "SELECT 1; FROM t"] {
        let rs = c.execute(sql, 3).unwrap_or_else(|e| panic!("{sql}: {e}"));
        assert_eq!((rs.rows.len(), rs.truncated, rs.affected), (3, true, None), "{sql}");
    }
    assert_eq!(c.execute("UPDATE t SET s = 'returning customer' WHERE a < 2", 1).unwrap().affected, Some(2));
    let rs = c.execute("WITH x AS (INSERT INTO t SELECT * FROM t RETURNING a) SELECT * FROM x", 3).unwrap();
    assert_eq!((rs.rows.len(), rs.affected), (3, Some(10_000)));
    assert_eq!(text(&mut c, "SELECT count(*) FROM t"), ["20000"]);
}

/// Looking at a statement before it runs must not cost the transaction.
#[test]
fn an_unusual_statement_leaves_the_transaction_alone() {
    let mut c = mem();
    c.execute("CREATE TABLE t(a INTEGER, d DATE)", 1).unwrap();
    c.execute("BEGIN", 1).unwrap();
    c.execute("INSERT INTO t VALUES (1, '2020-01-02')", 1).unwrap();
    for sql in ["SELECT d FROM t; -- c", "SELECT 1; SELECT d FROM t;", "WITH x AS (SELECT 1) UPDATE t SET a = 2", "FROM t", "SHOW TABLES", "DESCRIBE t", "SUMMARIZE t", "PIVOT t ON a USING count(*)", "TABLE t", "EXPLAIN SELECT 1", "PRAGMA table_info('t')", "(SELECT d FROM t)"] {
        c.execute(sql, 10).unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    c.execute("COMMIT", 1).unwrap();
    assert_eq!(text(&mut c, "SELECT a, d FROM t"), ["2|2020-01-02"]);
    let e = c.execute("SELECT nope FROM t", 1).unwrap_err().to_string();
    assert!(e.contains("LINE 1: SELECT nope FROM t"), "it quotes what the user wrote: {e}");
    assert_eq!(c.execute("-- nothing", 1).unwrap_err().to_string(), "there is no statement to run");
}

#[test]
fn a_read_only_connection_cannot_write_and_shares_the_file() {
    assert!(open("", &[]).is_err());
    let path = std::env::temp_dir().join(format!("datrix-duck-{}.duckdb", std::process::id()));
    let p = path.to_str().unwrap();
    let mut c = open(p, &[]).unwrap();
    c.execute("CREATE TABLE t(a INTEGER)", 1).unwrap();
    drop(c);
    let mut c = open(p, &[("read_only", "on")]).unwrap();
    assert!(c.execute("INSERT INTO t VALUES (1)", 1).is_err());
    assert_eq!(text(&mut c, "SELECT count(*) FROM t"), ["0"]);
    drop(c);
    std::fs::remove_file(&path).unwrap();
    assert!(open(p, &[("read_only", "on")]).is_err(), "it makes no file");
    open(":memory:", &[("read_only", "on")]).unwrap();
}

#[test]
fn objects_are_listed() {
    let mut c = mem();
    for sql in [
        "CREATE SCHEMA s", "CREATE TABLE s.p(a INTEGER, b INTEGER, PRIMARY KEY (a, b))", "CREATE TABLE s.c(x INTEGER, y INTEGER, UNIQUE (x), FOREIGN KEY (x, y) REFERENCES s.p(a, b))", "CREATE UNIQUE INDEX i ON s.c(y)",
        "CREATE SEQUENCE q START 5", "CREATE TYPE mood AS ENUM ('ok')", "CREATE MACRO m(a) AS a, (a, b) AS a + b", "CREATE VIEW v AS SELECT x FROM s.c", "CREATE TEMP TABLE hidden(a INTEGER)",
        "CREATE TRIGGER g AFTER INSERT ON s.p FOR EACH STATEMENT INSERT INTO s.c VALUES (1, 1)",
    ] {
        c.execute(sql, 1).unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let tables: Vec<_> = c.tables().unwrap().into_iter().map(|t| (t.name.to_string(), t.is_view)).collect();
    assert_eq!(tables, [("main.v".to_string(), true), ("s.c".into(), false), ("s.p".into(), false)]);
    let all = c.objects().unwrap();
    let found: Vec<String> = all.iter().filter(|o| o.kind != "tool").map(|o| format!("{} {} {} {}", o.kind, o.schema, o.name, o.detail)).collect();
    assert_eq!(found, ["schema  main ", "schema  s ", "sequence main q next 5", "datatype main mood enum", "function main m (a) (a, b)", "index s i c - unique", "trigger s g p"]);
    // What a click on one of them runs.
    for o in all.iter().filter(|o| o.ddl.starts_with("SELECT") || o.kind == "tool") {
        assert!(!c.execute(&o.ddl, 5000).unwrap_or_else(|e| panic!("{}: {e}", o.name)).rows.is_empty(), "{}", o.name);
    }
    let fks = c.foreign_keys().unwrap();
    assert_eq!((fks.len(), &fks[0].columns[..], &fks[0].ref_columns[..], fks[0].ref_table.to_string()), (1, &["x".to_string(), "y".into()][..], &["a".to_string(), "b".into()][..], "s.p".to_string()));
    let cols = c.columns(&TableRef::new("s", "p")).unwrap();
    assert!(cols.iter().all(|c| c.primary_key && !c.nullable && c.data_type == "INTEGER") && cols.len() == 2, "{cols:?}");
    assert_eq!(c.columns(&TableRef::new("", "v")).unwrap()[0].name, "x");
}

/// `public` is a schema like any other here: its tables are not those of `main`, also after the trip over the plugin wire.
#[test]
fn a_schema_called_public_is_not_main() {
    let mut c = mem();
    for sql in ["CREATE TABLE t(a INTEGER PRIMARY KEY)", "CREATE SCHEMA public", "CREATE TABLE public.t(a INTEGER PRIMARY KEY, b INTEGER)", "CREATE TABLE public.kid(a INTEGER REFERENCES public.t(a))", "INSERT INTO public.t VALUES (5, 6)"] {
        c.execute(sql, 1).unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let tables: Vec<String> = c.tables().unwrap().into_iter().map(|t| t.name.into()).collect();
    assert_eq!(tables, ["main.t", "public.kid", "public.t"]);
    let t = TableRef::from(&*tables[2]);
    assert_eq!(text(&mut c, &format!("SELECT * FROM {}", Dialect::DuckDb.quote_table(&t))), ["5|6"]);
    assert_eq!(c.columns(&t).unwrap().len(), 2);
    assert_eq!(c.foreign_keys().unwrap()[0].ref_table, t);
}

/// An error in the list would end the user's transaction.
#[test]
fn a_used_up_sequence_is_listed() {
    let mut c = mem();
    c.execute("CREATE SEQUENCE q START 9223372036854775807", 1).unwrap();
    c.execute("SELECT nextval('q')", 1).unwrap();
    c.execute("BEGIN", 1).unwrap();
    assert!(c.objects().unwrap().iter().any(|o| o.kind == "sequence" && o.detail == "next 9223372036854775808"));
    c.execute("COMMIT", 1).unwrap();
}

#[test]
fn a_write_that_returns_zoned_times_inside_others_succeeds() {
    let mut c = mem();
    let z = "TIMESTAMPTZ '2020-01-02 03:04:05+00'";
    let got = text(&mut c, &format!("CREATE TABLE t(l TIMESTAMPTZ[], s STRUCT(a TIMESTAMPTZ[1]), m MAP(INTEGER, TIMESTAMPTZ), u UNION(z TIMESTAMPTZ, i INTEGER)); INSERT INTO t VALUES ([{z}, NULL], {{'a': [{z}]}}, MAP {{1: {z}}}, {z}) RETURNING *"));
    assert!(got.len() == 1 && got[0].matches("2020-01-02 03:04:05+00").count() >= 3, "{got:?}");
    assert_eq!(text(&mut c, "SELECT count(*) FROM t"), ["1"]);
}

#[test]
fn a_count_behind_other_statements_is_a_result() {
    let mut c = mem();
    c.execute("CREATE TABLE t AS SELECT i, i % 2 AS s FROM range(20) r(i)", 1).unwrap();
    for (sql, n) in [("SELECT 1; SELECT count(*) FROM t", "20"), ("SELECT count(*) FROM (PIVOT t ON s USING count(*))", "20")] {
        assert_eq!(text(&mut c, sql), [n], "{sql}");
    }
    assert_eq!(c.execute("SELECT 1; DELETE FROM t WHERE i < 3", 1).unwrap().affected, Some(3));
}

/// `duckdb_constraints()` resolves the names in every check, and fails for a macro that is out of reach.
#[test]
fn a_check_with_a_macro_of_another_schema_hides_nothing() {
    let mut c = mem();
    for sql in ["CREATE TABLE t(a INTEGER PRIMARY KEY)", "CREATE TABLE k(a INTEGER REFERENCES t(a))", "CREATE SCHEMA s", "USE s", "CREATE MACRO zz(x) AS x + 2", "CREATE TABLE u(x INTEGER PRIMARY KEY, CHECK (zz(x) > 0))", "USE main", "BEGIN"] {
        c.execute(sql, 1).unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    c.execute("CREATE TABLE fresh(a INTEGER, \"b.\"\"b\" INTEGER, PRIMARY KEY (a, \"b.\"\"b\"))", 1).unwrap();
    assert!(c.columns(&"fresh".into()).unwrap().iter().all(|k| k.primary_key), "not committed yet");
    assert!(c.columns(&"main.t".into()).unwrap()[0].primary_key && c.columns(&"s.u".into()).unwrap()[0].primary_key);
    assert_eq!(c.foreign_keys().unwrap().len(), 1);
    c.execute("COMMIT", 1).unwrap();
}

#[test]
fn a_key_leads_to_the_table_by_its_real_name() {
    let mut c = mem();
    for sql in ["CREATE TABLE Customers(Id INTEGER PRIMARY KEY)", "CREATE TABLE orders(Cust INTEGER, FOREIGN KEY (cust) REFERENCES customers(ID))", "BEGIN", "CREATE TABLE fresh(c INTEGER REFERENCES CUSTOMERS)"] {
        c.execute(sql, 1).unwrap();
    }
    let keys = c.foreign_keys().unwrap();
    assert_eq!(keys.iter().map(|k| (k.table.name.as_str(), &k.columns[0][..], k.ref_table.to_string(), &k.ref_columns[0][..])).collect::<Vec<_>>(), [("fresh", "c", "main.Customers".to_string(), "Id"), ("orders", "Cust", "main.Customers".into(), "Id")]);
}

/// Two macros of one name: whichever DuckDB finds, one of the checks does not fit it.
#[test]
fn macros_of_one_name_hide_no_key() {
    let mut c = mem();
    for sql in ["CREATE SCHEMA s", "CREATE MACRO z(x) AS x + 1", "CREATE MACRO s.z(x, y) AS x + y", "CREATE TABLE p(id INTEGER PRIMARY KEY, CHECK (z(id) > 0))", "USE s", "CREATE TABLE p(id INTEGER PRIMARY KEY, up INTEGER REFERENCES p(id), CHECK (z(id, 1) > 0))", "USE main", "BEGIN"] {
        c.execute(sql, 1).unwrap();
    }
    assert_eq!(c.foreign_keys().unwrap().len(), 1);
    c.execute("COMMIT", 1).unwrap();
}
