//! CSV import into an existing table: parse, map headers to columns, insert in batches.

use datrix_core::{Connection, Dialect};

pub const MAX_FILE: u64 = 128 * 1024 * 1024;
const BATCH_ROWS: usize = 500;
const BATCH_BYTES: usize = 200 * 1024; // stays far below SQLite's 1 MB statement limit

#[derive(Debug)]
pub struct Parsed {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

/// RFC 4180 with delimiter sniffing (`,` `;` or tab, from the header line). Quoted fields may hold
/// delimiters, quotes (`""`) and newlines. Ragged rows are errors; blank lines are skipped.
pub fn parse_csv(text: &str) -> Result<Vec<Vec<String>>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let header = text.lines().next().unwrap_or("");
    let delim = [',', ';', '\t'].into_iter().max_by_key(|d| header.matches(*d).count()).unwrap_or(',');
    let (mut rows, mut row, mut field) = (vec![], vec![], String::new());
    let (mut quoted, mut was_quoted, mut chars) = (false, false, text.chars().peekable());
    let end_row = |row: &mut Vec<String>, field: &mut String, was_quoted: &mut bool, rows: &mut Vec<Vec<String>>| {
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
            (c, false) if c == delim => row.push(std::mem::take(&mut field)),
            ('\r', false) if chars.peek() == Some(&'\n') => {}
            ('\n' | '\r', false) => end_row(&mut row, &mut field, &mut was_quoted, &mut rows),
            (c, false) => field.push(c),
        }
    }
    if quoted {
        return Err("unterminated quote in CSV".into());
    }
    if !field.is_empty() || !row.is_empty() || was_quoted {
        end_row(&mut row, &mut field, &mut was_quoted, &mut rows);
    }
    Ok(rows)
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
    let mut rows = parse_csv(text)?;
    if rows.is_empty() {
        return Err("the file is empty".into());
    }
    let header = rows.remove(0);
    let columns = map_columns(&header, table_cols)?;
    if let Some(i) = rows.iter().position(|r| r.len() != columns.len()) {
        return Err(format!("row {} has {} fields, expected {}", i + 2, rows[i].len(), columns.len()));
    }
    Ok(Parsed { columns, rows })
}

/// Empty fields become NULL; everything else is a quoted literal the database converts to the column type.
fn insert_batch(table: &str, cols: &[String], rows: &[Vec<String>], d: Dialect) -> String {
    let names = cols.iter().map(|c| d.quote_ident(c)).collect::<Vec<_>>().join(", ");
    let values = rows
        .iter()
        .map(|r| format!("({})", r.iter().map(|v| if v.is_empty() { "NULL".to_string() } else { d.quote_str(v) }).collect::<Vec<_>>().join(", ")))
        .collect::<Vec<_>>()
        .join(", ");
    format!("INSERT INTO {} ({names}) VALUES {values}", d.quote_table(table))
}

/// Inserts everything inside one transaction when the driver supports it; on any error the
/// transaction is rolled back. Returns the row count. `atomic` is false if BEGIN was refused.
pub fn run(conn: &mut dyn Connection, table: &str, p: &Parsed, d: Dialect) -> Result<(usize, bool), String> {
    tracing::info!(table, rows = p.rows.len(), "csv import");
    let atomic = conn.execute("BEGIN", 1).is_ok();
    let result = (|| {
        let (mut start, mut bytes) = (0, 0);
        for i in 0..=p.rows.len() {
            let full = i == p.rows.len() || i - start >= BATCH_ROWS || bytes >= BATCH_BYTES;
            if full && i > start {
                let sql = insert_batch(table, &p.columns, &p.rows[start..i], d);
                conn.execute(&sql, 1).map_err(|e| format!("rows {}-{}: {e}", start + 2, i + 1))?;
                (start, bytes) = (i, 0);
            }
            if let Some(r) = p.rows.get(i) {
                bytes += r.iter().map(|v| v.len() + 4).sum::<usize>();
            }
        }
        Ok(p.rows.len())
    })();
    if atomic {
        let end = if result.is_ok() { "COMMIT" } else { "ROLLBACK" };
        if let Err(e) = conn.execute(end, 1)
            && result.is_ok() {
                return Err(format!("commit failed: {e}"));
            }
    }
    result.map(|n| (n, atomic))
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

    fn roundtrip(c: &mut dyn Connection, table: &str, bs: Dialect) {
        let tricky = "it's \"q\"\nline2, \\ back";
        let rs = ResultSet {
            columns: vec!["id".into(), "name".into()],
            rows: vec![vec![Value::Int(1), Value::Text(tricky.into())], vec![Value::Int(2), Value::Null]],
            ..Default::default()
        };
        let p = parse_for_table(&crate::queries::export_result::csv(&rs), &cols(&["id", "name"])).unwrap();
        assert_eq!(run(c, table, &p, bs).unwrap().0, 2);
        let got = c.execute(&format!("SELECT name FROM {table} ORDER BY id"), 10).unwrap();
        assert_eq!(got.rows[0][0], Value::Text(tricky.into()));
        assert_eq!(got.rows[1][0], Value::Null);
        // A failing batch rolls everything back.
        let bad = Parsed { columns: cols(&["id", "name"]), rows: vec![vec!["10".into(), "ok".into()], vec!["1".into(), "dup".into()]] };
        assert!(run(c, table, &bad, bs).is_err());
        assert_eq!(c.execute(&format!("SELECT * FROM {table}"), 10).unwrap().rows.len(), 2);
    }

    #[test]
    fn sqlite_roundtrip_and_rollback() {
        let cfg = ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: Default::default() };
        let mut c = datrix_sqlite::SqliteDriver.connect(&cfg).unwrap();
        c.execute("CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT)", 1).unwrap();
        roundtrip(c.as_mut(), "t", Dialect::Ansi);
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
            roundtrip(c.as_mut(), "imp_t", Dialect::Ansi);
            let rs = c.execute("SELECT * FROM imp_t ORDER BY id", 10).unwrap();
            let e = EditCell { table: "imp_t", rows: &rs, pks: &["id"], row: 0, col: 1, new: Some("O'Neil \\ x") };
            edit_cell::execute(c.as_mut(), Dialect::Ansi, &e).unwrap();
            delete_row::execute(c.as_mut(), Dialect::Ansi, "imp_t", &rs, &["id"], 1).unwrap();
            let got = c.execute("SELECT name FROM imp_t", 10).unwrap();
            assert_eq!(got.rows, vec![vec![Value::Text("O'Neil \\ x".into())]]);
            c.execute("DROP TABLE imp_t", 1).unwrap();
        }
        if let Some(cfg) = live_cfg("mysql", "DATRIX_TEST_MYSQL", "root") {
            let mut c = datrix_mysql::MysqlDriver.connect(&cfg).unwrap();
            c.execute("DROP TABLE IF EXISTS imp_t", 1).unwrap();
            c.execute("CREATE TABLE imp_t(id int primary key, name text) ENGINE=InnoDB", 1).unwrap();
            roundtrip(c.as_mut(), "imp_t", Dialect::MySql);
            let rs = c.execute("SELECT * FROM imp_t ORDER BY id", 10).unwrap();
            let e = EditCell { table: "imp_t", rows: &rs, pks: &["id"], row: 0, col: 1, new: Some("O'Neil \\ x") };
            edit_cell::execute(c.as_mut(), Dialect::MySql, &e).unwrap();
            let got = c.execute("SELECT name FROM imp_t WHERE id = 1", 10).unwrap();
            assert_eq!(got.rows, vec![vec![Value::Text("O'Neil \\ x".into())]]);
            c.execute("DROP TABLE imp_t", 1).unwrap();
        }
    }
}
