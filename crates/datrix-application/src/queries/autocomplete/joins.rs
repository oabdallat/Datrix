//! JOIN suggestions: an alias for the new table and the conditions that relate it to another one.

use super::candidates::quoted;
use super::statement::{Col, Ref, Stmt, last, same};
use crate::queries::sql_words as words;
use datrix_core::Dialect;

/// A short unused alias for a table: the initials of its words.
pub(super) fn alias(d: Dialect, table: &str, used: &[Ref]) -> String {
    let name = last(table);
    let mut a: String = name.split(|c: char| !c.is_alphanumeric()).filter_map(|w| w.chars().next()).flat_map(char::to_lowercase).filter(|c| c.is_alphabetic()).collect();
    if a.is_empty() || words::reserved(d, &a) || matches!(a.as_str(), "if" | "do" | "go") {
        a.push('t');
    }
    let taken = |a: &str| used.iter().any(|f| same(&f.shown, a));
    if !taken(&a) {
        return a;
    }
    (2..).map(|n| format!("{a}{n}")).find(|a| !taken(a)).unwrap_or(a)
}

/// `a.x = b.y AND ...` for every way two tables are related, from the foreign keys, else from the column names
/// (`orders.user_id` and `users.id`).
pub(super) fn conditions(st: &Stmt, d: Dialect, a: (&str, &str), b: (&str, &str)) -> Vec<String> {
    let ((a_table, a_shown), (b_table, b_shown)) = (a, b);
    let eq = |l: &str, lc: &str, r: &str, rc: &str| format!("{l}.{} = {r}.{}", quoted(d, lc), quoted(d, rc));
    let mut out = vec![];
    for k in st.schema.fks {
        let pairs = || k.columns.iter().zip(&k.ref_columns);
        if k.table == a_table && k.ref_table == b_table {
            out.push(pairs().map(|(c, r)| eq(a_shown, c, b_shown, r)).collect::<Vec<_>>().join(" AND "));
        }
        if k.table == b_table && k.ref_table == a_table && a_table != b_table {
            out.push(pairs().map(|(c, r)| eq(a_shown, r, b_shown, c)).collect::<Vec<_>>().join(" AND "));
        }
    }
    if out.is_empty() {
        let by_name = |child: (&str, &str), parent: (&str, &str)| -> Option<(String, String)> {
            let table = last(parent.0).to_lowercase();
            let one = table.strip_suffix("ies").map(|s| format!("{s}y")).or_else(|| table.strip_suffix('s').map(str::to_string)).unwrap_or_else(|| table.clone());
            let pk: Vec<Col> = st.schema.columns.get(parent.0)?.iter().filter(|c| c.primary_key).map(|c| Col { name: c.name.clone(), ty: String::new(), pk: true }).collect();
            let [key] = &pk[..] else { return None };
            let k = key.name.to_lowercase();
            let wanted = [format!("{one}_{k}"), format!("{table}_{k}"), format!("{one}{k}")];
            let c = st.schema.columns.get(child.0)?.iter().find(|c| {
                let n = c.name.to_lowercase();
                wanted.contains(&n) || (n == k && k != "id")
            })?;
            Some((c.name.clone(), key.name.clone()))
        };
        if let Some((c, k)) = by_name(a, b) {
            out.push(eq(a_shown, &c, b_shown, &k));
        } else if let Some((c, k)) = by_name(b, a) {
            out.push(eq(a_shown, &k, b_shown, &c));
        }
    }
    out
}
