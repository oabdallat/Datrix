//! Splits a script into statements at top-level `;`, ignoring semicolons inside strings, quoted
//! identifiers, comments and `$$` bodies. Used by "Run" (statement under the cursor) and "Run script".

/// Byte ranges of the non-empty statements (no trailing `;`, no surrounding whitespace).
pub fn statements(sql: &str) -> Vec<(usize, usize)> {
    let b = sql.as_bytes();
    let (mut out, mut start, mut i) = (vec![], 0usize, 0usize);
    let push = |s: usize, e: usize, out: &mut Vec<(usize, usize)>| {
        let t = &sql[s..e];
        let lead = t.len() - t.trim_start().len();
        let t = t.trim();
        // A chunk holding only comments is not a statement.
        if !t.is_empty() && !only_comments(t) {
            out.push((s + lead, s + lead + t.len()));
        }
    };
    while i < b.len() {
        match b[i] {
            q @ (b'\'' | b'"' | b'`') => {
                i += 1;
                while i < b.len() {
                    if b[i] == q {
                        if b.get(i + 1) == Some(&q) {
                            i += 1; // doubled quote is an escape
                        } else {
                            break;
                        }
                    }
                    i += 1;
                }
            }
            b'-' if b.get(i + 1) == Some(&b'-') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 1;
            }
            b'$' if b.get(i + 1) == Some(&b'$') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'$' && b[i + 1] == b'$') {
                    i += 1;
                }
                i += 1;
            }
            b';' => {
                push(start, i, &mut out);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    push(start, b.len().min(sql.len()), &mut out);
    out
}

fn only_comments(t: &str) -> bool {
    let mut rest = t.trim_start();
    loop {
        if let Some(r) = rest.strip_prefix("--") {
            rest = r.split_once('\n').map_or("", |(_, x)| x).trim_start();
        } else if let Some(r) = rest.strip_prefix("/*") {
            rest = r.split_once("*/").map_or("", |(_, x)| x).trim_start();
        } else {
            return rest.is_empty();
        }
    }
}

/// The statement the cursor is in (or right after its `;`); between statements, the previous one.
pub fn at(sql: &str, offset: usize) -> Option<&str> {
    let all = statements(sql);
    let hit = all.iter().find(|(s, e)| offset >= *s && offset <= e + 1).or_else(|| all.iter().rev().find(|(_, e)| *e < offset)).or_else(|| all.first());
    hit.map(|&(s, e)| &sql[s..e])
}

/// Byte offset of a (line, char column) editor position.
pub fn offset(sql: &str, line: usize, column: usize) -> usize {
    let mut off = 0;
    for (n, l) in sql.split('\n').enumerate() {
        if n == line {
            return off + l.char_indices().nth(column).map_or(l.len(), |(i, _)| i);
        }
        off += l.len() + 1;
    }
    sql.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(s: &str) -> Vec<&str> {
        statements(s).into_iter().map(|(a, b)| &s[a..b]).collect()
    }

    #[test]
    fn splits_on_top_level_semicolons_only() {
        let s = "select 'a;b'; -- c; d\nselect \"x;\" ; /* ; */ select 1;;\n  ";
        assert_eq!(texts(s), ["select 'a;b'", "-- c; d
select \"x;\"", "/* ; */ select 1"]);
        assert_eq!(texts("select 'it''s;'; select 2"), ["select 'it''s;'", "select 2"]);
        assert_eq!(texts("do $$ begin x; y; end $$; select 3"), ["do $$ begin x; y; end $$", "select 3"]);
        assert!(texts("-- only a comment\n").is_empty());
        assert!(texts("").is_empty());
    }

    #[test]
    fn statement_under_the_cursor() {
        let s = "select 1;\nselect 2;\n\nselect 3";
        assert_eq!(at(s, 3), Some("select 1"));
        assert_eq!(at(s, 9), Some("select 1")); // right after the `;`
        assert_eq!(at(s, offset(s, 1, 2)), Some("select 2"));
        assert_eq!(at(s, offset(s, 2, 0)), Some("select 2")); // blank line: previous statement
        assert_eq!(at(s, s.len()), Some("select 3"));
        assert_eq!(at("   ", 1), None);
    }

    #[test]
    fn offsets_count_chars_not_bytes() {
        assert_eq!(offset("a\u{e9}b\nxy", 0, 2), 3);
        assert_eq!(offset("ab\ncd", 1, 1), 4);
    }
}
