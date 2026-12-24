pub mod copy;

use datrix_core::*;
use rusqlite::types::ValueRef;
use std::time::Instant;

pub struct SqliteDriver;

impl Driver for SqliteDriver {
    fn id(&self) -> &'static str {
        "sqlite"
    }
    fn display_name(&self) -> &'static str {
        "SQLite"
    }
    fn fields(&self) -> Vec<FieldSpec> {
        datrix_core::known_fields("sqlite")
    }
    fn connect(&self, cfg: &ConnectionConfig) -> Result<Box<dyn Connection>> {
        // An empty path is a mistake, not a request for a throwaway database: that must be typed.
        let path = cfg.options.get("path").map(|p| p.trim()).filter(|p| !p.is_empty()).ok_or_else(|| Error::Connect("Database file is empty: pick a file, or type :memory: for a throwaway database".into()))?;
        let conn = rusqlite::Connection::open(path).map_err(|e| Error::Connect(e.to_string()))?;
        Ok(Box::new(SqliteConn(conn)))
    }
}

struct SqliteConn(rusqlite::Connection);

fn q(e: rusqlite::Error) -> Error {
    Error::Query(e.to_string())
}

impl Connection for SqliteConn {
    /// SQLite rolls the whole transaction back when a write is interrupted, and on some errors (disk full).
    fn in_transaction(&self) -> Option<bool> {
        Some(!self.0.is_autocommit())
    }
    fn canceller(&self) -> Option<Canceller> {
        let h = self.0.get_interrupt_handle();
        Some(std::sync::Arc::new(move || h.interrupt()))
    }
    fn execute(&mut self, sql: &str, limit: usize) -> Result<ResultSet> {
        let start = Instant::now();
        let mut stmt = self.0.prepare(sql).map_err(q)?;
        let ncols = stmt.column_count();
        if ncols == 0 {
            let n = stmt.execute([]).map_err(q)?;
            return Ok(ResultSet {
                affected: Some(n as u64),
                elapsed_ms: start.elapsed().as_millis(),
                ..Default::default()
            });
        }
        let columns: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();
        let mut rows = Vec::new();
        let mut truncated = false;
        let mut it = stmt.query([]).map_err(q)?;
        while let Some(r) = it.next().map_err(q)? {
            if rows.len() >= limit {
                truncated = true;
                break;
            }
            let mut row = Vec::with_capacity(ncols);
            for i in 0..ncols {
                row.push(match r.get_ref(i).map_err(q)? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(v) => Value::Int(v),
                    ValueRef::Real(v) => Value::Float(v),
                    ValueRef::Text(t) => Value::Text(String::from_utf8_lossy(t).into_owned()),
                    ValueRef::Blob(b) => Value::Blob(b.to_vec()),
                });
            }
            rows.push(row);
        }
        Ok(ResultSet { columns, rows, affected: None, elapsed_ms: start.elapsed().as_millis(), truncated })
    }

    fn tables(&mut self) -> Result<Vec<TableInfo>> {
        let mut stmt = self
            .0
            .prepare("SELECT name, type FROM sqlite_master WHERE type IN ('table','view') ORDER BY name")
            .map_err(q)?;
        let v = stmt
            .query_map([], |r| Ok(TableInfo { name: TableRef::new("", r.get::<_, String>(0)?), is_view: r.get::<_, String>(1)? == "view" }))
            .map_err(q)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(q)?;
        Ok(v)
    }

    fn objects(&mut self) -> Result<Vec<DbObject>> {
        let mut stmt = self
            .0
            .prepare("SELECT type, name, tbl_name, coalesce(sql, '') FROM sqlite_master WHERE type IN ('index','trigger') AND substr(name, 1, 7) <> 'sqlite_' ORDER BY type, tbl_name, name")
            .map_err(q)?;
        let v = stmt
            .query_map([], |r| Ok(DbObject::new(&r.get::<_, String>(0)?, "", &r.get::<_, String>(1)?, &r.get::<_, String>(2)?, &r.get::<_, String>(3)?)))
            .map_err(q)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(q)?;
        let mut v = v;
        // AUTOINCREMENT counters, which DBeaver lists as sequences. The table only exists once one is used.
        if let Ok(mut st) = self.0.prepare("SELECT name, seq FROM sqlite_sequence ORDER BY name")
            && let Ok(rows) = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        {
            for (name, seq) in rows.flatten() {
                let ddl = format!("SELECT * FROM sqlite_sequence WHERE name = '{}'", name.replace('\'', "''"));
                v.push(DbObject::new("sequence", "", &name, &format!("last {seq}"), &ddl));
            }
        }
        // Bytes per table (its pages, not its indexes) for the sidebar's size bars; needs the dbstat virtual table.
        if let Ok(mut st) = self.0.prepare("SELECT d.name, SUM(d.pgsize) FROM dbstat d JOIN sqlite_master m ON m.name = d.name AND m.type = 'table' GROUP BY d.name")
            && let Ok(rows) = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        {
            for (name, bytes) in rows.flatten() {
                v.push(DbObject::new("tablesize", "", &name, &bytes.to_string(), ""));
            }
        }
        Ok(v)
    }

    fn columns(&mut self, table: &TableRef) -> Result<Vec<ColumnInfo>> {
        // pragma_table_info as a table-valued function lets us bind the name safely.
        let mut stmt = self
            .0
            .prepare("SELECT name, type, \"notnull\", pk FROM pragma_table_info(?1)")
            .map_err(q)?;
        let v = stmt
            .query_map([&table.name], |r| {
                Ok(ColumnInfo {
                    name: r.get(0)?,
                    data_type: r.get(1)?,
                    nullable: r.get::<_, i64>(2)? == 0,
                    primary_key: r.get::<_, i64>(3)? > 0,
                })
            })
            .map_err(q)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(q)?;
        Ok(v)
    }

    fn foreign_keys(&mut self) -> Result<Vec<datrix_core::ForeignKey>> {
        let mut stmt = self
            .0
            .prepare(
                "SELECT m.name, f.id, f.\"table\", f.\"from\", f.\"to\" FROM sqlite_master m, pragma_foreign_key_list(m.name) f \
                 WHERE m.type = 'table' AND substr(m.name, 1, 7) <> 'sqlite_' ORDER BY m.name, f.id, f.seq",
            )
            .map_err(q)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, Option<String>>(4)?))
            })
            .map_err(q)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(q)?;
        let mut out: Vec<(i64, datrix_core::ForeignKey)> = vec![];
        for (table, id, ref_table, from, to) in rows {
            let (table, ref_table) = (TableRef::new("", table), TableRef::new("", ref_table));
            match out.last_mut() {
                Some((i, fk)) if *i == id && fk.table == table => {
                    fk.columns.push(from);
                    fk.ref_columns.extend(to);
                }
                _ => out.push((id, datrix_core::ForeignKey { table, columns: vec![from], ref_table, ref_columns: to.into_iter().collect() })),
            }
        }
        Ok(out.into_iter().map(|(_, k)| k).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> ConnectionConfig {
        ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() }
    }

    #[test]
    fn empty_path_is_an_error_and_sqlite_like_names_are_listed() {
        let none = ConnectionConfig { name: "x".into(), driver: "sqlite".into(), options: Default::default() };
        assert!(SqliteDriver.connect(&none).is_err());
        let mut c = SqliteDriver.connect(&mem()).unwrap();
        c.execute("CREATE TABLE sqlite1(a INT)", 1).unwrap();
        c.execute("CREATE TABLE sqlites(a INT)", 1).unwrap();
        let names: Vec<String> = c.tables().unwrap().into_iter().map(|t| t.name.to_string()).collect();
        assert_eq!(names, ["sqlite1", "sqlites"]);
    }

    #[test]
    fn roundtrip() {
        let mut reg = Registry::default();
        reg.register(Box::new(SqliteDriver));
        let cfg = ConnectionConfig { name: "t".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
        let mut c = reg.connect(&cfg).unwrap();
        c.execute("CREATE TABLE u(id INTEGER PRIMARY KEY, name TEXT NOT NULL)", 100).unwrap();
        assert_eq!(c.execute("INSERT INTO u(name) VALUES ('a'),('b')", 100).unwrap().affected, Some(2));
        let rs = c.execute("SELECT * FROM u ORDER BY id", 1).unwrap();
        assert!(rs.truncated && rs.rows.len() == 1);
        let rs = c.execute("SELECT * FROM u ORDER BY id", 100).unwrap();
        assert_eq!(rs.columns, ["id", "name"]);
        assert_eq!(rs.rows[1][1], Value::Text("b".into()));
        assert_eq!(c.tables().unwrap()[0].name, "u".into());
        let cols = c.columns(&"u".into()).unwrap();
        assert!(cols[0].primary_key && !cols[1].nullable);
    }

    #[test]
    fn table_sizes_are_reported() {
        let mut c = SqliteDriver.connect(&mem()).unwrap();
        c.execute("CREATE TABLE big(id INTEGER PRIMARY KEY, v TEXT)", 1).unwrap();
        c.execute("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 500) INSERT INTO big(v) SELECT hex(randomblob(40)) FROM n", 1).unwrap();
        let size = c.objects().unwrap().into_iter().find(|o| o.kind == "tablesize" && o.name == "big").expect("no size for big");
        assert!(size.detail.parse::<u64>().unwrap() >= 4096, "{}", size.detail);
    }

    #[test]
    fn foreign_keys_grouped() {
        let cfg = ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
        let mut c = SqliteDriver.connect(&cfg).unwrap();
        c.execute("CREATE TABLE p(a INT, b INT, PRIMARY KEY(a,b))", 1).unwrap();
        c.execute("CREATE TABLE q(id INTEGER PRIMARY KEY, pa INT, pb INT, self_id INT REFERENCES q(id), FOREIGN KEY(pa,pb) REFERENCES p(a,b))", 1).unwrap();
        let fks = c.foreign_keys().unwrap();
        assert_eq!(fks.len(), 2, "{fks:?}");
        let composite = fks.iter().find(|k| k.ref_table == "p".into()).unwrap();
        assert_eq!((composite.columns.len(), composite.ref_columns.len()), (2, 2));
        assert!(fks.iter().any(|k| k.table == "q".into() && k.ref_table == "q".into()));
    }
}
