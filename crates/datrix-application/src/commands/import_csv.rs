//! CSV import into an existing table: parse, map headers to columns, insert in batches.

use super::transaction::{ALL_LOST, broken, typed};
use datrix_core::{Connection, Dialect, TableRef};

pub const MAX_FILE: u64 = 128 * 1024 * 1024;
const BATCH_ROWS: usize = 500;
const BATCH_BYTES: usize = 200 * 1024; // stays far below SQLite's 1 MB statement limit

#[derive(Debug)]
pub struct Parsed {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// `(row, column)` of fields written as `""`: an empty string, not NULL. Every other empty field is NULL.
    pub quoted_empty: std::collections::HashSet<(usize, usize)>,
}

/// RFC 4180 with delimiter sniffing (`,` `;` or tab, from the header line). Quoted fields may hold
/// delimiters, quotes (`""`) and newlines. Ragged rows are errors; blank lines are skipped.
pub fn parse_csv(text: &str) -> Result<Vec<Vec<String>>, String> {
    parse_csv_cells(text).map(|(rows, _)| rows)
}

/// Rows plus the `(row, column)` of every quoted empty field.
pub type CsvCells = (Vec<Vec<String>>, std::collections::HashSet<(usize, usize)>);

/// Like [`parse_csv`], also returning which `(row, column)` fields were quoted and empty.
pub fn parse_csv_cells(text: &str) -> Result<CsvCells, String> {
    let mut quoted_empty = std::collections::HashSet::new();
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let header = text.lines().next().unwrap_or("");
    let delim = [',', ';', '\t'].into_iter().max_by_key(|d| header.matches(*d).count()).unwrap_or(',');
    let (mut rows, mut row, mut field) = (vec![], vec![], String::new());
    let (mut quoted, mut was_quoted, mut chars) = (false, false, text.chars().peekable());
    let end_row = |row: &mut Vec<String>, field: &mut String, was_quoted: &mut bool, rows: &mut Vec<Vec<String>>, qe: &mut std::collections::HashSet<(usize, usize)>| {
        if *was_quoted && field.is_empty() {
            qe.insert((rows.len(), row.len()));
        }
        row.push(std::mem::take(field));
        let blank = row.len() == 1 && row[0].is_empty() && !*was_quoted;
        *was_quoted = false;
        let r = std::mem::take(row);
        if !blank {
            rows.push(r);
        }
    };
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            ('"', true) => quoted = false,
            ('"', false) if field.is_empty() => (quoted, was_quoted) = (true, true),
            (c, true) => field.push(c),
            (c, false) if c == delim => {
                if was_quoted && field.is_empty() {
                    quoted_empty.insert((rows.len(), row.len()));
                }
                was_quoted = false;
                row.push(std::mem::take(&mut field));
            }
            ('\r', false) if chars.peek() == Some(&'\n') => {}
            ('\n' | '\r', false) => end_row(&mut row, &mut field, &mut was_quoted, &mut rows, &mut quoted_empty),
            (c, false) => field.push(c),
        }
    }
    if quoted {
        return Err("unterminated quote in CSV".into());
    }
    if !field.is_empty() || !row.is_empty() || was_quoted {
        end_row(&mut row, &mut field, &mut was_quoted, &mut rows, &mut quoted_empty);
    }
    Ok((rows, quoted_empty))
}

/// Header names must match table columns (case-insensitively); returns the table's own spellings.
pub fn map_columns(header: &[String], table_cols: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = vec![];
    let mut unknown = vec![];
    for h in header {
        match table_cols.iter().find(|c| c.eq_ignore_ascii_case(h.trim())) {
            Some(c) if out.contains(c) => return Err(format!("column '{c}' appears twice in the CSV header")),
            Some(c) => out.push(c.clone()),
            None => unknown.push(h.clone()),
        }
    }
    if unknown.is_empty() { Ok(out) } else { Err(format!("CSV columns not in the table: {}", unknown.join(", "))) }
}

pub fn parse_for_table(text: &str, table_cols: &[String]) -> Result<Parsed, String> {
    let (mut rows, quoted) = parse_csv_cells(text)?;
    if rows.is_empty() {
        return Err("the file is empty".into());
    }
    let header = rows.remove(0);
    let columns = map_columns(&header, table_cols)?;
    if let Some(i) = rows.iter().position(|r| r.len() != columns.len()) {
        return Err(format!("row {} has {} fields, expected {}", i + 2, rows[i].len(), columns.len()));
    }
    // Row 0 was the header: shift the data rows' indexes down by one.
    let quoted_empty = quoted.into_iter().filter(|(r, _)| *r > 0).map(|(r, c)| (r - 1, c)).collect();
    Ok(Parsed { columns, rows, quoted_empty })
}

/// Empty fields become NULL, except `""` which is an empty string; everything else is a quoted literal
/// the database converts to the column type. `first` is the index of `rows[0]` in the whole file.
fn insert_batch(table: &TableRef, cols: &[String], rows: &[Vec<String>], first: usize, quoted_empty: &std::collections::HashSet<(usize, usize)>, d: Dialect) -> String {
    let names = cols.iter().map(|c| d.quote_ident(c)).collect::<Vec<_>>().join(", ");
    let values = rows
        .iter()
        .enumerate()
        .map(|(n, r)| {
            let cells = r.iter().enumerate().map(|(c, v)| if v.is_empty() && !quoted_empty.contains(&(first + n, c)) { "NULL".to_string() } else { d.quote_str(v) });
            format!("({})", cells.collect::<Vec<_>>().join(", "))
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("INSERT INTO {} ({names}) VALUES {values}", d.quote_table(table))
}

/// How an import protects itself: its own transaction, or a savepoint inside the one the user already
/// has open (so their earlier uncommitted work is neither committed nor rolled back by the import).
pub(super) struct Guard {
    /// None: there is no way, and trying one would already end the user's transaction (DuckDB).
    pub(super) begin: Option<&'static str>,
    pub(super) commit: Option<&'static str>,
    pub(super) rollback: &'static str,
}

pub(super) fn guard(in_user_tx: bool, d: Dialect) -> Guard {
    match (in_user_tx, d) {
        (false, Dialect::SqlServer) => Guard { begin: Some("BEGIN TRANSACTION"), commit: Some("COMMIT"), rollback: "ROLLBACK" },
        (false, _) => Guard { begin: Some("BEGIN"), commit: Some("COMMIT"), rollback: "ROLLBACK" },
        (true, Dialect::SqlServer) => Guard { begin: Some("SAVE TRANSACTION datrix_import"), commit: None, rollback: "ROLLBACK TRANSACTION datrix_import" },
        (true, Dialect::DuckDb) => Guard { begin: None, commit: None, rollback: "ROLLBACK" },
        (true, Dialect::Fetch) => Guard { begin: Some("SAVEPOINT datrix_import"), commit: None, rollback: "ROLLBACK TO SAVEPOINT datrix_import" },
        (true, _) => Guard { begin: Some("SAVEPOINT datrix_import"), commit: Some("RELEASE SAVEPOINT datrix_import"), rollback: "ROLLBACK TO SAVEPOINT datrix_import" },
    }
}

/// Can a failed insert into `table` be undone? BEGIN succeeds on every MySQL engine, but only
/// InnoDB/NDB tables actually roll back (MyISAM, MEMORY, ARCHIVE keep what was inserted).
pub(super) fn rolls_back(conn: &mut dyn Connection, table: &TableRef, d: Dialect) -> bool {
    if d != Dialect::MySql {
        return true;
    }
    let q = format!("SELECT ENGINE FROM information_schema.TABLES WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = {}", d.quote_str(&table.name));
    match conn.execute(&q, 1).ok().and_then(|rs| rs.rows.into_iter().next()).and_then(|r| r.into_iter().next()) {
        Some(datrix_core::Value::Text(engine)) => matches!(engine.to_ascii_uppercase().as_str(), "INNODB" | "NDB" | "NDBCLUSTER"),
        _ => true, // cannot tell: assume the common case
    }
}

/// Inserts everything inside one transaction when the driver supports it (a savepoint when the user
/// already has a transaction open); on any error that is rolled back. Returns the row count and whether
/// the import was all-or-nothing. When it is not, a failure says how many rows were kept.
pub fn run(conn: &mut dyn Connection, table: &TableRef, p: &Parsed, d: Dialect, in_user_tx: bool) -> Result<(usize, bool), String> {
    tracing::info!(%table, rows = p.rows.len(), in_user_tx, "csv import");
    let in_user_tx = in_user_tx || typed(conn, d);
    let g = guard(in_user_tx, d);
    let began = g.begin.is_some_and(|sql| conn.execute(sql, 1).is_ok());
    // Without a guard an error takes the user's whole transaction along, so what is inserted is never a part.
    let atomic = g.begin.is_none() || (began && rolls_back(conn, table, d));
    let mut done = 0;
    let result = (|| {
        let (mut start, mut bytes) = (0, 0);
        for i in 0..=p.rows.len() {
            let full = i == p.rows.len() || i - start >= BATCH_ROWS || bytes >= BATCH_BYTES;
            if full && i > start {
                let sql = insert_batch(table, &p.columns, &p.rows[start..i], start, &p.quoted_empty, d);
                conn.execute(&sql, 1).map_err(|e| format!("rows {}-{}: {e}", start + 2, i + 1))?;
                done = i;
                (start, bytes) = (i, 0);
            }
            if let Some(r) = p.rows.get(i) {
                bytes += r.iter().map(|v| v.len() + 4).sum::<usize>();
            }
        }
        Ok(p.rows.len())
    })();
    match result {
        Ok(n) => {
            if let (true, Some(end)) = (began, g.commit)
                && let Err(e) = conn.execute(end, 1)
            {
                // Oracle's and Db2's drivers stay in the transaction, unlike a server that ended it: then this fails.
                let _ = conn.execute(g.rollback, 1);
                return Err(format!("commit failed: {e}"));
            }
            Ok((n, atomic))
        }
        Err(e) => {
            if began && let Err(re) = conn.execute(g.rollback, 1) {
                return Err(format!("{e}. Rolling back also failed ({re}): the transaction may still be open and {done} rows may have been kept"));
            }
            if in_user_tx && broken(conn, d) && !began {
                return Err(format!("{e}{ALL_LOST}"));
            }
            Err(if atomic && began { e } else { format!("{e}. Nothing could be rolled back: rows inserted before the error were kept (at least {done} from earlier batches)") })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{delete_row, edit_cell::{self, EditCell}};
    use datrix_core::{ConnectionConfig, Driver, ResultSet, Value};

    fn cols(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn csv_edge_cases() {
        let t = "\u{feff}a,b\r\n1,\"x,\"\"y\"\"\nz\"\r\n\r\n,\"\"\r\n3,4";
        let r = parse_csv(t).unwrap();
        assert_eq!(r, vec![cols(&["a", "b"]), cols(&["1", "x,\"y\"\nz"]), cols(&["", ""]), cols(&["3", "4"])]);
        assert_eq!(parse_csv("a;b\n1;2\n").unwrap()[1], cols(&["1", "2"]));
        assert_eq!(parse_csv("a\tb\n1\t2").unwrap()[1], cols(&["1", "2"]));
        assert!(parse_csv("a,b\n\"oops").is_err());
    }

    #[test]
    fn header_mapping_and_ragged() {
        let tc = cols(&["Id", "name"]);
        assert_eq!(map_columns(&cols(&["NAME", "id"]), &tc).unwrap(), cols(&["name", "Id"]));
        assert!(map_columns(&cols(&["id", "bogus"]), &tc).unwrap_err().contains("bogus"));
        assert!(map_columns(&cols(&["id", "ID"]), &tc).is_err());
        assert!(parse_for_table("id,name\n1\n", &tc).unwrap_err().contains("row 2"));
    }

    fn roundtrip(c: &mut dyn Connection, table: &TableRef, bs: Dialect) {
        let tricky = "it's \"q\"\nline2, \\ back";
        let rs = ResultSet {
            columns: vec!["id".into(), "name".into()],
            rows: vec![vec![Value::Int(1), Value::Text(tricky.into())], vec![Value::Int(2), Value::Null]],
            ..Default::default()
        };
        let p = parse_for_table(&crate::queries::export_result::csv(&rs), &cols(&["id", "name"])).unwrap();
        assert_eq!(run(c, table, &p, bs, false).unwrap().0, 2);
        let got = c.execute(&format!("SELECT name FROM {table} ORDER BY id"), 10).unwrap();
        assert_eq!(got.rows[0][0], Value::Text(tricky.into()));
        assert_eq!(got.rows[1][0], Value::Null);
        // A failing batch rolls everything back.
        let bad = Parsed { columns: cols(&["id", "name"]), rows: vec![vec!["10".into(), "ok".into()], vec!["1".into(), "dup".into()]], quoted_empty: Default::default() };
        assert!(run(c, table, &bad, bs, false).is_err());
        assert_eq!(c.execute(&format!("SELECT * FROM {table}"), 10).unwrap().rows.len(), 2);
    }

    #[test]
    fn sqlite_roundtrip_and_rollback() {
        let cfg = ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
        let mut c = datrix_sqlite::SqliteDriver.connect(&cfg).unwrap();
        c.execute("CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT)", 1).unwrap();
        roundtrip(c.as_mut(), &"t".into(), Dialect::Ansi);
    }

    fn live_cfg(driver: &str, env: &str, user: &str) -> Option<ConnectionConfig> {
        let hp = std::env::var(env).ok()?;
        let (h, p) = hp.split_once(':')?;
        Some(ConnectionConfig {
            name: "t".into(),
            driver: driver.into(),
            options: [("host", h), ("port", p), ("database", "datrix"), ("user", user), ("password", "datrix"), ("tls", "off")]
                .into_iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
        })
    }

    /// Also exercises the edit/delete SQL builders against real servers.
    #[test]
    fn live_postgres_and_mysql() {
        if let Some(cfg) = live_cfg("postgres", "DATRIX_TEST_PG", "postgres") {
            let mut c = datrix_postgres::PostgresDriver.connect(&cfg).unwrap();
            c.execute("DROP TABLE IF EXISTS imp_t", 1).unwrap();
            c.execute("CREATE TABLE imp_t(id int primary key, name text)", 1).unwrap();
            roundtrip(c.as_mut(), &"imp_t".into(), Dialect::Ansi);
            let rs = c.execute("SELECT * FROM imp_t ORDER BY id", 10).unwrap();
            let e = EditCell { table: &"imp_t".into(), rows: &rs, pks: &["id"], row: 0, col: 1, new: Some("O'Neil \\ x") };
            edit_cell::execute(c.as_mut(), Dialect::Ansi, &e).unwrap();
            delete_row::execute(c.as_mut(), Dialect::Ansi, &"imp_t".into(), &rs, &["id"], 1).unwrap();
            let got = c.execute("SELECT name FROM imp_t", 10).unwrap();
            assert_eq!(got.rows, vec![vec![Value::Text("O'Neil \\ x".into())]]);
            c.execute("DROP TABLE imp_t", 1).unwrap();
        }
        if let Some(cfg) = live_cfg("mysql", "DATRIX_TEST_MYSQL", "root") {
            let mut c = datrix_mysql::MysqlDriver.connect(&cfg).unwrap();
            c.execute("DROP TABLE IF EXISTS imp_t", 1).unwrap();
            c.execute("CREATE TABLE imp_t(id int primary key, name text) ENGINE=InnoDB", 1).unwrap();
            roundtrip(c.as_mut(), &"imp_t".into(), Dialect::MySql);
            let rs = c.execute("SELECT * FROM imp_t ORDER BY id", 10).unwrap();
            let e = EditCell { table: &"imp_t".into(), rows: &rs, pks: &["id"], row: 0, col: 1, new: Some("O'Neil \\ x") };
            edit_cell::execute(c.as_mut(), Dialect::MySql, &e).unwrap();
            let got = c.execute("SELECT name FROM imp_t WHERE id = 1", 10).unwrap();
            assert_eq!(got.rows, vec![vec![Value::Text("O'Neil \\ x".into())]]);
            c.execute("DROP TABLE imp_t", 1).unwrap();
        }
    }

    fn mem() -> Box<dyn Connection> {
        let cfg = ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
        datrix_sqlite::SqliteDriver.connect(&cfg).unwrap()
    }

    #[test]
    fn quoted_empty_is_an_empty_string_unquoted_is_null() {
        let mut c = mem();
        c.execute("CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT NOT NULL, b TEXT)", 1).unwrap();
        let p = parse_for_table("id,a,b\n1,\"\",\n2,x,\"\"\n", &cols(&["id", "a", "b"])).unwrap();
        assert_eq!(run(c.as_mut(), &"t".into(), &p, Dialect::Ansi, false).unwrap(), (2, true));
        let rs = c.execute("SELECT a, b FROM t ORDER BY id", 10).unwrap();
        assert_eq!(rs.rows[0], vec![Value::Text(String::new()), Value::Null]);
        assert_eq!(rs.rows[1], vec![Value::Text("x".into()), Value::Text(String::new())]);
    }

    #[test]
    fn export_then_import_keeps_null_and_empty_apart() {
        let rs = ResultSet { columns: vec!["id".into(), "b".into()], rows: vec![vec![Value::Int(1), Value::Null], vec![Value::Int(2), Value::Text(String::new())]], ..Default::default() };
        let p = parse_for_table(&crate::queries::export_result::csv(&rs), &cols(&["id", "b"])).unwrap();
        let mut c = mem();
        c.execute("CREATE TABLE t(id INTEGER PRIMARY KEY, b TEXT)", 1).unwrap();
        run(c.as_mut(), &"t".into(), &p, Dialect::Ansi, false).unwrap();
        let got = c.execute("SELECT b FROM t ORDER BY id", 10).unwrap();
        assert_eq!((&got.rows[0][0], &got.rows[1][0]), (&Value::Null, &Value::Text(String::new())));
    }

    #[test]
    fn import_inside_a_user_transaction_keeps_their_work() {
        let mut c = mem();
        c.execute("CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT)", 1).unwrap();
        c.execute("BEGIN", 1).unwrap();
        c.execute("INSERT INTO t VALUES (100, 'mine')", 1).unwrap();
        let ok = Parsed { columns: cols(&["id", "name"]), rows: vec![vec!["1".into(), "a".into()]], quoted_empty: Default::default() };
        assert_eq!(run(c.as_mut(), &"t".into(), &ok, Dialect::Ansi, true).unwrap(), (1, true));
        // A failing import rolls back only itself.
        let bad = Parsed { columns: cols(&["id", "name"]), rows: vec![vec!["2".into(), "b".into()], vec!["1".into(), "dup".into()]], quoted_empty: Default::default() };
        assert!(run(c.as_mut(), &"t".into(), &bad, Dialect::Ansi, true).is_err());
        assert_eq!(c.execute("SELECT count(*) FROM t", 1).unwrap().rows[0][0], Value::Int(2), "user row and first import survive");
        // The user's transaction is still open: rolling it back removes everything, committing was never done for them.
        c.execute("ROLLBACK", 1).unwrap();
        assert_eq!(c.execute("SELECT count(*) FROM t", 1).unwrap().rows[0][0], Value::Int(0));
    }

    /// The Oracle and Db2 drivers go on with the transaction then: later edits would never be saved.
    #[test]
    fn a_failed_commit_ends_the_transaction() {
        let mut c = mem();
        c.execute("CREATE TABLE p(id INTEGER PRIMARY KEY)", 1).unwrap();
        c.execute("CREATE TABLE t(id INTEGER REFERENCES p DEFERRABLE INITIALLY DEFERRED)", 1).unwrap();
        c.execute("PRAGMA foreign_keys = ON", 1).unwrap();
        let bad = Parsed { columns: cols(&["id"]), rows: vec![vec!["1".into()]], quoted_empty: Default::default() };
        let e = run(c.as_mut(), &"t".into(), &bad, Dialect::Ansi, false).unwrap_err();
        assert!(e.contains("commit failed"), "{e}");
        assert_eq!(c.execute("SELECT count(*) FROM t", 1).unwrap().rows[0][0], Value::Int(0));
        c.execute("BEGIN", 1).expect("no transaction is open");
    }

    /// A failed import must say plainly when rows were kept (MyISAM cannot roll back).
    #[test]
    fn live_myisam_reports_kept_rows() {
        let Some(cfg) = live_cfg("mysql", "DATRIX_TEST_MYSQL", "root") else { return };
        let mut c = datrix_mysql::MysqlDriver.connect(&cfg).unwrap();
        c.execute("DROP TABLE IF EXISTS imp_my", 1).unwrap();
        c.execute("CREATE TABLE imp_my(id int primary key, name text) ENGINE=MyISAM", 1).unwrap();
        let bad = Parsed { columns: cols(&["id", "name"]), rows: vec![vec!["1".into(), "a".into()], vec!["1".into(), "dup".into()]], quoted_empty: Default::default() };
        let e = run(c.as_mut(), &"imp_my".into(), &bad, Dialect::MySql, false).unwrap_err();
        assert!(e.contains("rolled back") && e.contains("kept"), "{e}");
        assert_eq!(c.execute("SELECT count(*) FROM imp_my", 1).unwrap().rows[0][0], Value::Int(1), "MyISAM kept the first row");
        c.execute("DROP TABLE imp_my", 1).unwrap();
    }
}
