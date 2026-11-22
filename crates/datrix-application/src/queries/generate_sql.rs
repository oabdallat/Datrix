//! Starter statements for a table, shown in a new editor tab and never run automatically.

use datrix_core::{ColumnInfo, Dialect};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Select,
    Count,
    Insert,
    Update,
    Delete,
}

/// `cols` may be empty for [`Kind::Select`] and [`Kind::Count`]. Writes always carry a WHERE so a
/// stray Ctrl+Enter cannot touch every row.
pub fn sql(kind: Kind, table: &str, cols: &[ColumnInfo], d: Dialect) -> String {
    let t = d.quote_table(table);
    let q = |c: &ColumnInfo| d.quote_ident(&c.name);
    let key: Vec<String> = {
        let pk: Vec<_> = cols.iter().filter(|c| c.primary_key).collect();
        let src: Vec<_> = if pk.is_empty() { cols.iter().take(1).collect() } else { pk };
        src.into_iter().map(|c| format!("{} = NULL", q(c))).collect()
    };
    let wh = if key.is_empty() { "<condition>".to_string() } else { key.join("\n  AND ") };
    match kind {
        Kind::Select => format!("{}\n", d.limited(&format!("FROM {t}"), 100)),
        Kind::Count => format!("SELECT COUNT(*)\nFROM {t};\n"),
        Kind::Insert => {
            let names: Vec<_> = cols.iter().map(q).collect();
            format!("INSERT INTO {t} ({})\nVALUES ({});\n", names.join(", "), vec!["NULL"; cols.len()].join(", "))
        }
        Kind::Update => {
            let set: Vec<_> = cols.iter().filter(|c| !c.primary_key).map(|c| format!("{} = NULL", q(c))).collect();
            let set = if set.is_empty() { "<column> = <value>".into() } else { set.join(",\n    ") };
            format!("UPDATE {t}\nSET {set}\nWHERE {wh};\n")
        }
        Kind::Delete => format!("DELETE FROM {t}\nWHERE {wh};\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(n: &str, pk: bool) -> ColumnInfo {
        ColumnInfo { name: n.into(), data_type: "int".into(), nullable: true, primary_key: pk }
    }

    #[test]
    fn templates_are_quoted_and_writes_keep_a_where() {
        let cols = [col("id", true), col("name", false)];
        let d = Dialect::Ansi;
        assert_eq!(sql(Kind::Count, "main.t", &[], d), "SELECT COUNT(*)\nFROM \"main\".\"t\";\n");
        assert_eq!(sql(Kind::Insert, "t", &cols, d), "INSERT INTO \"t\" (\"id\", \"name\")\nVALUES (NULL, NULL);\n");
        assert_eq!(sql(Kind::Update, "t", &cols, d), "UPDATE \"t\"\nSET \"name\" = NULL\nWHERE \"id\" = NULL;\n");
        assert_eq!(sql(Kind::Delete, "t", &[], Dialect::MySql), "DELETE FROM `t`\nWHERE <condition>;\n");
    }
}
