//! What of a text is SQL, and not in a string, a quoted name or a comment.

fn word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

/// `sql`, byte for byte, with spaces for comments and `'` for all of a string or quoted name.
pub(crate) fn code(sql: &str) -> String {
    let b = sql.as_bytes();
    let mut out = b.to_vec();
    let mut i = 0;
    while i < b.len() {
        let after_word = i > 0 && word(b[i - 1]);
        let (end, fill) = match (b[i], b.get(i + 1)) {
            (b'-', Some(b'-')) => (b[i..].iter().position(|c| matches!(c, b'\n' | b'\r')).map_or(b.len(), |n| i + n), b' '),
            (b'/', Some(b'*')) => (comment(b, i), b' '),
            (q @ (b'\'' | b'"'), _) => {
                let escapes = q == b'\'' && after_word && matches!(b[i - 1], b'e' | b'E') && (i < 2 || !word(b[i - 2]));
                (quoted(b, i, escapes), b'\'')
            }
            (b'$', _) if !after_word => (dollar(sql, i).unwrap_or(i), b'\''),
            _ => (i, b' '),
        };
        out[i..end].fill(fill);
        i = end.max(i + 1);
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The end of the comment at `i`; they nest.
fn comment(b: &[u8], mut i: usize) -> usize {
    let mut depth = 0;
    while i < b.len() {
        match &b[i..b.len().min(i + 2)] {
            b"/*" => (depth, i) = (depth + 1, i + 2),
            b"*/" => (depth, i) = (depth - 1, i + 2),
            _ => i += 1,
        }
        if depth == 0 {
            return i;
        }
    }
    b.len()
}

fn quoted(b: &[u8], start: usize, escapes: bool) -> usize {
    let q = b[start];
    let mut i = start + 1;
    while i < b.len() {
        if (escapes && b[i] == b'\\') || (b[i] == q && b.get(i + 1) == Some(&q)) {
            i += 2;
        } else if b[i] == q {
            return i + 1;
        } else {
            i += 1;
        }
    }
    b.len()
}

/// `$$ .. $$` and `$tag$ .. $tag$`; None for a parameter such as `$1`.
fn dollar(sql: &str, i: usize) -> Option<usize> {
    let n = sql[i + 1..].find('$')?;
    let tag = &sql[i..i + n + 2];
    if tag.as_bytes()[1].is_ascii_digit() || !tag.as_bytes()[1..=n].iter().all(|c| word(*c)) {
        return None;
    }
    let from = i + tag.len();
    Some(sql[from..].find(tag).map_or(sql.len(), |e| from + e + tag.len()))
}

/// Without the `;`, spaces and comments at its end.
pub(crate) fn body(sql: &str) -> &str {
    &sql[..code(sql).trim_end_matches(|c: char| c == ';' || c.is_whitespace()).len()]
}

fn words(code: &str) -> impl Iterator<Item = String> + '_ {
    code.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty()).map(str::to_ascii_lowercase)
}

pub(crate) fn returning(sql: &str) -> bool {
    words(&code(sql)).any(|w| w == "returning")
}

/// Whether the last statement, whose rows are shown, is known to change nothing, so that it can be left at the row limit.
/// (Those before it have run by then.) A WITH can hold an INSERT.
pub(crate) fn reads(sql: &str) -> bool {
    let code = code(body(sql));
    let last = code.rsplit(';').next().unwrap_or_default();
    words(last).next().is_some_and(|w| matches!(w.as_str(), "select" | "with" | "from" | "values" | "table" | "pivot" | "unpivot" | "summarize"))
        && !words(last).any(|w| matches!(w.as_str(), "insert" | "update" | "delete" | "merge" | "returning"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_names_and_comments_are_no_code() {
        for no in ["SELECT 'returning'", "SELECT \"returning\"", "SELECT 1 -- returning", "SELECT /* a /* b */ returning */ 1", "SELECT $x$ returning $x$", "SELECT E'\\' returning'", "SELECT 'é'' returning'", "SELECT returning_id"] {
            assert!(!returning(no), "{no}");
        }
        for yes in ["DELETE FROM t RETURNING a", "SELECT 'e\\' returning", "SELECT $1 returning $2", "SELECT 'a'returning", "-- x\nreturning"] {
            assert!(returning(yes), "{yes}");
        }
        for (sql, want) in [("SELECT 1; -- é", "SELECT 1"), ("SELECT 1 /* ; */ ; ;\n", "SELECT 1"), ("SELECT ';'", "SELECT ';'"), ("-- a", ""), ("", ""), ("SELECT 'x", "SELECT 'x")] {
            assert_eq!(body(sql), want);
        }
        for (sql, want) in [
            ("PIVOT t ON a USING count(*)", true), ("(SELECT 1);", true), ("DELETE FROM t; SELECT 1; -- c", true), ("SELECT 1; DELETE FROM t", false), ("WITH x AS (INSERT INTO t VALUES (1) RETURNING a) FROM x", false), ("CALL f()", false), ("", false),
        ] {
            assert_eq!(reads(sql), want, "{sql}");
        }
    }
}
