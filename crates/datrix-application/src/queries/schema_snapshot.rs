//! Columns of many tables plus every foreign key, for diagrams and other whole-schema views.

use crate::Result;
use datrix_core::{ColumnInfo, Connection, ForeignKey, TableRef};

pub struct Snapshot {
    pub tables: Vec<(TableRef, Vec<ColumnInfo>)>,
    pub fks: Vec<ForeignKey>,
    /// Tables left out because of the cap.
    pub skipped: usize,
}

/// Reads at most `cap` tables; the rest are counted in `skipped`.
pub fn load(conn: &mut dyn Connection, names: &[TableRef], cap: usize) -> Result<Snapshot> {
    let mut tables = vec![];
    for t in names.iter().take(cap) {
        tables.push((t.clone(), conn.columns(t)?));
    }
    let fks = conn.foreign_keys()?;
    Ok(Snapshot { tables, fks, skipped: names.len().saturating_sub(cap) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use datrix_core::{ConnectionConfig, Driver};

    #[test]
    fn caps_tables_and_finds_fks() {
        let cfg = ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
        let mut c = datrix_sqlite::SqliteDriver.connect(&cfg).unwrap();
        c.execute("CREATE TABLE a(id INTEGER PRIMARY KEY)", 1).unwrap();
        c.execute("CREATE TABLE b(id INTEGER PRIMARY KEY, a_id INTEGER REFERENCES a(id))", 1).unwrap();
        let names = vec!["a".into(), "b".into()];
        let s = load(c.as_mut(), &names, 5).unwrap();
        assert_eq!((s.tables.len(), s.fks.len(), s.skipped), (2, 1, 0));
        let s = load(c.as_mut(), &names, 1).unwrap();
        assert_eq!((s.tables.len(), s.skipped), (1, 1));
    }
}
