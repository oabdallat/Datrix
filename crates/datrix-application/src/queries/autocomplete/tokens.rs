//! Splits SQL into tokens, and tells where one statement ends and the next begins.

use datrix_core::Dialect;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum T {
    Word,
    /// `"x"`, `` `x` `` or `[x]`, with its quotes.
    Quoted,
    /// A string or a number.
    Literal,
    Punct,
    /// Ends a statement: `;`, a `$$` around a routine body, `GO`.
    Sep,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Token<'a> {
    pub(super) t: T,
    pub(super) s: &'a str,
    pub(super) at: usize,
    /// An empty line stands before it.
    pub(super) gap: bool,
}

/// What the text ends in.
#[derive(PartialEq)]
pub(super) enum End {
    Code,
    /// Inside a string or comment.
    Text,
    /// Inside a quoted identifier that starts here.
    Quoted(usize),
}

pub(super) fn word_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$' | '@' | '#')
}

/// Tokens of `sql[from..to]`; `at` is relative to `sql`.
pub(super) fn lex(sql: &str, from: usize, to: usize, d: Dialect) -> (Vec<Token<'_>>, End) {
    let (b, mut i, mut out, mut end) = (&sql.as_bytes()[..to], from, vec![], End::Code);
    let backslash = matches!(d, Dialect::MySql | Dialect::ClickHouse);
    let mut code_end = from;
    while i < to {
        let c = sql[i..to].chars().next().unwrap_or(' ');
        let start = i;
        // Runs to the closing quote; a doubled one is an escape. None when it never closes.
        let quoted = |close: u8| -> Option<usize> {
            let mut j = start + 1;
            while j < to {
                if b[j] == b'\\' && backslash {
                    j += 1;
                } else if b[j] == close {
                    if b.get(j + 1) != Some(&close) {
                        return Some(j + 1);
                    }
                    j += 1;
                }
                j += 1;
            }
            None
        };
        let t = match c {
            _ if c.is_whitespace() => {
                i += c.len_utf8();
                continue;
            }
            '-' | '#' if sql[i..to].starts_with("--") || (c == '#' && d == Dialect::MySql) => {
                match sql[i..to].find('\n') {
                    Some(n) => i += n,
                    None => return (out, End::Text),
                }
                continue;
            }
            '/' if sql[i..to].starts_with("/*") => {
                match sql[i + 2..to].find("*/") {
                    Some(n) => i += n + 4,
                    None => return (out, End::Text),
                }
                continue;
            }
            '\'' => match quoted(b'\'') {
                Some(e) => {
                    i = e;
                    T::Literal
                }
                None => return (out, End::Text),
            },
            '"' | '`' | '[' if c != '[' || d == Dialect::SqlServer => {
                let text = c == '"' && d == Dialect::MySql;
                match quoted(if c == '[' { b']' } else { c as u8 }) {
                    Some(e) => {
                        i = e;
                        if text { T::Literal } else { T::Quoted }
                    }
                    None => {
                        end = if text { End::Text } else { End::Quoted(start) };
                        break;
                    }
                }
            }
            '$' => {
                let tag = sql[i + 1..to].find(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|n| b[i + 1 + n] == b'$');
                match tag {
                    // shortcut: a routine body is read as statements of its own, so an apostrophe in its text (not in a
                    // comment or string) hides what follows; lex bodies apart if that ever bites.
                    Some(n) if !b[i + 1].is_ascii_digit() => {
                        i += n + 2;
                        T::Sep
                    }
                    _ => {
                        i += 1;
                        while i < to && b[i].is_ascii_digit() {
                            i += 1;
                        }
                        T::Literal
                    }
                }
            }
            ';' => {
                i += 1;
                T::Sep
            }
            _ if c.is_ascii_digit() => {
                while i < to && (b[i].is_ascii_alphanumeric() || b[i] == b'.') {
                    i += 1;
                }
                T::Literal
            }
            _ if word_char(c) => {
                i += sql[i..to].find(|c| !word_char(c)).unwrap_or(to - i);
                if d == Dialect::SqlServer && sql[start..i].eq_ignore_ascii_case("go") { T::Sep } else { T::Word }
            }
            _ => {
                i += c.len_utf8();
                T::Punct
            }
        };
        out.push(Token { t, s: &sql[start..i], at: start, gap: blank_line(&sql[code_end..start]) });
        code_end = i;
    }
    (out, end)
}

fn blank_line(between: &str) -> bool {
    let mut lines = between.split('\n').skip(1).peekable();
    while let Some(l) = lines.next() {
        if l.trim().is_empty() && lines.peek().is_some() {
            return true;
        }
    }
    false
}

impl Token<'_> {
    pub(super) fn is(&self, word: &str) -> bool {
        self.t != T::Quoted && self.s.eq_ignore_ascii_case(word)
    }
    pub(super) fn any(&self, list: &[&str]) -> bool {
        list.iter().any(|w| self.is(w))
    }
    /// The name this token can be, without its quotes.
    pub(super) fn ident(&self) -> Option<String> {
        match self.t {
            T::Word => Some(self.s.to_string()),
            T::Quoted => {
                let q = &self.s[self.s.len() - 1..];
                Some(self.s[1..self.s.len() - 1].replace(&q.repeat(2), q))
            }
            _ => None,
        }
    }
}

/// A statement starts at `t` although the one before has no `;`: it begins a new paragraph with a verb that
/// cannot continue what came before.
pub(super) fn new_paragraph(before: &[Token], t: &Token) -> bool {
    t.gap
        && t.any(&["SELECT", "INSERT", "UPDATE", "DELETE", "WITH", "CREATE", "ALTER", "DROP", "TRUNCATE", "EXPLAIN"])
        && before.last().is_none_or(|p| !p.any(&["AS", "ALL", "UNION", "EXCEPT", "INTERSECT", "MINUS", "EXPLAIN", "ANALYZE", "(", ",", "BEGIN", "THEN", "DO"]) && !(p.s == ")" && awaits_query(before)))
}

/// The closing parenthesis `toks` end in leaves the statement unfinished: `WITH x AS (...)`, `INSERT INTO t (...)`
/// and `EXPLAIN (...)` go on with a query.
fn awaits_query(toks: &[Token]) -> bool {
    let mut depth = 0usize;
    for (i, t) in toks.iter().enumerate().rev() {
        match t.s {
            ")" => depth += 1,
            "(" => {
                depth -= 1;
                if depth == 0 {
                    let mut head = &toks[..i];
                    if head.last().is_some_and(|t| t.any(&["AS", "MATERIALIZED", "EXPLAIN"])) {
                        return true;
                    }
                    while let [rest @ .., dot, _] = head
                        && dot.s == "."
                    {
                        head = rest;
                    }
                    return matches!(head, [.., into, _] if into.is("INTO"));
                }
            }
            _ => {}
        }
    }
    false
}
