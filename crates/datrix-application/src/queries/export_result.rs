//! Result export: CSV (RFC 4180) and JSON.

use datrix_core::{ResultSet, Value};
use std::fmt::Write;

fn hex(b: &[u8]) -> String {
    b.iter().fold(String::new(), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

/// Spreadsheets run a text cell that starts with one of these as a formula.
const FORMULA_LEAD: [char; 6] = ['=', '+', '-', '@', '\t', '\r'];

/// Prefixes text that a spreadsheet would execute. Numbers (`-5`, `+3.2`) are real numbers, not text, and stay as they are.
fn defuse(s: &str, is_number: bool) -> std::borrow::Cow<'_, str> {
    if !is_number && s.starts_with(FORMULA_LEAD) { format!("'{s}").into() } else { s.into() }
}

/// Decimal text such as `-12.50` (Postgres NUMERIC and MySQL DECIMAL arrive as text): a number, not a formula.
/// Requires a digit at the end so `-inf`, `nan` and `-SUM(A1)` do not count.
fn is_numeric_text(s: &str) -> bool {
    s.ends_with(|c: char| c.is_ascii_digit()) && s.parse::<f64>().is_ok()
}

fn csv_field(out: &mut String, s: &str) {
    if s.contains([',', '"', '\n', '\r']) {
        out.push('"');
        out.push_str(&s.replace('"', "\"\""));
        out.push('"');
    } else {
        out.push_str(s);
    }
}

/// NULL is an empty field; blobs are hex.
pub fn csv(rs: &ResultSet) -> String {
    let mut out = String::new();
    // NULL is an empty field, an empty string is a quoted one, so an import can tell them apart.
    let line = |out: &mut String, cells: &mut dyn Iterator<Item = (String, bool, bool)>| {
        for (i, (c, num, empty_text)) in cells.enumerate() {
            if i > 0 {
                out.push(',');
            }
            if empty_text {
                out.push_str("\"\"");
            } else {
                csv_field(out, &defuse(&c, num));
            }
        }
        out.push_str("\r\n");
    };
    line(&mut out, &mut rs.columns.iter().map(|c| (c.clone(), false, false)));
    for r in &rs.rows {
        line(
            &mut out,
            &mut r.iter().map(|v| match v {
                Value::Null => (String::new(), false, false),
                Value::Blob(b) => (hex(b), false, false),
                Value::Int(_) | Value::Float(_) => (v.to_string(), true, false),
                Value::Text(t) if t.is_empty() => (String::new(), false, true),
                Value::Text(t) if is_numeric_text(t) => (t.clone(), true, false),
                v => (v.to_string(), false, false),
            }),
        );
    }
    out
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

/// An array of objects, one per row. Blobs are hex strings; non-finite floats become null.
pub fn json(rs: &ResultSet) -> String {
    let mut out = String::from("[");
    for (n, r) in rs.rows.iter().enumerate() {
        out.push_str(if n > 0 { ",\n {" } else { "\n {" });
        for (i, (c, v)) in rs.columns.iter().zip(r).enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            json_str(&mut out, c);
            out.push_str(": ");
            match v {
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
    out.push_str("\n]\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ResultSet {
        ResultSet {
            columns: vec!["a".into(), "b,c".into()],
            rows: vec![
                vec![Value::Int(1), Value::Text("he said \"hi\"\nbye".into())],
                vec![Value::Null, Value::Blob(vec![0xde, 0xad])],
                vec![Value::Float(f64::NAN), Value::Float(1.5)],
            ],
            ..Default::default()
        }
    }

    #[test]
    fn csv_quotes_and_nulls() {
        assert_eq!(csv(&sample()), "a,\"b,c\"\r\n1,\"he said \"\"hi\"\"\nbye\"\r\n,dead\r\nNaN,1.5\r\n");
    }

    #[test]
    fn csv_defuses_formulas_but_not_numbers() {
        for lead in ["=1+1", "-1+1", "-SUM(A1)", "-inf", "@SUM(A1)", "\tx", "\rx"] {
            let rs = ResultSet { columns: vec!["c".into()], rows: vec![vec![Value::Text(lead.into())]], ..Default::default() };
            let out = csv(&rs);
            assert!(out.starts_with("c\r\n'") || out.starts_with("c\r\n\"'"), "{lead:?} not defused: {out:?}");
        }
        let rs = ResultSet { columns: vec!["c".into()], rows: vec![vec![Value::Int(-5)], vec![Value::Float(-1.5)]], ..Default::default() };
        assert_eq!(csv(&rs), "c\r\n-5\r\n-1.5\r\n");
        // NUMERIC / DECIMAL columns arrive as text and must round-trip unchanged.
        let rs = ResultSet { columns: vec!["c".into()], rows: vec![vec![Value::Text("-12.50".into())], vec![Value::Text("+3".into())]], ..Default::default() };
        assert_eq!(csv(&rs), "c\r\n-12.50\r\n+3\r\n");
    }

    #[test]
    fn csv_distinguishes_null_from_empty_text() {
        let rs = ResultSet { columns: vec!["a".into(), "b".into()], rows: vec![vec![Value::Null, Value::Text(String::new())]], ..Default::default() };
        assert_eq!(csv(&rs), "a,b\r\n,\"\"\r\n");
    }

    #[test]
    fn json_escapes_and_types() {
        let j = json(&sample());
        assert!(j.contains(r#""a": 1, "b,c": "he said \"hi\"\nbye""#));
        assert!(j.contains(r#""a": null, "b,c": "dead""#));
        assert!(j.contains(r#""a": null, "b,c": 1.5"#));
    }
}
