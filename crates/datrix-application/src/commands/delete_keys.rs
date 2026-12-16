//! Delete every Redis / Valkey key under a prefix (a sidebar key folder). The keys are found with SCAN MATCH (never
//! KEYS, which blocks the server), counted for the confirm, and then exactly those keys are unlinked, so a key
//! created in between is left alone.

use crate::Result;
use datrix_core::{redis_quote, Connection, Value};

/// Keys per UNLINK.
const BATCH: usize = 500;

/// `prefix*` with the glob characters of the prefix escaped.
pub fn pattern(prefix: &str) -> String {
    let mut p = String::new();
    for c in prefix.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '\\') {
            p.push('\\');
        }
        p.push(c);
    }
    p.push('*');
    redis_quote(p.as_bytes())
}

/// Every key starting with `prefix`, each quoted ready for a command.
pub fn matching(conn: &mut dyn Connection, prefix: &str) -> Result<Vec<String>> {
    let (pat, mut cursor, mut keys) = (pattern(prefix), "0".to_string(), std::collections::BTreeSet::new());
    loop {
        // The driver answers SCAN as `key, next cursor` rows, the cursor on the first row.
        let rs = conn.execute(&format!("SCAN {cursor} MATCH {pat} COUNT 1000"), usize::MAX)?;
        for k in rs.rows.iter().filter_map(|r| r.first()) {
            match k {
                Value::Text(t) => keys.insert(redis_quote(t.as_bytes())),
                Value::Blob(b) => keys.insert(redis_quote(b)),
                _ => false,
            };
        }
        cursor = match rs.rows.first().and_then(|r| r.get(1)) {
            Some(Value::Text(c)) => c.clone(),
            Some(Value::Int(c)) => c.to_string(),
            _ => return Err("the server's SCAN reply had no cursor: nothing was deleted".to_string().into()),
        };
        if cursor == "0" {
            return Ok(keys.into_iter().collect());
        }
    }
}

/// Unlinks `keys` (as returned by [`matching`]); returns how many existed.
pub fn execute(conn: &mut dyn Connection, keys: &[String]) -> Result<u64> {
    let mut n = 0;
    for chunk in keys.chunks(BATCH) {
        n += conn.execute(&format!("UNLINK {}", chunk.join(" ")), 1)?.affected.unwrap_or(0);
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use datrix_core::{ColumnInfo, ResultSet, TableInfo, TableRef};

    /// Answers SCAN in two pages (the first empty, as MATCH often gives) and records every command.
    #[derive(Default)]
    struct Fake(Vec<String>);
    impl Connection for Fake {
        fn execute(&mut self, cmd: &str, _: usize) -> datrix_core::Result<ResultSet> {
            self.0.push(cmd.to_string());
            let t = |s: &str| Value::Text(s.into());
            let rows = if cmd.starts_with("SCAN 0 ") {
                vec![vec![Value::Null, t("7")]]
            } else if cmd.starts_with("SCAN 7 ") {
                vec![vec![t("u:1"), t("0")], vec![t("u:\"2"), Value::Null], vec![t("u:1"), Value::Null]]
            } else {
                return Ok(ResultSet { affected: Some(cmd.matches('"').count() as u64 / 2), ..Default::default() });
            };
            Ok(ResultSet { columns: vec!["key".into(), "next cursor".into()], rows, ..Default::default() })
        }
        fn tables(&mut self) -> datrix_core::Result<Vec<TableInfo>> {
            Ok(vec![])
        }
        fn columns(&mut self, _: &TableRef) -> datrix_core::Result<Vec<ColumnInfo>> {
            Ok(vec![])
        }
    }

    #[test]
    fn scans_every_page_then_unlinks_exactly_the_counted_keys() {
        assert_eq!(pattern("a*b[c]:"), "\"a\\\\*b\\\\[c\\\\]:*\"");
        let mut c = Fake::default();
        let keys = matching(&mut c, "u:").unwrap();
        assert_eq!(keys, ["\"u:1\"", "\"u:\\\"2\""], "both pages, duplicates once");
        assert_eq!(c.0[0], "SCAN 0 MATCH \"u:*\" COUNT 1000");
        assert!(c.0.iter().all(|q| !q.starts_with("KEYS")));
        c.0.clear();
        execute(&mut c, &keys).unwrap();
        assert_eq!(c.0, ["UNLINK \"u:1\" \"u:\\\"2\""]);
    }
}
