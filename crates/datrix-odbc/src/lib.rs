//! Generic ODBC driver: reaches any database that ships an ODBC driver, through the OS driver
//! manager (Windows ODBC, unixODBC on Linux/macOS). No JVM needed.

use datrix_core::*;
use odbc_api::handles::{AsStatementRef, Statement};
use odbc_api::{buffers::TextRowSet, environment, Connection as OdbcConn, ConnectionOptions, Cursor, ResultSetMetadata};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub struct OdbcDriver;

impl Driver for OdbcDriver {
    fn id(&self) -> &'static str {
        "odbc"
    }
    fn display_name(&self) -> &'static str {
        "ODBC (generic)"
    }
    fn fields(&self) -> Vec<FieldSpec> {
        datrix_core::known_fields("odbc")
    }
    fn connect(&self, cfg: &ConnectionConfig) -> Result<Box<dyn Connection>> {
        let o = |k: &str| cfg.options.get(k).map(String::as_str).unwrap_or("");
        let mut cs = o("connection_string").trim().to_string();
        if !cs.contains('=') {
            cs = format!("DSN={cs}");
        }
        if !cs.ends_with(';') {
            cs.push(';');
        }
        // Brace-escape so a password containing `;` or `}` can't inject extra attributes.
        let esc = |v: &str| format!("{{{}}}", v.replace('}', "}}"));
        if !o("user").is_empty() {
            cs.push_str(&format!("UID={};", esc(o("user"))));
        }
        if !o("password").is_empty() {
            cs.push_str(&format!("PWD={};", esc(o("password"))));
        }
        let env = environment().map_err(|e| Error::Connect(e.to_string()))?;
        let conn = env
            .connect_with_connection_string(&cs, ConnectionOptions::default())
            .map_err(|e| Error::Connect(e.to_string()))?;
        Ok(Box::new(Odbc { conn, running: Arc::default() }))
    }
}

struct Odbc {
    conn: OdbcConn<'static>,
    /// Raw handle (as usize) of the statement being executed, 0 when idle. `SQLCancel` is the one
    /// ODBC call allowed from another thread; the lock keeps it from racing the statement's drop.
    running: Arc<Mutex<usize>>,
}

/// Bytes reserved per cell when fetching rows.
const MAX_CELL: usize = 8192;

fn q(e: impl std::fmt::Display) -> Error {
    Error::Query(e.to_string())
}

/// Clears the running-statement slot when the statement is about to be freed.
struct Running<'a>(&'a Mutex<usize>);
impl Drop for Running<'_> {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    }
}

impl Connection for Odbc {
    fn execute(&mut self, sql: &str, limit: usize) -> Result<ResultSet> {
        collect(|sink| self.stream(sql, limit, sink))
    }

    fn stream(&mut self, sql: &str, limit: usize, sink: Sink) -> Result<StreamEnd> {
        let start = Instant::now();
        let running = self.running.clone();
        let mut stmt = self.conn.preallocate().map_err(q)?;
        *running.lock().unwrap_or_else(|e| e.into_inner()) = stmt.as_stmt_ref().as_sys().0 as usize;
        let _clear = Running(&running); // declared after `stmt`, so it drops first
        let end = |truncated, affected| StreamEnd { affected, elapsed_ms: start.elapsed().as_millis(), truncated };
        let Some(mut cursor) = stmt.execute(sql, ()).map_err(q)? else {
            // Statement without a result set. A count the driver can't give stays unknown (`None`):
            // reporting 0 would make a successful single-row write look like it changed nothing.
            let affected = stmt.row_count().ok().flatten().map(|n| n as _);
            let _ = sink(Batch::default());
            return Ok(end(false, affected));
        };
        let columns = cursor.column_names().map_err(q)?.collect::<std::result::Result<Vec<_>, _>>().map_err(q)?;
        let mut buf = TextRowSet::for_cursor(BATCH_ROWS.min(limit.max(1)), &mut cursor, Some(MAX_CELL)).map_err(q)?;
        let mut rows_cursor = cursor.bind_buffer(&mut buf).map_err(q)?;
        let mut first = Some(columns);
        let (mut sent, mut truncated) = (0usize, false);
        // Fail on a value that does not fit instead of silently handing back its first bytes.
        let fetch_err = |e: odbc_api::Error| match e {
            odbc_api::Error::TooLargeValueForBuffer { .. } => {
                Error::Query(format!("a value is longer than {MAX_CELL} bytes and would be cut off; select SUBSTRING(<column>, 1, n) of it instead"))
            }
            e => q(e),
        };
        while let Some(b) = rows_cursor.fetch_with_truncation_check(true).map_err(fetch_err)? {
            if sent >= limit {
                truncated = true; // a row exists past the limit
                break;
            }
            let take = b.num_rows().min(limit - sent);
            truncated = take < b.num_rows();
            let rows: Vec<Vec<Value>> = (0..take)
                .map(|r| (0..b.num_cols()).map(|c| b.at(c, r).map_or(Value::Null, |v| Value::Text(String::from_utf8_lossy(v).into_owned()))).collect())
                .collect();
            sent += take;
            let cut = sink(Batch { columns: first.take().unwrap_or_default(), rows }).is_break();
            if cut || truncated {
                truncated = true;
                break;
            }
        }
        if let Some(columns) = first {
            let _ = sink(Batch { columns, rows: vec![] }); // empty result still reports its columns
        }
        Ok(end(truncated, None))
    }

    fn canceller(&self) -> Option<Canceller> {
        let running = self.running.clone();
        Some(Arc::new(move || {
            let h = running.lock().unwrap_or_else(|e| e.into_inner());
            if *h != 0 {
                // SAFETY: the slot is cleared (under this lock) before the statement is freed.
                let _ = unsafe { odbc_api::sys::SQLCancel(odbc_api::sys::HStmt(*h as *mut std::ffi::c_void)) };
            }
        }))
    }

    fn tables(&mut self) -> Result<Vec<TableInfo>> {
        let mut v: Vec<TableInfo> = self.listing()?.into_iter().map(|(s, name, is_view)| TableInfo { name: qualify(&s, &name), is_view }).collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(v)
    }

    /// The schemas that hold user tables, so the sidebar nests them like the other drivers.
    fn objects(&mut self) -> Result<Vec<DbObject>> {
        let mut schemas: Vec<String> = self.listing()?.into_iter().map(|(s, _, _)| s).filter(|s| !s.is_empty()).collect();
        schemas.sort();
        schemas.dedup();
        let mut out: Vec<DbObject> = schemas.iter().map(|s| DbObject::new("schema", "", if s.eq_ignore_ascii_case("public") { "public" } else { s }, "", "")).collect();
        // What the server calls itself picks the catalog queries (databases, indexes, triggers, sizes, tools...).
        let flavor = self.conn.database_management_system_name().map(|n| datrix_core::catalog::flavor_of_dbms(&n)).unwrap_or_default();
        out.extend(datrix_core::catalog::list(self, &flavor));
        datrix_core::catalog::mark_system(&mut out);
        // Tells the sidebar which database this DSN really is (for its logo and the right admin SQL).
        if !flavor.is_empty() {
            out.push(DbObject::new("product", "", &flavor, "", ""));
        }
        Ok(out)
    }

    fn columns(&mut self, table: &str) -> Result<Vec<ColumnInfo>> {
        // "schema.table" as listed by `tables`; a bare name matches in any schema.
        let (schema, table) = table.split_once('.').unwrap_or(("", table));
        let mut v = Vec::new();
        for row in self.conn.columns("", schema, table, "").map_err(q)? {
            let row = row.map_err(q)?;
            if let Some(name) = row.column_name.as_str().ok().flatten() {
                v.push(ColumnInfo {
                    name: name.to_string(),
                    data_type: row.type_name.as_str().ok().flatten().unwrap_or("").to_string(),
                    nullable: row.nullable != 0, // SQL_NO_NULLS = 0
                    primary_key: false,
                });
            }
        }
        Ok(v)
    }
}

impl Odbc {
    /// (schema, table, is_view) of every table and view; the sidebar hides the server's own schemas.
    fn listing(&mut self) -> Result<Vec<(String, String, bool)>> {
        let mut v = Vec::new();
        for row in self.conn.tables("", "", "", "TABLE,VIEW,SYSTEM TABLE,SYSTEM VIEW").map_err(q)? {
            let row = row.map_err(q)?;
            let schema = row.schema.as_str().ok().flatten().unwrap_or("").to_string();
            let name = row.table.as_str().ok().flatten();
            if let Some(name) = name {
                // PostgreSQL's driver files pg_catalog under SYSTEM TABLE; the sidebar hides them unless asked.
                v.push((schema, name.to_string(), row.table_type.as_str().ok().flatten().is_some_and(|t| t.ends_with("VIEW"))));
            }
        }
        Ok(v)
    }
}

/// `schema.table`, or the bare name for `public` and for databases without schemas.
fn qualify(schema: &str, table: &str) -> String {
    if schema.is_empty() || schema.eq_ignore_ascii_case("public") { table.to_string() } else { format!("{schema}.{table}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs an ODBC source: DATRIX_TEST_ODBC="<connection string>" and a table `datrix_t(id,name)`.
    #[test]
    fn live_query() {
        let Ok(cs) = std::env::var("DATRIX_TEST_ODBC") else { return };
        let cfg = ConnectionConfig {
            name: "t".into(),
            driver: "odbc".into(),
            options: [("connection_string".to_string(), cs)].into_iter().collect(),
        };
        let mut c = OdbcDriver.connect(&cfg).unwrap();
        let rs = c.execute("SELECT * FROM datrix_t", 1).unwrap();
        assert_eq!(rs.columns.len(), 2);
        assert!(rs.truncated && rs.rows.len() == 1);
        assert!(c.tables().unwrap().iter().any(|t| t.name.to_lowercase().starts_with("datrix_t")));
        assert!(c.execute("SELEC nope", 1).is_err());
    }

    /// Any ODBC server whose driver the DBMS name maps to a catalog flavor (PostgreSQL, MySQL, MariaDB...):
    /// DATRIX_TEST_ODBC_CAT="<connection string>". Checks the sidebar objects the flavor produces.
    #[test]
    fn live_catalog() {
        let Ok(cs) = std::env::var("DATRIX_TEST_ODBC_CAT") else { return };
        let cfg = ConnectionConfig { name: "t".into(), driver: "odbc".into(), options: [("connection_string".to_string(), cs)].into_iter().collect() };
        let mut c = OdbcDriver.connect(&cfg).unwrap();
        let _ = c.execute("DROP TABLE dx_cat", 1);
        c.execute("CREATE TABLE dx_cat(id INT PRIMARY KEY, name VARCHAR(40))", 1).unwrap();
        c.execute("INSERT INTO dx_cat VALUES (1, 'a')", 1).unwrap();
        let tables = c.tables().unwrap();
        let objs = c.objects().unwrap();
        let mut kinds: std::collections::BTreeMap<&str, usize> = Default::default();
        for o in &objs {
            *kinds.entry(o.kind.as_str()).or_default() += 1;
        }
        eprintln!("tables={} objects={kinds:?}", tables.len());
        let t = tables.iter().find(|t| t.name.to_lowercase().ends_with("dx_cat")).unwrap_or_else(|| panic!("dx_cat not listed: {:?}", tables.iter().take(5).map(|t| &t.name).collect::<Vec<_>>()));
        assert!(objs.iter().any(|o| o.kind == "database" && o.detail.contains("current")), "no current database: {kinds:?}");
        assert!(objs.iter().any(|o| o.kind == "tablesize" && o.name == t.name), "no size row spelled {:?}", t.name);
        assert!(objs.iter().any(|o| o.kind == "tool"), "no tools: {kinds:?}");
        assert!(c.columns(&t.name).unwrap().iter().any(|x| x.name.eq_ignore_ascii_case("id")));
        c.execute("DROP TABLE dx_cat", 1).unwrap();
    }

    /// SQL Server (LocalDB works): DATRIX_TEST_ODBC_MSSQL="Driver={ODBC Driver 17 for SQL Server};Server=(localdb)\MSSQLLocalDB;Trusted_Connection=yes;"
    #[test]
    fn live_stream_and_cancel() {
        let Ok(cs) = std::env::var("DATRIX_TEST_ODBC_MSSQL") else { return };
        let cfg = ConnectionConfig { name: "t".into(), driver: "odbc".into(), options: [("connection_string".to_string(), cs)].into_iter().collect() };
        let mut c = OdbcDriver.connect(&cfg).unwrap();
        // Layout: no system views, user schemas listed, tables qualified by schema (dbo is not "public").
        c.execute("IF OBJECT_ID('dbo.datrix_lay') IS NULL CREATE TABLE dbo.datrix_lay(id INT PRIMARY KEY)", 1).unwrap();
        let names: Vec<String> = c.tables().unwrap().into_iter().map(|t| t.name).collect();
        assert!(names.contains(&"dbo.datrix_lay".to_string()), "{names:?}");
        let objs = c.objects().unwrap();
        assert!(objs.iter().any(|o| o.kind == "schema" && o.name == "dbo"));
        // The server's own schemas are listed too (the sidebar hides them unless asked), plus the flavor's catalog.
        assert!(names.iter().any(|n| n.starts_with("sys.")), "{names:?}");
        assert!(objs.iter().any(|o| o.kind == "database" && o.detail.contains("current")), "no current database");
        assert!(objs.iter().any(|o| o.kind == "tablesize" && o.name == "dbo.datrix_lay"), "no size for the new table");
        assert!(objs.iter().any(|o| o.kind == "tool"));
        assert!(c.columns("dbo.datrix_lay").unwrap().iter().any(|x| x.name == "id"));
        c.execute("DROP TABLE dbo.datrix_lay", 1).unwrap();
        let rows = "SELECT TOP 1200 ROW_NUMBER() OVER (ORDER BY a.object_id) AS n FROM sys.all_objects a CROSS JOIN sys.all_objects b";

        let mut sizes = vec![];
        let end = c.stream(rows, 10_000, &mut |b| { sizes.push(b.rows.len()); std::ops::ControlFlow::Continue(()) }).unwrap();
        assert_eq!((sizes.iter().sum::<usize>(), sizes[0] <= BATCH_ROWS, sizes.len() > 1, end.truncated), (1200, true, true, false));

        let mut got = 0;
        let end = c.stream(rows, 700, &mut |b| { got += b.rows.len(); std::ops::ControlFlow::Continue(()) }).unwrap();
        assert_eq!((got, end.truncated), (700, true));

        let mut first = 0;
        let end = c.stream(rows, 10_000, &mut |b| { first = b.rows.len(); std::ops::ControlFlow::Break(()) }).unwrap();
        assert!(end.truncated && first <= BATCH_ROWS);

        // empty result still reports columns; a statement with no result set doesn't fail
        let mut cols = vec![];
        c.stream("SELECT 1 AS x WHERE 1 = 0", 10, &mut |b| { cols = b.columns; std::ops::ControlFlow::Continue(()) }).unwrap();
        assert_eq!(cols, ["x"]);

        // cancel a statement that has produced nothing yet, from another thread
        let cancel = c.canceller().unwrap();
        let t = std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(700)); cancel(); });
        let t0 = Instant::now();
        let r = c.stream("WAITFOR DELAY '00:00:20'; SELECT 1", 10, &mut |_| std::ops::ControlFlow::Continue(()));
        t.join().unwrap();
        assert!(r.is_err() && t0.elapsed().as_secs() < 10, "cancel took {:?}", t0.elapsed());
        assert_eq!(c.execute("SELECT 7 AS v", 1).unwrap().rows.len(), 1); // connection still usable
    }
}
