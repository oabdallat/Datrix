//! "Fetch more": the next page of an earlier SELECT.
//!
//! Connections are shared (schema browsing, edits), so a worker can't keep a cursor open between
//! pages. Instead the original query is wrapped and re-run with an offset. Only a single plain
//! SELECT / WITH statement qualifies; anything else (DML, multi-statement scripts, SHOW, ...) has no
//! safe way to be paged and returns `None`.

use datrix_core::Dialect;

/// Whether `original` can be paged at all.
pub fn pageable(original: &str) -> bool {
    body_of(original).is_some()
}

fn body_of(original: &str) -> Option<&str> {
    let body = original.trim().trim_end_matches(|c: char| c == ';' || c.is_whitespace());
    let first = body.split_whitespace().next()?.to_ascii_lowercase();
    if !matches!(first.as_str(), "select" | "with") || body.contains(';') || body.contains("--") || body.contains("/*") {
        return None; // `;` or comments could swallow the closing parenthesis or hide a second statement
    }
    Some(body)
}

/// The query wrapped as `SELECT * FROM (<sql>) ...` for rows `offset..offset + page` in the dialect's
/// paging syntax, or `None` if not pageable. Without an `ORDER BY` in the query the database may
/// return rows in a different order on each run, so pages are only guaranteed contiguous for ordered queries.
pub fn sql(original: &str, offset: usize, page: usize, d: Dialect) -> Option<String> {
    Some(d.page(body_of(original)?, offset, page))
}

#[cfg(test)]
mod tests {
    use super::*;
    use datrix_core::{ConnectionConfig, Driver, Value};
    const D: Dialect = Dialect::Ansi;

    #[test]
    fn only_plain_selects_are_pageable() {
        assert!(sql("SELECT 1;  ", 0, 10, D).unwrap().starts_with("SELECT * FROM (SELECT 1) AS datrix_page LIMIT 10 OFFSET 0"));
        assert!(sql("with a as (select 1) select * from a", 5, 10, D).is_some());
        for bad in ["DELETE FROM t", "SELECT 1; DROP TABLE t", "SELECT 1 -- x", "SELECT /* x */ 1", "", "SHOW TABLES"] {
            assert!(sql(bad, 0, 10, D).is_none(), "{bad}");
        }
    }

    #[test]
    fn pages_are_contiguous_and_end_empty() {
        let cfg = ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
        let mut c = datrix_sqlite::SqliteDriver.connect(&cfg).unwrap();
        c.execute("CREATE TABLE t(id INTEGER PRIMARY KEY)", 1).unwrap();
        for i in 1..=25 {
            c.execute(&format!("INSERT INTO t VALUES ({i})"), 1).unwrap();
        }
        let q = "SELECT id FROM t ORDER BY id";
        let mut all = vec![];
        for offset in [0, 10, 20, 30] {
            let rs = c.execute(&sql(q, offset, 10, D).unwrap(), 100).unwrap();
            all.extend(rs.rows.into_iter().map(|r| match r[0] {
                Value::Int(i) => i,
                _ => -1,
            }));
        }
        assert_eq!(all, (1..=25).collect::<Vec<_>>());
    }

    /// The wrapper must be valid on every dialect, including a CTE inside the derived table.
    #[test]
    fn live_postgres_and_mysql_pages() {
        let q = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 25) SELECT i FROM n ORDER BY i";
        let cfg = |driver: &str, env: &str, user: &str| {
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
        };
        let mut conns: Vec<Box<dyn datrix_core::Connection>> = vec![];
        if let Some(c) = cfg("postgres", "DATRIX_TEST_PG", "postgres") {
            conns.push(datrix_postgres::PostgresDriver.connect(&c).unwrap());
        }
        if let Some(c) = cfg("mysql", "DATRIX_TEST_MYSQL", "root") {
            conns.push(datrix_mysql::MysqlDriver.connect(&c).unwrap());
        }
        // MySQL 5.7 has no CTEs at all, so there the same 25 rows come from a plain derived table.
        let no_cte = "SELECT a.i + 5 * b.i + 1 AS i FROM (SELECT 0 AS i UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4) a, \
                      (SELECT 0 AS i UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4) b ORDER BY i";
        for mut c in conns {
            let old_mysql = matches!(c.execute("SELECT VERSION()", 1).ok().and_then(|r| r.rows.first().and_then(|r| r.first().cloned())), Some(datrix_core::Value::Text(v)) if v.starts_with("5."));
            let q = if old_mysql { no_cte } else { q };
            let mut n = 0;
            for offset in [0, 10, 20] {
                n += c.execute(&sql(q, offset, 10, D).unwrap(), 100).unwrap().rows.len();
            }
            assert_eq!(n, 25);
        }
    }
}
