//! Helpers behind the data grid: copy a selection in several formats, turn a cell into a filter,
//! summarise the numbers in a selection and pretty-print JSON values. No UI, no driver.

use datrix_core::{Dialect, ResultSet, TableRef, Value};
use std::fmt::Write;

/// How a selection is put on the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyFmt {
    /// Tab separated; cells with tabs, quotes or newlines are quoted so a spreadsheet keeps them in one cell.
    Tsv,
    Csv,
    /// An array of objects.
    Json,
    /// One `INSERT` per row (needs the table name).
    Insert,
    Markdown,
}

impl CopyFmt {
    pub const ALL: [CopyFmt; 5] = [CopyFmt::Tsv, CopyFmt::Csv, CopyFmt::Json, CopyFmt::Insert, CopyFmt::Markdown];
    pub fn label(self) -> &'static str {
        match self {
            CopyFmt::Tsv => "Tab separated",
            CopyFmt::Csv => "CSV",
            CopyFmt::Json => "JSON",
            CopyFmt::Insert => "SQL INSERT",
            CopyFmt::Markdown => "Markdown table",
        }
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().fold(String::new(), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

/// Raw text of a cell for the clipboard: NULL is empty, blobs are hex.
fn plain(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Blob(b) => hex(b),
        v => v.to_string(),
    }
}

fn quoted_if(s: &str, specials: &[char]) -> String {
    if s.contains(specials) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() }
}

fn json_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn sql_literal(v: &Value, d: Dialect) -> String {
    match v {
        Value::Null => "NULL".into(),
        Value::Int(i) => i.to_string(),
        Value::Float(x) if x.is_finite() => x.to_string(),
        Value::Float(_) => "NULL".into(),
        Value::Text(s) => d.quote_str(s),
        Value::Blob(b) if d == Dialect::SqlServer => format!("0x{}", hex(b)),
        Value::Blob(b) if d == Dialect::Postgres => format!("'\\x{}'", hex(b)),
        Value::Blob(b) => format!("X'{}'", hex(b)),
    }
}

/// The cells `rows` x `cols` of `rs` (indexes into the result, in the order given) as text.
/// `table` names the target of `Insert`; without it that format falls back to a placeholder name.
pub fn copy_text(rs: &ResultSet, rows: &[usize], cols: &[usize], fmt: CopyFmt, headers: bool, table: Option<(&TableRef, Dialect)>) -> String {
    let cell = |r: usize, c: usize| rs.rows.get(r).and_then(|row| row.get(c)).unwrap_or(&Value::Null);
    let names: Vec<&str> = cols.iter().map(|&c| rs.columns.get(c).map_or("", String::as_str)).collect();
    let mut out = String::new();
    match fmt {
        CopyFmt::Tsv | CopyFmt::Csv => {
            let (sep, specials): (char, &[char]) = if fmt == CopyFmt::Tsv { ('\t', &['\t', '"', '\n', '\r']) } else { (',', &[',', '"', '\n', '\r']) };
            let eol = if fmt == CopyFmt::Csv { "\r\n" } else { "\n" };
            let line = |out: &mut String, cells: Vec<String>| {
                out.push_str(&cells.iter().map(|c| quoted_if(c, specials)).collect::<Vec<_>>().join(&sep.to_string()));
                out.push_str(eol);
            };
            if headers {
                line(&mut out, names.iter().map(|s| s.to_string()).collect());
            }
            for &r in rows {
                line(&mut out, cols.iter().map(|&c| plain(cell(r, c))).collect());
            }
            if out.ends_with(eol) && rows.len() + usize::from(headers) == 1 {
                out.truncate(out.len() - eol.len()); // a single cell pastes without a trailing newline
            }
        }
        CopyFmt::Json => {
            out.push('[');
            for (n, &r) in rows.iter().enumerate() {
                out.push_str(if n > 0 { ",\n {" } else { "\n {" });
                for (i, &c) in cols.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    json_str(&mut out, names[i]);
                    out.push_str(": ");
                    match cell(r, c) {
                        Value::Null => out.push_str("null"),
                        Value::Int(x) => {
                            let _ = write!(out, "{x}");
                        }
                        Value::Float(x) if x.is_finite() => {
                            let _ = write!(out, "{x}");
                        }
                        Value::Float(_) => out.push_str("null"),
                        Value::Text(s) => json_str(&mut out, s),
                        Value::Blob(b) => json_str(&mut out, &hex(b)),
                    }
                }
                out.push('}');
            }
            out.push_str("\n]");
        }
        CopyFmt::Insert => {
            let (t, d) = table.map_or_else(|| (Dialect::Ansi.quote_ident("table_name"), Dialect::Ansi), |(t, d)| (d.quote_table(t), d));
            let col_list = names.iter().map(|n| d.quote_ident(n)).collect::<Vec<_>>().join(", ");
            for &r in rows {
                let vals = cols.iter().map(|&c| sql_literal(cell(r, c), d)).collect::<Vec<_>>().join(", ");
                let _ = writeln!(out, "INSERT INTO {t} ({col_list}) VALUES ({vals});");
            }
            out.truncate(out.trim_end().len());
        }
        CopyFmt::Markdown => {
            let esc = |s: String| s.replace('|', "\\|").replace('\n', "<br>").replace('\r', "");
            let _ = writeln!(out, "| {} |", names.iter().map(|n| esc(n.to_string())).collect::<Vec<_>>().join(" | "));
            let _ = writeln!(out, "| {} |", names.iter().map(|_| "---").collect::<Vec<_>>().join(" | "));
            for &r in rows {
                let _ = writeln!(out, "| {} |", cols.iter().map(|&c| esc(plain(cell(r, c)))).collect::<Vec<_>>().join(" | "));
            }
            out.truncate(out.trim_end().len());
        }
    }
    out
}

/// Cells of clipboard text (what a spreadsheet or [`copy_text`] puts there): rows by newline, cells by tab,
/// double quotes around cells that hold tabs or newlines. A trailing newline does not add a row.
pub fn parse_tsv(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut cell) = (vec![], vec![], String::new());
    let (mut quoted, mut at_start) = (false, true);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cell.push('"');
                chars.next();
            }
            '"' if quoted => quoted = false,
            '"' if at_start => quoted = true,
            '\t' if !quoted => {
                row.push(std::mem::take(&mut cell));
                at_start = true;
                continue;
            }
            '\r' if !quoted => continue,
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
                at_start = true;
                continue;
            }
            c => cell.push(c),
        }
        at_start = false;
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows
}

/// A comparison offered on a cell ("Filter by this value").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
    Contains,
    StartsWith,
    IsNull,
    NotNull,
}

impl Op {
    pub fn label(self) -> &'static str {
        match self {
            Op::Eq => "equals",
            Op::Ne => "is not",
            Op::Gt => "greater than",
            Op::Ge => "at least",
            Op::Lt => "less than",
            Op::Le => "at most",
            Op::Contains => "contains",
            Op::StartsWith => "starts with",
            Op::IsNull => "is NULL",
            Op::NotNull => "is not NULL",
        }
    }
    /// Comparisons that make sense for a cell holding `v`.
    pub fn for_value(v: &Value) -> Vec<Op> {
        match v {
            Value::Null => vec![Op::IsNull, Op::NotNull],
            Value::Blob(_) => vec![Op::IsNull, Op::NotNull],
            Value::Int(_) | Value::Float(_) => vec![Op::Eq, Op::Ne, Op::Gt, Op::Ge, Op::Lt, Op::Le, Op::IsNull, Op::NotNull],
            Value::Text(_) => vec![Op::Eq, Op::Ne, Op::Contains, Op::StartsWith, Op::Gt, Op::Lt, Op::IsNull, Op::NotNull],
        }
    }
}

/// `column <op> value` as SQL for a `WHERE`, or `None` when the value cannot be compared (a blob).
pub fn condition(col: &str, v: &Value, op: Op, d: Dialect) -> Option<String> {
    let c = d.quote_ident(col);
    match op {
        Op::IsNull => return Some(format!("{c} IS NULL")),
        Op::NotNull => return Some(format!("{c} IS NOT NULL")),
        _ => {}
    }
    let lit = match v {
        Value::Null => return Some(if op == Op::Ne { format!("{c} IS NOT NULL") } else { format!("{c} IS NULL") }),
        Value::Blob(_) => return None,
        Value::Float(x) if !x.is_finite() => return None,
        v => sql_literal(v, d),
    };
    let sym = match op {
        Op::Eq => "=",
        Op::Ne => "<>",
        Op::Gt => ">",
        Op::Ge => ">=",
        Op::Lt => "<",
        Op::Le => "<=",
        Op::Contains | Op::StartsWith => {
            // `!` as the escape character works the same in every database.
            let mut raw = v.to_string().replace('!', "!!").replace('%', "!%").replace('_', "!_");
            if d == Dialect::SqlServer {
                raw = raw.replace('[', "![").replace(']', "!]"); // character classes: LIKE '[a]' matches "a", not "[a]"
            }
            let pat = if op == Op::Contains { format!("%{raw}%") } else { format!("{raw}%") };
            return Some(format!("{c} LIKE {} ESCAPE '!'", d.quote_str(&pat)));
        }
        Op::IsNull | Op::NotNull => unreachable!(),
    };
    Some(format!("{c} {sym} {lit}"))
}

/// Adds `cond` to the user's `WHERE` text with AND (the text may start with `WHERE`).
pub fn and_filter(existing: &str, cond: &str) -> String {
    let f = existing.trim().trim_end_matches(';').trim();
    let f = f.strip_prefix("where ").or_else(|| f.strip_prefix("WHERE ")).unwrap_or(f).trim();
    let has_or = f.split_whitespace().any(|w| w.eq_ignore_ascii_case("or"));
    if f.is_empty() { cond.to_string() } else if has_or { format!("({f}) AND {cond}") } else { format!("{f} AND {cond}") }
}

/// What a selection holds: counts for everything, numbers for the numeric cells.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stats {
    pub cells: usize,
    pub nulls: usize,
    pub numbers: usize,
    pub sum: f64,
    pub min: f64,
    pub max: f64,
}

impl Stats {
    pub fn avg(&self) -> Option<f64> {
        (self.numbers > 0).then_some(self.sum / self.numbers as f64)
    }
}

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Int(i) => Some(*i as f64),
        Value::Float(x) if x.is_finite() => Some(*x),
        // NUMERIC / DECIMAL arrive as text.
        Value::Text(s) if s.ends_with(|c: char| c.is_ascii_digit()) => s.trim().parse::<f64>().ok().filter(|x| x.is_finite()),
        _ => None,
    }
}

pub fn stats<'a>(values: impl IntoIterator<Item = &'a Value>) -> Stats {
    let mut s = Stats::default();
    for v in values {
        s.cells += 1;
        if matches!(v, Value::Null) {
            s.nulls += 1;
        }
        if let Some(x) = number(v) {
            if s.numbers == 0 {
                (s.min, s.max) = (x, x);
            }
            s.numbers += 1;
            s.sum += x;
            s.min = s.min.min(x);
            s.max = s.max.max(x);
        }
    }
    s
}

/// A number the way a footer shows it: no trailing zeros, at most 4 decimals.
pub fn fmt_num(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 1e15 {
        return format!("{}", x as i64);
    }
    let s = format!("{x:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Indents `text` when it is a complete JSON object or array; `None` for anything else.
pub fn pretty_json(text: &str) -> Option<String> {
    let t = text.trim();
    if !(t.starts_with('{') && t.ends_with('}') || t.starts_with('[') && t.ends_with(']')) {
        return None;
    }
    let b = t.as_bytes();
    let mut out = String::new();
    let end = json_value(b, 0, 0, &mut out)?;
    (skip_ws(b, end) == b.len()).then_some(out)
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn indent(out: &mut String, depth: usize) {
    out.push('\n');
    for _ in 0..depth {
        out.push_str("  ");
    }
}

/// Parses one value at `i`, writes it indented, returns the index after it.
fn json_value(b: &[u8], i: usize, depth: usize, out: &mut String) -> Option<usize> {
    let i = skip_ws(b, i);
    match *b.get(i)? {
        b'{' | b'[' => {
            let (open, close) = if b[i] == b'{' { ('{', b'}') } else { ('[', b']') };
            let mut j = skip_ws(b, i + 1);
            if b.get(j) == Some(&close) {
                out.push(open);
                out.push(close as char);
                return Some(j + 1);
            }
            out.push(open);
            loop {
                indent(out, depth + 1);
                if open == '{' {
                    j = skip_ws(b, j);
                    if b.get(j) != Some(&b'"') {
                        return None;
                    }
                    j = json_string(b, j, out)?;
                    j = skip_ws(b, j);
                    if b.get(j) != Some(&b':') {
                        return None;
                    }
                    out.push_str(": ");
                    j += 1;
                }
                j = json_value(b, j, depth + 1, out)?;
                j = skip_ws(b, j);
                match b.get(j)? {
                    b',' => {
                        out.push(',');
                        j += 1;
                    }
                    c if *c == close => {
                        indent(out, depth);
                        out.push(close as char);
                        return Some(j + 1);
                    }
                    _ => return None,
                }
            }
        }
        b'"' => json_string(b, i, out),
        _ => {
            // number, true, false, null
            let mut j = i;
            while j < b.len() && !matches!(b[j], b',' | b'}' | b']') && !b[j].is_ascii_whitespace() {
                j += 1;
            }
            let word = std::str::from_utf8(&b[i..j]).ok()?;
            let ok = matches!(word, "true" | "false" | "null") || (word.parse::<f64>().is_ok() && !word.is_empty());
            ok.then(|| {
                out.push_str(word);
                j
            })
        }
    }
}

/// Copies the string token at `i` verbatim (escapes untouched).
fn json_string(b: &[u8], i: usize, out: &mut String) -> Option<usize> {
    let mut j = i + 1;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 2,
            b'"' => {
                out.push_str(std::str::from_utf8(&b[i..=j]).ok()?);
                return Some(j + 1);
            }
            _ => j += 1,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rs() -> ResultSet {
        ResultSet {
            columns: vec!["id".into(), "name".into(), "note".into()],
            rows: vec![
                vec![Value::Int(1), Value::Text("a\tb".into()), Value::Null],
                vec![Value::Int(2), Value::Text("it's".into()), Value::Text("50% off_".into())],
            ],
            ..Default::default()
        }
    }

    #[test]
    fn a_single_cell_copies_bare_and_rows_copy_with_headers() {
        assert_eq!(copy_text(&rs(), &[0], &[0], CopyFmt::Tsv, false, None), "1");
        assert_eq!(copy_text(&rs(), &[0, 1], &[0, 1], CopyFmt::Tsv, true, None), "id\tname\n1\t\"a\tb\"\n2\tit's\n");
        assert_eq!(copy_text(&rs(), &[1], &[1, 2], CopyFmt::Csv, true, None), "name,note\r\nit's,50% off_\r\n");
    }

    #[test]
    fn insert_json_and_markdown() {
        let d = Dialect::Ansi;
        assert_eq!(copy_text(&rs(), &[1], &[0, 1], CopyFmt::Insert, false, Some((&"s.t".into(), d))), "INSERT INTO \"s\".\"t\" (\"id\", \"name\") VALUES (2, 'it''s');");
        assert_eq!(copy_text(&rs(), &[0], &[0, 2], CopyFmt::Insert, false, Some((&"t".into(), Dialect::MySql))), "INSERT INTO `t` (`id`, `note`) VALUES (1, NULL);");
        assert_eq!(copy_text(&rs(), &[0], &[0, 2], CopyFmt::Json, false, None), "[\n {\"id\": 1, \"note\": null}\n]");
        let md = copy_text(&rs(), &[0], &[0, 1], CopyFmt::Markdown, false, None);
        assert!(md.starts_with("| id | name |\n| --- | --- |\n| 1 | a\tb |"), "{md}");
    }

    #[test]
    fn conditions_quote_and_escape() {
        let d = Dialect::Ansi;
        assert_eq!(condition("a b", &Value::Int(5), Op::Gt, d).unwrap(), "\"a b\" > 5");
        assert_eq!(condition("n", &Value::Text("o'k".into()), Op::Eq, d).unwrap(), "\"n\" = 'o''k'");
        assert_eq!(condition("n", &Value::Null, Op::Eq, d).unwrap(), "\"n\" IS NULL");
        assert_eq!(condition("n", &Value::Text("50%_!".into()), Op::Contains, d).unwrap(), "\"n\" LIKE '%50!%!_!!%' ESCAPE '!'");
        assert!(condition("n", &Value::Blob(vec![1]), Op::Eq, d).is_none());
        assert_eq!(condition("n", &Value::Blob(vec![1]), Op::NotNull, d).unwrap(), "\"n\" IS NOT NULL");
        assert!(Op::for_value(&Value::Null).len() == 2);
        // SQL Server treats [ ] as a character class even with ESCAPE.
        assert_eq!(condition("n", &Value::Text("a[1]".into()), Op::Contains, Dialect::SqlServer).unwrap(), "\"n\" LIKE '%a![1!]%' ESCAPE '!'");
        assert_eq!(condition("n", &Value::Text("a[1]".into()), Op::Contains, d).unwrap(), "\"n\" LIKE '%a[1]%' ESCAPE '!'");
    }

    #[test]
    fn binary_literals_follow_the_dialect() {
        let b = Value::Blob(vec![0xde, 0xad]);
        assert_eq!(sql_literal(&b, Dialect::Postgres), "'\\xdead'");
        assert_eq!(sql_literal(&b, Dialect::SqlServer), "0xdead");
        assert_eq!(sql_literal(&b, Dialect::Ansi), "X'dead'");
    }

    #[test]
    fn clipboard_text_parses_like_a_spreadsheet_paste() {
        assert_eq!(parse_tsv("a\tb\n1\t2\n"), vec![vec!["a", "b"], vec!["1", "2"]]);
        assert_eq!(parse_tsv("x"), vec![vec!["x"]]);
        assert_eq!(parse_tsv("\"a\tb\"\t\"say \"\"hi\"\"\"\r\nz"), vec![vec!["a\tb", "say \"hi\""], vec!["z"]]);
        assert_eq!(parse_tsv("a\t\tc"), vec![vec!["a", "", "c"]]);
        assert!(parse_tsv("").is_empty());
        // what copy produces comes back as it was
        let rs = rs();
        let text = copy_text(&rs, &[0, 1], &[0, 1], CopyFmt::Tsv, false, None);
        assert_eq!(parse_tsv(&text), vec![vec!["1", "a\tb"], vec!["2", "it's"]]);
    }

    #[test]
    fn filters_combine_with_and() {
        assert_eq!(and_filter("", "a = 1"), "a = 1");
        assert_eq!(and_filter("WHERE x > 2;", "a = 1"), "x > 2 AND a = 1");
        assert_eq!(and_filter("x = 1 OR y = 2", "a = 1"), "(x = 1 OR y = 2) AND a = 1");
        assert_eq!(and_filter("a=1 Or b=2", "c = 3"), "(a=1 Or b=2) AND c = 3");
        assert_eq!(and_filter("x = 1\nor y = 2", "a = 1"), "(x = 1\nor y = 2) AND a = 1");
    }

    #[test]
    fn stats_read_numbers_and_decimal_text() {
        let v = [Value::Int(2), Value::Text("3.5".into()), Value::Null, Value::Text("abc".into()), Value::Float(0.5)];
        let s = stats(&v);
        assert_eq!((s.cells, s.nulls, s.numbers), (5, 1, 3));
        assert_eq!((fmt_num(s.sum), fmt_num(s.min), fmt_num(s.max), fmt_num(s.avg().unwrap())), ("6".into(), "0.5".into(), "3.5".into(), "2".into()));
        assert_eq!(fmt_num(1.23456789), "1.2346");
    }

    #[test]
    fn json_is_indented_only_when_valid() {
        assert_eq!(pretty_json("{\"a\":[1,2,{\"b\":null}],\"c\":\"x,}\"}").unwrap(), "{\n  \"a\": [\n    1,\n    2,\n    {\n      \"b\": null\n    }\n  ],\n  \"c\": \"x,}\"\n}");
        assert_eq!(pretty_json("[]").unwrap(), "[]");
        assert!(pretty_json("{not json}").is_none());
        assert!(pretty_json("{\"a\":1} trailing").is_none());
        assert!(pretty_json("plain").is_none());
    }
}
