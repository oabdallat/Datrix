//! The statements behind a table tab: its rows (a page at a time), its row count and its full export.

use crate::Result;
use datrix_core::{ColumnInfo, Connection, Dialect, ResultSet, TableRef, Value};

/// Rows a table tab reads at a time; scrolling near the end reads the next ones.
pub const PAGE_ROWS: usize = 200;

/// `FROM table [WHERE filter]`. The filter is raw SQL (the same trust as the editor), with or without `WHERE`.
fn from(table: &TableRef, d: Dialect, filter: &str) -> String {
    let f = filter.trim().trim_end_matches(';').trim();
    let f = f.strip_prefix("where ").or_else(|| f.strip_prefix("WHERE ")).unwrap_or(f);
    // A comment at the end of the filter must not swallow the ORDER BY and LIMIT that follow.
    let end = if f.contains("--") || f.contains('#') { "\n" } else { "" };
    let w = if f.is_empty() { String::new() } else { format!(" WHERE {f}{end}") };
    format!("FROM {}{w}", d.quote_table(table))
}

/// ` ORDER BY a, b DESC` for (column, descending) pairs, or nothing.
fn order_by(order: &[(String, bool)], d: Dialect) -> String {
    let cols: Vec<String> = order.iter().map(|(c, desc)| format!("{}{}", d.quote_ident(c), if *desc { " DESC" } else { "" })).collect();
    if cols.is_empty() { String::new() } else { format!(" ORDER BY {}", cols.join(", ")) }
}

/// The column that identifies a row and is cheap to sort by, or `None` when there is no such single column.
/// Drivers do not report the order of a composite key's columns, and sorting by them in another order than the
/// index has would sort the whole table for every page.
pub fn unique_key(cols: &[ColumnInfo], d: Dialect) -> Option<String> {
    if d == Dialect::ClickHouse {
        return None; // its primary key is a sort key: rows may share it
    }
    let mut key = cols.iter().filter(|c| c.primary_key);
    key.next().filter(|_| key.next().is_none()).map(|c| c.name.clone())
}

/// The user's sort, then the key: rows that tie in the sort keep their place between pages.
pub fn stable_order(user: Option<&(String, bool)>, key: Option<&str>) -> Vec<(String, bool)> {
    let rest = key.filter(|k| user.is_none_or(|(u, _)| u != k)).map(|k| (k.to_string(), false));
    user.cloned().into_iter().chain(rest).collect()
}

/// Rows `offset..offset + n` of a table view, in the dialect's syntax. Only an order that ends in a unique key
/// (see [`stable_order`]) makes separately read pages fit together.
pub fn sql_page(table: &TableRef, d: Dialect, filter: &str, order: &[(String, bool)], offset: usize, n: usize) -> String {
    let (f, o) = (from(table, d, filter), order_by(order, d));
    if offset == 0 {
        return d.limited(&format!("{f}{o}"), n);
    }
    match d {
        // SQL Server needs an ORDER BY to page at all.
        Dialect::SqlServer if o.is_empty() => format!("SELECT * {f} ORDER BY (SELECT NULL) OFFSET {offset} ROWS FETCH NEXT {n} ROWS ONLY"),
        Dialect::SqlServer | Dialect::Fetch => format!("SELECT * {f}{o} OFFSET {offset} ROWS FETCH NEXT {n} ROWS ONLY"),
        _ => format!("SELECT * {f}{o} LIMIT {n} OFFSET {offset}"),
    }
}

/// Every row the table view's filter and sort select, without a limit (for "export all rows").
pub fn sql_all(table: &TableRef, d: Dialect, filter: &str, order: &[(String, bool)]) -> String {
    format!("SELECT * {}{}", from(table, d, filter), order_by(order, d))
}

/// `SELECT COUNT(*)` of the rows a table view shows (same filter, no limit).
pub fn count_sql(table: &TableRef, d: Dialect, filter: &str) -> String {
    format!("SELECT COUNT(*) {}", from(table, d, filter))
}

/// How many rows the table view's filter selects.
pub fn count(conn: &mut dyn Connection, table: &TableRef, d: Dialect, filter: &str) -> Result<u64> {
    let rs = conn.execute(&count_sql(table, d, filter), 1)?;
    match rs.rows.first().and_then(|r| r.first()) {
        Some(Value::Int(n)) => Ok(*n as u64),
        Some(Value::Float(x)) => Ok(*x as u64),
        Some(Value::Text(s)) => s.trim().parse().map_err(|_| format!("unexpected count: {s}").into()),
        _ => Err("the database returned no count".into()),
    }
}

/// Every row the filter and sort select, up to `limit` (`truncated` says when it stopped there).
pub fn read_all(conn: &mut dyn Connection, table: &TableRef, d: Dialect, filter: &str, order: &[(String, bool)], limit: usize) -> Result<ResultSet> {
    Ok(conn.execute(&sql_all(table, d, filter, order), limit)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use datrix_core::{ConnectionConfig, Driver, Value};

    fn by(cols: &[(&str, bool)]) -> Vec<(String, bool)> {
        cols.iter().map(|(c, d)| (c.to_string(), *d)).collect()
    }

    #[test]
    fn pages_use_each_dialects_syntax() {
        let a = Dialect::for_driver("sqlite");
        assert_eq!(sql_page(&"t".into(), a, "x > 1", &by(&[("n", true), ("id", false)]), 400, 200), "SELECT * FROM \"t\" WHERE x > 1 ORDER BY \"n\" DESC, \"id\" LIMIT 200 OFFSET 400");
        assert_eq!(sql_page(&"t".into(), Dialect::SqlServer, "", &[], 5, 10), "SELECT * FROM \"t\" ORDER BY (SELECT NULL) OFFSET 5 ROWS FETCH NEXT 10 ROWS ONLY");
        assert_eq!(sql_page(&"t".into(), Dialect::Fetch, "", &by(&[("a", false)]), 5, 10), "SELECT * FROM \"t\" ORDER BY \"a\" OFFSET 5 ROWS FETCH NEXT 10 ROWS ONLY");
    }

    #[test]
    fn the_first_page_is_a_plain_limited_select() {
        let d = Dialect::for_driver("sqlite");
        assert_eq!(sql_page(&"t".into(), d, "  ", &[], 0, 200), "SELECT * FROM \"t\" LIMIT 200;");
        assert_eq!(sql_page(&"t".into(), d, "WHERE a > 1;", &by(&[("a b", true)]), 0, 200), "SELECT * FROM \"t\" WHERE a > 1 ORDER BY \"a b\" DESC LIMIT 200;");
        assert_eq!(sql_page(&"t".into(), Dialect::SqlServer, "a > 1", &by(&[("a", false)]), 0, 200), "SELECT TOP 200 * FROM \"t\" WHERE a > 1 ORDER BY \"a\"");
        assert!(sql_page(&"s.t".into(), Dialect::Fetch, "", &[], 0, 200).ends_with("FETCH FIRST 200 ROWS ONLY"));
    }

    #[test]
    fn export_all_has_no_limit() {
        let d = Dialect::for_driver("sqlite");
        assert_eq!(sql_all(&"t".into(), d, "WHERE a = 1", &by(&[("b", false)])), "SELECT * FROM \"t\" WHERE a = 1 ORDER BY \"b\"");
    }

    #[test]
    fn count_uses_the_same_filter() {
        let d = Dialect::for_driver("sqlite");
        assert_eq!(count_sql(&"s.t".into(), d, ""), "SELECT COUNT(*) FROM \"s\".\"t\"");
        assert_eq!(count_sql(&"t".into(), d, "WHERE a > 1;"), "SELECT COUNT(*) FROM \"t\" WHERE a > 1");
    }

    #[test]
    fn the_key_completes_the_users_sort_without_repeating_a_column() {
        let key = Some("a");
        assert_eq!(stable_order(None, key), by(&[("a", false)]));
        assert_eq!(stable_order(Some(&("b".into(), true)), key), by(&[("b", true), ("a", false)]));
        assert_eq!(stable_order(Some(&("a".into(), true)), key), by(&[("a", true)])); // SQL Server rejects a repeated column
        assert_eq!(stable_order(Some(&("x".into(), false)), None), by(&[("x", false)]));
        let col = |n: &str| ColumnInfo { name: n.into(), data_type: "int".into(), nullable: false, primary_key: true };
        assert_eq!(unique_key(&[col("a")], Dialect::Ansi).as_deref(), Some("a"));
        assert_eq!(unique_key(&[col("a")], Dialect::ClickHouse), None);
        assert_eq!(unique_key(&[col("a"), col("b")], Dialect::Ansi), None);
    }

    #[test]
    fn a_comment_in_the_filter_does_not_swallow_the_paging() {
        let q = sql_page(&"t".into(), Dialect::Ansi, "a > 1 -- recent", &by(&[("a", false)]), 200, 200);
        assert_eq!(q, "SELECT * FROM \"t\" WHERE a > 1 -- recent\n ORDER BY \"a\" LIMIT 200 OFFSET 200");
    }

    /// Reads `t` (500 rows, a sort column full of ties) page by page: every row once.
    fn pages_cover_every_row(c: &mut dyn datrix_core::Connection, table: &TableRef, d: Dialect) {
        let key = unique_key(&c.columns(table).unwrap(), d);
        assert_eq!(key.as_deref(), Some("b"));
        for user in [None, Some(("grp".to_string(), true)), Some(("b".to_string(), true))] {
            let order = stable_order(user.as_ref(), key.as_deref());
            let mut seen = std::collections::HashSet::new();
            for offset in [0, 200, 400] {
                let rs = c.execute(&sql_page(table, d, "", &order, offset, PAGE_ROWS), 1000).unwrap();
                assert_eq!(rs.rows.len(), PAGE_ROWS.min(500 - offset));
                seen.extend(rs.rows.iter().map(|r| format!("{}/{}", r[0], r[1])));
            }
            assert_eq!(seen.len(), 500, "{user:?}");
        }
    }

    fn fill(c: &mut dyn datrix_core::Connection, table: &TableRef) {
        c.execute(&format!("CREATE TABLE {table}(a INT, b INT, grp INT, PRIMARY KEY(b))"), 1).unwrap();
        let rows: Vec<String> = (0..500).map(|i| format!("({}, {}, {})", i % 5, i, i % 3)).collect();
        c.execute(&format!("INSERT INTO {table} VALUES {}", rows.join(",")), 1).unwrap();
    }

    #[test]
    fn sqlite_pages_fit_together() {
        let mut c = datrix_sqlite::SqliteDriver.connect(&ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() }).unwrap();
        fill(c.as_mut(), &"t".into());
        pages_cover_every_row(c.as_mut(), &"t".into(), Dialect::Ansi);
        assert!(matches!(c.execute(&count_sql(&"t".into(), Dialect::Ansi, "grp = 0"), 1).unwrap().rows[0][0], Value::Int(167)));
    }

    #[test]
    fn live_postgres_and_mysql_pages_fit_together() {
        let cfg = |env: &str, user: &str| {
            let hp = std::env::var(env).ok()?;
            let (h, p) = hp.split_once(':')?;
            let options = [("host", h), ("port", p), ("database", "datrix"), ("user", user), ("password", "datrix"), ("tls", "off")];
            Some(ConnectionConfig { name: "t".into(), driver: String::new(), options: options.into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() })
        };
        let pg = cfg("DATRIX_TEST_PG", "postgres").map(|c| (datrix_postgres::PostgresDriver.connect(&c).unwrap(), Dialect::Postgres));
        let my = cfg("DATRIX_TEST_MYSQL", "root").map(|c| (datrix_mysql::MysqlDriver.connect(&c).unwrap(), Dialect::MySql));
        for (mut c, d) in pg.into_iter().chain(my) {
            c.execute("DROP TABLE IF EXISTS t_lazy_pages", 1).unwrap();
            fill(c.as_mut(), &"t_lazy_pages".into());
            pages_cover_every_row(c.as_mut(), &"t_lazy_pages".into(), d);
            c.execute("DROP TABLE t_lazy_pages", 1).unwrap();
        }
    }

    #[test]
    fn count_and_read_all_use_the_filter() {
        let cfg = ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
        let mut c = datrix_sqlite::SqliteDriver.connect(&cfg).unwrap();
        c.execute("CREATE TABLE t(id INTEGER PRIMARY KEY)", 1).unwrap();
        c.execute("INSERT INTO t VALUES (1),(2),(3)", 1).unwrap();
        assert_eq!(count(c.as_mut(), &"t".into(), Dialect::Ansi, "id > 1").unwrap(), 2);
        let rs = read_all(c.as_mut(), &"t".into(), Dialect::Ansi, "", &[("id".into(), true)], 2).unwrap();
        assert_eq!(rs.rows[0][0], Value::Int(3), "sorted descending");
        assert!(rs.truncated, "stopped at the limit");
    }
}
