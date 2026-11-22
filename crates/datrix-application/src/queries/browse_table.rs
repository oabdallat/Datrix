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

#[cfg(test)]
mod tests {
    use super::*;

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
