//! Result export: CSV (RFC 4180) and JSON.

use datrix_core::{ResultSet, Value};
use std::fmt::Write;

fn hex(b: &[u8]) -> String {
    b.iter().fold(String::new(), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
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
    let line = |out: &mut String, cells: &mut dyn Iterator<Item = String>| {
        for (i, c) in cells.enumerate() {
            if i > 0 {
                out.push(',');
            }
            csv_field(out, &c);
        }
        out.push_str("\r\n");
    };
    line(&mut out, &mut rs.columns.iter().cloned());
    for r in &rs.rows {
        line(
            &mut out,
            &mut r.iter().map(|v| match v {
                Value::Null => String::new(),
                Value::Blob(b) => hex(b),
                v => v.to_string(),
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
    fn json_escapes_and_types() {
        let j = json(&sample());
        assert!(j.contains(r#""a": 1, "b,c": "he said \"hi\"\nbye""#));
        assert!(j.contains(r#""a": null, "b,c": "dead""#));
        assert!(j.contains(r#""a": null, "b,c": 1.5"#));
    }
}
