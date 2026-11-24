//! The statement behind opening a table from the schema tree.

use datrix_core::Dialect;

pub const PREVIEW_ROWS: usize = 1000;

pub fn sql(table: &str, d: Dialect) -> String {
    d.limited(&format!("FROM {}", d.quote_table(table)), PREVIEW_ROWS)
}

/// Like [`sql`], with the user's `WHERE` condition (raw SQL, the same trust as the editor) and an optional
/// `ORDER BY column [DESC]`. Without either it gives the plain preview.
pub fn sql_filtered(table: &str, d: Dialect, filter: &str, order: Option<(&str, bool)>) -> String {
    let f = filter.trim().trim_end_matches(';').trim();
    let f = f.strip_prefix("where ").or_else(|| f.strip_prefix("WHERE ")).unwrap_or(f);
    let mut q = format!("FROM {}", d.quote_table(table));
    if !f.is_empty() {
        q.push_str(&format!(" WHERE {f}"));
    }
    if let Some((c, desc)) = order {
        q.push_str(&format!(" ORDER BY {}{}", d.quote_ident(c), if desc { " DESC" } else { "" }));
    }
    d.limited(&q, PREVIEW_ROWS)
}

/// One page of a table view: rows `offset..offset + n` with the same optional `WHERE` and `ORDER BY` as
/// [`sql_filtered`], in the dialect's paging syntax. SQL Server needs an `ORDER BY` to page at all.
pub fn sql_page(table: &str, d: Dialect, filter: &str, order: Option<(&str, bool)>, offset: usize, n: usize) -> String {
    let f = filter.trim().trim_end_matches(';').trim();
    let f = f.strip_prefix("where ").or_else(|| f.strip_prefix("WHERE ")).unwrap_or(f);
    let mut q = format!("SELECT * FROM {}", d.quote_table(table));
    if !f.is_empty() {
        q.push_str(&format!(" WHERE {f}"));
    }
    let ord = order.map(|(c, desc)| format!(" ORDER BY {}{}", d.quote_ident(c), if desc { " DESC" } else { "" }));
    match d {
        Dialect::SqlServer => format!("{q}{} OFFSET {offset} ROWS FETCH NEXT {n} ROWS ONLY", ord.unwrap_or_else(|| " ORDER BY (SELECT NULL)".into())),
        Dialect::Fetch => format!("{q}{} OFFSET {offset} ROWS FETCH NEXT {n} ROWS ONLY", ord.unwrap_or_default()),
        _ => format!("{q}{} LIMIT {n} OFFSET {offset}", ord.unwrap_or_default()),
    }
}

/// Every row the table view's filter and sort select, without a limit (for "export all rows").
pub fn sql_all(table: &str, d: Dialect, filter: &str, order: Option<(&str, bool)>) -> String {
    let f = filter.trim().trim_end_matches(';').trim();
    let f = f.strip_prefix("where ").or_else(|| f.strip_prefix("WHERE ")).unwrap_or(f);
    let mut q = format!("SELECT * FROM {}", d.quote_table(table));
    if !f.is_empty() {
        q.push_str(&format!(" WHERE {f}"));
    }
    if let Some((c, desc)) = order {
        q.push_str(&format!(" ORDER BY {}{}", d.quote_ident(c), if desc { " DESC" } else { "" }));
    }
    q
}

/// `SELECT COUNT(*)` of the rows a table view shows (same optional `WHERE` as [`sql_filtered`], no limit).
pub fn count_sql(table: &str, d: Dialect, filter: &str) -> String {
    let f = filter.trim().trim_end_matches(';').trim();
    let f = f.strip_prefix("where ").or_else(|| f.strip_prefix("WHERE ")).unwrap_or(f);
    let w = if f.is_empty() { String::new() } else { format!(" WHERE {f}") };
    format!("SELECT COUNT(*) FROM {}{w}", d.quote_table(table))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_use_each_dialects_syntax() {
        let a = Dialect::for_driver("sqlite");
        assert_eq!(sql_page("t", a, "x > 1", Some(("id", true)), 2000, 1000), "SELECT * FROM \"t\" WHERE x > 1 ORDER BY \"id\" DESC LIMIT 1000 OFFSET 2000");
        assert_eq!(sql_page("t", Dialect::SqlServer, "", None, 0, 10), "SELECT * FROM \"t\" ORDER BY (SELECT NULL) OFFSET 0 ROWS FETCH NEXT 10 ROWS ONLY");
        assert_eq!(sql_page("t", Dialect::Fetch, "", Some(("a", false)), 5, 10), "SELECT * FROM \"t\" ORDER BY \"a\" OFFSET 5 ROWS FETCH NEXT 10 ROWS ONLY");
    }

    #[test]
    fn export_all_has_no_limit() {
        let d = Dialect::for_driver("sqlite");
        assert_eq!(sql_all("t", d, "WHERE a = 1", Some(("b", false))), "SELECT * FROM \"t\" WHERE a = 1 ORDER BY \"b\"");
    }

    #[test]
    fn count_uses_the_same_filter() {
        let d = Dialect::for_driver("sqlite");
        assert_eq!(count_sql("s.t", d, ""), "SELECT COUNT(*) FROM \"s\".\"t\"");
        assert_eq!(count_sql("t", d, "WHERE a > 1;"), "SELECT COUNT(*) FROM \"t\" WHERE a > 1");
    }

    #[test]
    fn filter_is_optional_and_keeps_the_limit() {
        let d = Dialect::for_driver("sqlite");
        assert_eq!(sql_filtered("t", d, "  ", None), sql("t", d));
        assert!(sql_filtered("t", d, "WHERE a > 1;", None).contains("WHERE a > 1 LIMIT"));
        assert!(sql_filtered("t", d, "a > 1", None).ends_with("LIMIT 1000;"));
        assert!(sql_filtered("t", d, "", Some(("a b", true))).contains("ORDER BY \"a b\" DESC LIMIT"));
        assert_eq!(sql_filtered("t", Dialect::SqlServer, "a > 1", None), "SELECT TOP 1000 * FROM \"t\" WHERE a > 1");
        assert!(sql("s.t", Dialect::Fetch).ends_with("FETCH FIRST 1000 ROWS ONLY"));
    }
}
