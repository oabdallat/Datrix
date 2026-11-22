//! SQL autocomplete: identifiers from the connected schema first, then keywords.

const KEYWORDS: &[&str] = &[
    "SELECT", "FROM", "WHERE", "GROUP BY", "ORDER BY", "HAVING", "LIMIT", "OFFSET", "INSERT INTO", "VALUES", "UPDATE",
    "SET", "DELETE FROM", "CREATE TABLE", "ALTER TABLE", "DROP TABLE", "CREATE INDEX", "JOIN", "LEFT JOIN", "INNER JOIN",
    "RIGHT JOIN", "ON", "AS", "AND", "OR", "NOT", "NULL", "IS NULL", "IS NOT NULL", "IN", "EXISTS", "BETWEEN", "LIKE",
    "DISTINCT", "UNION", "UNION ALL", "CASE", "WHEN", "THEN", "ELSE", "END", "COUNT", "SUM", "AVG", "MIN", "MAX",
    "PRIMARY KEY", "FOREIGN KEY", "REFERENCES", "DEFAULT", "UNIQUE", "BEGIN", "COMMIT", "ROLLBACK", "EXPLAIN", "WITH",
    "ASC", "DESC", "TRUE", "FALSE", "CAST", "COALESCE",
];
const MAX: usize = 8;

/// The identifier fragment ending at byte `col` of `line`, and whether a `.` directly precedes it.
pub fn prefix(line: &str, col: usize) -> (&str, bool) {
    let head = line.get(..col).unwrap_or("");
    let start = head.rfind(|c: char| !(c.is_alphanumeric() || c == '_')).map_or(0, |i| i + head[i..].chars().next().map_or(1, char::len_utf8));
    (&head[start..], head[..start].ends_with('.'))
}

/// Up to [`MAX`] completions for `prefix`. `idents` are schema names (tables, columns), best first.
pub fn suggest(prefix: &str, after_dot: bool, idents: &[String]) -> Vec<String> {
    if prefix.is_empty() {
        return vec![];
    }
    let p = prefix.to_lowercase();
    let mut out: Vec<String> = vec![];
    let mut add = |s: String| {
        if s.to_lowercase() != p && !out.contains(&s) && out.len() < MAX {
            out.push(s);
        }
    };
    for name in idents {
        // After `schema.` only the last segment is wanted.
        let shown = if after_dot { name.rsplit('.').next().unwrap_or(name) } else { name.as_str() };
        let last = name.rsplit('.').next().unwrap_or(name);
        if shown.to_lowercase().starts_with(&p) || last.to_lowercase().starts_with(&p) {
            add(shown.to_string());
        }
    }
    if !after_dot {
        let upper = prefix.chars().all(|c| !c.is_lowercase());
        for k in KEYWORDS.iter().filter(|k| k.to_lowercase().starts_with(&p)) {
            add(if upper { k.to_string() } else { k.to_lowercase() });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_extraction() {
        assert_eq!(prefix("select * from us", 16), ("us", false));
        assert_eq!(prefix("select public.us", 16), ("us", true));
        assert_eq!(prefix("select ", 7), ("", false));
        assert_eq!(prefix("é x", 1), ("", false)); // not a char boundary: safe
        assert_eq!(prefix("café", 5), ("café", false));
    }

    #[test]
    fn schema_first_then_keywords_case_aware() {
        let ids = vec!["users".to_string(), "public.user_roles".to_string(), "orders".to_string()];
        let s = suggest("us", false, &ids);
        assert_eq!(s[..2], ["users".to_string(), "public.user_roles".to_string()]);
        assert!(suggest("sel", false, &ids).contains(&"select".to_string()));
        assert!(suggest("SEL", false, &ids).contains(&"SELECT".to_string()));
        assert_eq!(suggest("user_r", true, &ids), vec!["user_roles".to_string()]);
        assert!(suggest("users", false, &ids).iter().all(|x| x != "users")); // exact match not repeated
        assert!(suggest("", false, &ids).is_empty());
    }
}
