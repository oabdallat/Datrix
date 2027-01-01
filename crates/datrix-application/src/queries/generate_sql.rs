//! Starter statements for a table, shown in a new editor tab and never run automatically.

use datrix_core::{ColumnInfo, Dialect, TableRef};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Select,
    /// SELECT with every column named.
    SelectColumns,
    Count,
    Insert,
    Update,
    Delete,
    /// INSERT that updates the row when the key exists.
    Upsert,
    /// CREATE TABLE rebuilt from the column list (names, types, nullability, primary key).
    Ddl,
}

/// `cols` may be empty for [`Kind::Select`] and [`Kind::Count`]. Writes always carry a WHERE so a
/// stray Ctrl+Enter cannot touch every row.
pub fn sql(kind: Kind, table: &TableRef, cols: &[ColumnInfo], d: Dialect) -> String {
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
        Kind::SelectColumns => {
            let names: Vec<_> = cols.iter().map(q).collect();
            let list = if names.is_empty() { "*".to_string() } else { names.join(",
       ") };
            format!("{}
", d.limited_cols(&list, &format!("FROM {t}"), 100))
        }
        Kind::Ddl => {
            let mut lines: Vec<String> = cols.iter().map(|c| format!("  {} {}{}", q(c), if c.data_type.is_empty() { "TEXT" } else { &c.data_type }, if c.nullable { "" } else { " NOT NULL" })).collect();
            let pk: Vec<_> = cols.iter().filter(|c| c.primary_key).map(q).collect();
            if !pk.is_empty() {
                lines.push(format!("  PRIMARY KEY ({})", pk.join(", ")));
            }
            format!("CREATE TABLE {t} (
{}
);
", lines.join(",
"))
        }
        Kind::Upsert => {
            let names: Vec<_> = cols.iter().map(q).collect();
            let pk: Vec<_> = cols.iter().filter(|c| c.primary_key).map(q).collect();
            let others: Vec<_> = cols.iter().filter(|c| !c.primary_key).map(q).collect();
            let vals = vec!["NULL"; cols.len()].join(", ");
            let key = if pk.is_empty() { "<key>".to_string() } else { pk.join(", ") };
            match d {
                // No upsert: a ReplacingMergeTree keeps the newest row per sorting key on its own.
                Dialect::ClickHouse => format!("-- ClickHouse has no upsert; on a ReplacingMergeTree this INSERT replaces the row\nINSERT INTO {t} ({})\nVALUES ({vals});\n", names.join(", ")),
                Dialect::MySql => {
                    let set: Vec<_> = others.iter().map(|c| format!("{c} = VALUES({c})")).collect();
                    format!("INSERT INTO {t} ({})
VALUES ({vals})
ON DUPLICATE KEY UPDATE {};
", names.join(", "), if set.is_empty() { format!("{key} = {key}") } else { set.join(", ") })
                }
                Dialect::Ansi | Dialect::Postgres | Dialect::DuckDb => {
                    let set: Vec<_> = others.iter().map(|c| format!("{c} = EXCLUDED.{c}")).collect();
                    let act = if set.is_empty() { "DO NOTHING".to_string() } else { format!("DO UPDATE SET {}", set.join(", ")) };
                    format!("INSERT INTO {t} ({})
VALUES ({vals})
ON CONFLICT ({key}) {act};
", names.join(", "))
                }
                Dialect::SqlServer | Dialect::Fetch => {
                    let on: Vec<_> = if pk.is_empty() { vec!["<key> = <key>".into()] } else { pk.iter().map(|c| format!("t.{c} = s.{c}")).collect() };
                    let set: Vec<_> = others.iter().map(|c| format!("t.{c} = s.{c}")).collect();
                    let srcs: Vec<_> = names.iter().map(|n| format!("s.{n}")).collect();
                    let using = format!("(SELECT {}{}) s", vals.split(", ").zip(&names).map(|(v, n)| format!("{v} AS {n}")).collect::<Vec<_>>().join(", "), if d == Dialect::Fetch { " FROM DUAL" } else { "" });
                    let upd = if set.is_empty() { String::new() } else { format!("
WHEN MATCHED THEN UPDATE SET {}", set.join(", ")) };
                    format!("MERGE INTO {t} t
USING {using}
ON ({}){upd}
WHEN NOT MATCHED THEN INSERT ({}) VALUES ({});
", on.join(" AND "), names.join(", "), srcs.join(", "))
                }
            }
        }
        Kind::Count => format!("SELECT COUNT(*)\nFROM {t};\n"),
        Kind::Insert => {
            let names: Vec<_> = cols.iter().map(q).collect();
            format!("INSERT INTO {t} ({})\nVALUES ({});\n", names.join(", "), vec!["NULL"; cols.len()].join(", "))
        }
        Kind::Update => {
            let set: Vec<_> = cols.iter().filter(|c| !c.primary_key).map(|c| format!("{} = NULL", q(c))).collect();
            let set = if set.is_empty() { "<column> = <value>".into() } else { set.join(",\n    ") };
            if d == Dialect::ClickHouse {
                format!("{};\n", d.update(&t, &set, &wh))
            } else {
                format!("UPDATE {t}\nSET {set}\nWHERE {wh};\n")
            }
        }
        Kind::Delete if d == Dialect::ClickHouse => format!("{};\n", d.delete(&t, &wh)),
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
    fn select_columns_lists_them_in_every_dialect() {
        let cols = [col("id", true), col("name", false)];
        for d in [Dialect::Ansi, Dialect::SqlServer, Dialect::Fetch] {
            let s = sql(Kind::SelectColumns, &"t".into(), &cols, d);
            assert!(s.contains("\"id\"") && !s.contains('*'), "{s}");
        }
        assert!(sql(Kind::SelectColumns, &"t".into(), &cols, Dialect::SqlServer).starts_with("SELECT TOP 100 "));
    }

    #[test]
    fn templates_are_quoted_and_writes_keep_a_where() {
        let cols = [col("id", true), col("name", false)];
        let d = Dialect::Ansi;
        assert_eq!(sql(Kind::Count, &"main.t".into(), &[], d), "SELECT COUNT(*)\nFROM \"main\".\"t\";\n");
        assert_eq!(sql(Kind::Insert, &"t".into(), &cols, d), "INSERT INTO \"t\" (\"id\", \"name\")\nVALUES (NULL, NULL);\n");
        assert_eq!(sql(Kind::Update, &"t".into(), &cols, d), "UPDATE \"t\"\nSET \"name\" = NULL\nWHERE \"id\" = NULL;\n");
        assert_eq!(sql(Kind::Delete, &"t".into(), &[], Dialect::MySql), "DELETE FROM `t`\nWHERE <condition>;\n");
    }
}
