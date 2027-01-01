//! The foreign keys in the text that DuckDB keeps of a table.

#[derive(PartialEq)]
enum Token {
    Word(String),
    /// In double quotes.
    Name(String),
    Sign(char),
}

/// Without the string literals.
fn tokens(sql: &str) -> Vec<Token> {
    let (mut out, mut it) = (vec![], sql.chars().peekable());
    while let Some(c) = it.next() {
        if c == '\'' || c == '"' {
            let mut text = String::new();
            while let Some(x) = it.next() {
                // (A doubled quote stands for one.)
                if x == c && it.next_if_eq(&c).is_none() {
                    break;
                }
                text.push(x);
            }
            if c == '"' {
                out.push(Token::Name(text));
            }
        } else if c.is_alphanumeric() || c == '_' {
            let mut text = String::from(c);
            while let Some(x) = it.next_if(|x| x.is_alphanumeric() || *x == '_' || *x == '$') {
                text.push(x);
            }
            out.push(Token::Word(text));
        } else if !c.is_whitespace() {
            out.push(Token::Sign(c));
        }
    }
    out
}

/// The names up to the next `end`, or None if something else is among them.
fn names(it: &mut impl Iterator<Item = Token>, end: char) -> Option<Vec<String>> {
    let mut out = vec![];
    loop {
        match it.next()? {
            Token::Word(n) | Token::Name(n) => out.push(n),
            Token::Sign(c) if c == end => return Some(out),
            Token::Sign(',' | '.') => {}
            Token::Sign(_) => return None,
        }
    }
}

/// (columns, table they refer to, its columns) of each. DuckDB writes them all as `FOREIGN KEY (a) REFERENCES s.t(b)`.
pub(crate) fn foreign(sql: &str) -> Vec<(Vec<String>, String, Vec<String>)> {
    let (mut out, mut it) = (vec![], tokens(sql).into_iter());
    let word = |t: Option<Token>, w: &str| t == Some(Token::Word(w.into()));
    while let Some(t) = it.next() {
        // (A column of this name would be in quotes.)
        if t == Token::Word("FOREIGN".into()) && word(it.next(), "KEY") && it.next() == Some(Token::Sign('(')) {
            let Some(columns) = names(&mut it, ')') else { continue };
            if !word(it.next(), "REFERENCES") {
                continue;
            }
            let Some(table) = names(&mut it, '(').and_then(|mut n| n.pop()) else { continue };
            if let Some(ref_columns) = names(&mut it, ')') {
                out.push((columns, table, ref_columns));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn keys_are_told_from_what_looks_like_one() {
        let sql = "CREATE TABLE \"s 1\".c(\"FOREIGN\" INTEGER, z VARCHAR DEFAULT('it''s FOREIGN KEY (q) REFERENCES r(s)'), e ENUM('x)', '(FOREIGN'), \
                   FOREIGN KEY (x) REFERENCES \"s 1\".\"p, \"\"a\"(\"Id,1\"), FOREIGN KEY (p, Q) REFERENCES t(A, b), CHECK((x > 0)));";
        let s = |v: &[&str]| v.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(super::foreign(sql), [(s(&["x"]), "p, \"a".to_string(), s(&["Id,1"])), (s(&["p", "Q"]), "t".into(), s(&["A", "b"]))]);
    }
}
