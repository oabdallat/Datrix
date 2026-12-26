//! Generic ODBC driver: reaches any database that ships an ODBC driver, through the OS driver
//! manager (Windows ODBC, unixODBC on Linux/macOS). No JVM needed.

use datrix_core::*;
use odbc_api::handles::{AnyHandle, AsStatementRef, SqlResult, Statement, StatementRef};
use odbc_api::sys::{FreeStmtOption, HStmt, Handle, HandleType, SQLFreeStmt};
use odbc_api::{environment, ColumnDescription, Connection as OdbcConn, ConnectionOptions, Cursor, DataType, Preallocated, ResultSetMetadata};
use std::sync::{Arc, Mutex};
use std::time::Instant;

mod text;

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
        let product = conn.database_management_system_name().unwrap_or_default();
        let begin_is_a_call = product.starts_with("Oracle") || product.starts_with("DB2");
        Ok(Box::new(Odbc { conn, begin_is_a_call, in_tx: false, running: Arc::default() }))
    }
}

struct Odbc {
    conn: OdbcConn<'static>,
    /// Oracle and Db2 know no BEGIN: a transaction is what comes while auto-commit is off.
    begin_is_a_call: bool,
    /// ...and it is off.
    in_tx: bool,
    /// Raw handle (as usize) of the statement being executed, 0 when idle. `SQLCancel` is the one
    /// ODBC call allowed from another thread; the lock keeps it from racing the statement's drop.
    running: Arc<Mutex<usize>>,
}

/// Bytes reserved per cell when fetching rows.
const MAX_CELL: usize = 8192;
/// The same for the names in the driver's lists of tables and columns.
const MAX_NAME: usize = 1024;

fn q(e: odbc_api::Error) -> Error {
    // SQLSTATE class 08: connection exception.
    let lost = matches!(&e, odbc_api::Error::Diagnostics { record, .. } if record.state.0.starts_with(b"08"));
    if lost { Error::Connect(e.to_string()) } else { Error::Query(e.to_string()) }
}

/// Clears the running-statement slot when the statement is about to be freed.
struct Running<'a>(&'a Mutex<usize>);
impl Drop for Running<'_> {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    }
}

/// A borrowed statement whose cursor is closed with `SQLFreeStmt(SQL_CLOSE)`. odbc-api's own borrowed
/// statement sends `SQLCloseCursor`, which fails with 24000 when the driver has already closed the cursor
/// (MariaDB's does after a cancel), and odbc-api then panics in `Drop`, killing the plugin process.
/// `SQL_CLOSE` is a no-op when no cursor is open.
struct Closing<'a>(StatementRef<'a>);
// SAFETY: forwards to the wrapped, valid statement handle.
unsafe impl AnyHandle for Closing<'_> {
    fn as_handle(&self) -> Handle {
        self.0.as_handle()
    }
    fn handle_type(&self) -> HandleType {
        HandleType::Stmt
    }
}
impl Statement for Closing<'_> {
    fn as_sys(&self) -> HStmt {
        self.0.as_sys()
    }
    fn end_cursor_scope(&mut self) -> SqlResult<()> {
        // SAFETY: a valid statement handle; SQL_CLOSE only closes a cursor, if one is open.
        let _ = unsafe { SQLFreeStmt(self.as_sys(), FreeStmtOption::Close) };
        SqlResult::Success(())
    }
}

impl Odbc {
    /// Whether `sql` was BEGIN, or the COMMIT or ROLLBACK that ends it, and has been done.
    fn transaction(&mut self, sql: &str) -> Result<bool> {
        let word = sql.trim().to_ascii_uppercase();
        match word.as_str() {
            "BEGIN" if self.begin_is_a_call => self.conn.set_autocommit(false).map_err(q)?,
            "COMMIT" | "ROLLBACK" if self.in_tx => {
                if word == "COMMIT" { self.conn.commit() } else { self.conn.rollback() }.map_err(q)?;
                self.conn.set_autocommit(true).map_err(q)?;
            }
            _ => return Ok(false),
        }
        self.in_tx = word == "BEGIN";
        Ok(true)
    }

    fn run(&mut self, sql: &str, limit: usize, sink: Sink) -> Result<StreamEnd> {
        let start = Instant::now();
        if self.transaction(sql)? {
            let _ = sink(Batch::default());
            return Ok(StreamEnd { elapsed_ms: start.elapsed().as_millis(), ..Default::default() });
        }
        let running = self.running.clone();
        let mut stmt = self.conn.preallocate().map_err(q)?;
        *running.lock().unwrap_or_else(|e| e.into_inner()) = stmt.as_stmt_ref().as_sys().0 as usize;
        let _clear = Running(&running); // declared after `stmt`, so it drops first
        let end = |truncated, affected| StreamEnd { affected, elapsed_ms: start.elapsed().as_millis(), truncated };
        // SAFETY: `stmt` was just allocated: nothing bound, not prepared.
        let run = unsafe { Preallocated::new(Closing(stmt.as_stmt_ref())) };
        let Some(mut cursor) = run.into_cursor(sql, ()).map_err(q)? else {
            // Statement without a result set. A count the driver can't give stays unknown (`None`):
            // reporting 0 would make a successful single-row write look like it changed nothing.
            // -1 is "unknown" too, and comes as `u32::MAX` from a driver that writes 32 bits of it (IBM's libdb2.so).
            let affected = stmt.row_count().ok().flatten().filter(|n| *n != u32::MAX as usize).map(|n| n as _);
            let _ = sink(Batch::default());
            return Ok(end(false, affected));
        };
        let columns = cursor.column_names().map_err(q)?.collect::<std::result::Result<Vec<_>, _>>().map_err(q)?;
        let mut widths = Vec::with_capacity(columns.len());
        let mut desc = ColumnDescription::default();
        for n in 1..=columns.len() as u16 {
            // Not `col_data_type`: that reads the type as an SQLLEN, and panics on a negative one of 32 bits (Db2's BLOB).
            cursor.describe_col(n, &mut desc).map_err(q)?;
            let width = match (desc.data_type.column_size(), desc.data_type) {
                // Also a negative size, as unsigned: `utf8_len` would overflow.
                (Some(size), _) if size.get() > MAX_CELL => None,
                (_, DataType::Unknown | DataType::Other { .. }) => cursor.col_display_size(n).map_err(q)?,
                (_, t) => t.utf8_len(),
            };
            widths.push((n, width.map_or(MAX_CELL, |w| w.get().min(MAX_CELL))));
        }
        let mut buf = text::buffer(BATCH_ROWS.min(limit.max(1)), widths);
        let mut rows_cursor = cursor.bind_buffer(&mut buf).map_err(q)?;
        let mut first = Some(columns);
        let (mut sent, mut truncated) = (0usize, false);
        while let Some(b) = rows_cursor.fetch().map_err(q)? {
            if sent >= limit {
                truncated = true; // a row exists past the limit
                break;
            }
            let take = b.num_rows().min(limit - sent);
            truncated = take < b.num_rows();
            let rows = (0..take)
                .map(|r| (0..b.num_cols()).map(|c| Ok(b.column(c).str(r)?.map_or(Value::Null, Value::Text))).collect())
                .collect::<Result<Vec<Vec<Value>>>>()?;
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
}

impl Connection for Odbc {
    fn execute(&mut self, sql: &str, limit: usize) -> Result<ResultSet> {
        collect(|sink| self.stream(sql, limit, sink))
    }

    fn stream(&mut self, sql: &str, limit: usize, sink: Sink) -> Result<StreamEnd> {
        let r = self.run(sql, limit, sink);
        match r {
            // Some drivers report it like any other error.
            Err(Error::Query(m)) if self.conn.is_dead().unwrap_or(false) => Err(Error::Connect(m)),
            // Or it is about a connection the server has to another server: then this one still answers (if only with
            // an error: not every database takes this statement).
            Err(Error::Connect(m)) => {
                let lost = matches!(self.run("SELECT 1", 1, &mut |_| std::ops::ControlFlow::Continue(())), Err(Error::Connect(_))) || self.conn.is_dead().unwrap_or(false);
                Err(if lost { Error::Connect(m) } else { Error::Query(m) })
            }
            r => r,
        }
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
        let listing = self.listing()?;
        let mut schemas: Vec<String> = listing.iter().map(|(s, _, _)| s.clone()).filter(|s| !s.is_empty()).collect();
        schemas.sort();
        schemas.dedup();
        let mut out: Vec<DbObject> = schemas.iter().map(|s| DbObject::new("schema", "", if s.eq_ignore_ascii_case("public") { "public" } else { s }, "", "")).collect();
        // What the server calls itself picks the catalog queries (databases, indexes, triggers, sizes, tools...).
        let flavor = self.conn.database_management_system_name().map(|n| datrix_core::catalog::flavor_of_dbms(&n)).unwrap_or_default();
        let mut cat = datrix_core::catalog::list(self, &flavor);
        // Some drivers list only the current database's tables, by bare name (ClickHouse's: no schemas, the
        // database is the ODBC catalog). Its size rows come qualified (`default.t`): match the table list.
        let listed: std::collections::HashSet<String> = listing.iter().map(|(s, t, _)| qualify(s, t).to_string()).collect();
        if let Ok(db) = self.conn.current_catalog() {
            for o in cat.iter_mut().filter(|o| o.kind == "tablesize" && !listed.contains(&o.name)) {
                if let Some(n) = o.name.strip_prefix(&format!("{db}.")).filter(|n| listed.contains(*n)) {
                    o.name = n.to_string();
                }
            }
        }
        out.extend(cat);
        datrix_core::catalog::mark_system(&mut out);
        // Tells the sidebar which database this DSN really is (for its logo and the right admin SQL).
        if !flavor.is_empty() {
            out.push(DbObject::new("product", "", &flavor, "", ""));
        }
        Ok(out)
    }

    fn columns(&mut self, table: &TableRef) -> Result<Vec<ColumnInfo>> {
        // A name without a schema matches in any.
        let (schema, table) = (table.schema.as_deref().unwrap_or(""), table.name.as_str());
        let mut v = Vec::new();
        let cursor = self.conn.preallocate().map_err(q)?.into_columns_cursor("", schema, table, "").map_err(q)?;
        // COLUMN_NAME, TYPE_NAME, NULLABLE
        let mut rows = cursor.bind_buffer(text::buffer(BATCH_ROWS, [(4, MAX_NAME), (6, MAX_NAME), (11, 11)])).map_err(q)?;
        while let Some(b) = rows.fetch().map_err(q)? {
            for r in 0..b.num_rows() {
                let Some(name) = b.column(0).str(r)? else { continue };
                v.push(ColumnInfo {
                    name,
                    data_type: b.column(1).str(r)?.unwrap_or_default(),
                    nullable: b.column(2).get(r)? != Some(b"0"), // SQL_NO_NULLS = 0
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
        let cursor = self.conn.preallocate().map_err(q)?.into_tables_cursor("", "", "", "TABLE,VIEW,SYSTEM TABLE,SYSTEM VIEW").map_err(q)?;
        // TABLE_SCHEM, TABLE_NAME, TABLE_TYPE
        let mut rows = cursor.bind_buffer(text::buffer(BATCH_ROWS, [(2, MAX_NAME), (3, MAX_NAME), (4, MAX_NAME)])).map_err(q)?;
        while let Some(b) = rows.fetch().map_err(q)? {
            for r in 0..b.num_rows() {
                // PostgreSQL's driver files pg_catalog under SYSTEM TABLE; the sidebar hides them unless asked.
                let Some(name) = b.column(1).str(r)? else { continue };
                v.push((b.column(0).str(r)?.unwrap_or_default(), name, b.column(2).get(r)?.is_some_and(|t| t.ends_with(b"VIEW"))));
            }
        }
        Ok(v)
    }
}

/// `schema.table`, or the bare name for `public` and for databases without schemas.
fn qualify(schema: &str, table: &str) -> TableRef {
    TableRef::new(if schema.eq_ignore_ascii_case("public") { "" } else { schema }, table)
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
        assert!(c.tables().unwrap().iter().any(|t| t.name.to_string().to_lowercase().starts_with("datrix_t")));
        assert!(c.execute("SELEC nope", 1).is_err());
    }

    /// SQL Server (LocalDB works): DATRIX_TEST_ODBC_MSSQL="Driver={ODBC Driver 17 for SQL Server};Server=(localdb)\MSSQLLocalDB;Trusted_Connection=yes;"
    #[test]
    fn live_stream_and_cancel() {
        let Ok(cs) = std::env::var("DATRIX_TEST_ODBC_MSSQL") else { return };
        let cfg = ConnectionConfig { name: "t".into(), driver: "odbc".into(), options: [("connection_string".to_string(), cs)].into_iter().collect() };
        let mut c = OdbcDriver.connect(&cfg).unwrap();
        // Layout: no system views, user schemas listed, tables qualified by schema (dbo is not "public").
        c.execute("IF OBJECT_ID('dbo.datrix_lay') IS NULL CREATE TABLE dbo.datrix_lay(id INT PRIMARY KEY)", 1).unwrap();
        let names: Vec<String> = c.tables().unwrap().into_iter().map(|t| t.name.to_string()).collect();
        assert!(names.contains(&"dbo.datrix_lay".to_string()), "{names:?}");
        let objs = c.objects().unwrap();
        assert!(objs.iter().any(|o| o.kind == "schema" && o.name == "dbo"));
        // The server's own schemas are listed too (the sidebar hides them unless asked), plus the flavor's catalog.
        assert!(names.iter().any(|n| n.starts_with("sys.")), "{names:?}");
        assert!(objs.iter().any(|o| o.kind == "database" && o.detail.contains("current")), "no current database");
        assert!(objs.iter().any(|o| o.kind == "tablesize" && o.name == "dbo.datrix_lay"), "no size for the new table");
        assert!(objs.iter().any(|o| o.kind == "tool"));
        assert!(c.columns(&"dbo.datrix_lay".into()).unwrap().iter().any(|x| x.name == "id"));
        c.execute("DROP TABLE dbo.datrix_lay", 1).unwrap();
        streams_and_cancels(&mut c, MSSQL_SERIES, "WAITFOR DELAY '00:00:20'; SELECT 1", "SELECT 7 AS v");
    }

    const MSSQL_SERIES: &str = "SELECT TOP 1200 ROW_NUMBER() OVER (ORDER BY a.object_id) AS n FROM sys.all_objects a CROSS JOIN sys.all_objects b";
    /// 1 200 rows without a CTE (MySQL 5.7 has none) or a FROM-less recursion limit.
    const DIGITS: &str = "SELECT a.i + 10 * b.i + 100 * c.i + 1000 * e.i AS n FROM \
         (SELECT 0 AS i UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9) a, \
         (SELECT 0 AS i UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9) b, \
         (SELECT 0 AS i UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9) c, \
         (SELECT 0 AS i UNION ALL SELECT 1) e WHERE a.i + 10 * b.i + 100 * c.i + 1000 * e.i < 1200";

    /// Any supported server through its own ODBC driver: DATRIX_TEST_ODBC_ANY="<connection string>".
    /// Rows, NULL, limits, write counts, errors, the sidebar catalog, streaming and cancel. The server's
    /// own SQL is used where databases differ (row series, a slow statement, `SELECT 1`, table DDL).
    #[test]
    fn live_any() {
        let Ok(cs) = std::env::var("DATRIX_TEST_ODBC_ANY") else { return };
        let cfg = ConnectionConfig { name: "t".into(), driver: "odbc".into(), options: [("connection_string".to_string(), cs)].into_iter().collect() };
        let mut c = OdbcDriver.connect(&cfg).unwrap();
        let flavor = c.objects().unwrap().into_iter().find(|o| o.kind == "product").map(|o| o.name).unwrap_or_default();
        let (series, slow, one) = match flavor.as_str() {
            "postgresql" => ("SELECT n FROM generate_series(1, 1200) n", "SELECT pg_sleep(30)", "SELECT 1"),
            "mysql" | "mariadb" => (DIGITS, "SELECT SLEEP(30)", "SELECT 1"),
            "sqlserver" => (MSSQL_SERIES, "WAITFOR DELAY '00:00:30'; SELECT 1", "SELECT 1"),
            // A big join, not DBMS_SESSION.SLEEP: on 21c and later a sleeping PL/SQL call ignores the break until it ends.
            "oracle" => ("SELECT level AS n FROM dual CONNECT BY level <= 1200", "SELECT COUNT(*) FROM all_objects a, all_objects b, all_objects c", "SELECT 1 FROM dual"),
            // clickhouse-odbc ignores SQLCancel (the query runs on until its HTTP timeout): no cancel step.
            "clickhouse" => ("SELECT number AS n FROM numbers(1200)", "", "SELECT 1"),
            // A big join, not DBMS_ALERT.SLEEP: Db2 ends that call only when its time is over, cancelled or not.
            "db2" => ("WITH s(n) AS (SELECT 1 FROM sysibm.sysdummy1 UNION ALL SELECT n + 1 FROM s WHERE n < 1200) SELECT n FROM s", "SELECT COUNT(*) FROM syscat.columns a, syscat.columns b, syscat.columns c", "SELECT 1 FROM sysibm.sysdummy1"),
            f => panic!("DBMS name maps to no flavor: {f:?}"),
        };
        let ddl = match flavor.as_str() {
            "clickhouse" => "CREATE TABLE dx_any(id Int32, name Nullable(String)) ENGINE = MergeTree ORDER BY id",
            _ => "CREATE TABLE dx_any(id INT NOT NULL PRIMARY KEY, name VARCHAR(40))",
        };
        let _ = c.execute("DROP TABLE dx_any", 1);
        c.execute(ddl, 1).unwrap();
        for v in ["1, 'it''s'", "2, NULL", "3, 'c'"] {
            c.execute(&format!("INSERT INTO dx_any VALUES ({v})"), 1).unwrap();
        }
        let rs = c.execute("SELECT id, name FROM dx_any ORDER BY id", 100).unwrap();
        assert_eq!(rs.columns.iter().map(|c| c.to_lowercase()).collect::<Vec<_>>(), ["id", "name"]);
        assert_eq!(rs.rows[0], [Value::Text("1".into()), Value::Text("it's".into())], "text and quotes");
        assert_eq!((rs.rows[1][1].clone(), rs.truncated), (Value::Null, false), "NULL");
        let rs = c.execute("SELECT id FROM dx_any ORDER BY id", 2).unwrap();
        assert_eq!((rs.rows.len(), rs.truncated), (2, true), "limit");
        if flavor != "clickhouse" {
            // ClickHouse has no plain UPDATE (mutations are ALTER TABLE ... UPDATE, asynchronous).
            assert_eq!(c.execute("UPDATE dx_any SET name = 'z' WHERE id = 3", 1).unwrap().affected, Some(1), "affected rows");
        }
        if flavor == "db2" {
            // Types with a negative number, lengths of 0, and a NULL in the last row: what a driver with 32-bit lengths gets wrong.
            let sql = "SELECT id, BIGINT(-7), DECIMAL(1.50, 5, 2), CLOB('text'), BLOB('ab'), VARGRAPHIC('gr'), '', CASE WHEN id < 3 THEN 'x' END FROM dx_any ORDER BY id";
            let rows: Vec<Vec<String>> = c.execute(sql, 100).unwrap().rows.iter().map(|r| r.iter().map(|v| v.to_string()).collect()).collect();
            assert_eq!(rows.iter().map(|r| r[0].as_str()).collect::<Vec<_>>(), ["1", "2", "3"], "{rows:?}");
            assert_eq!(rows[0][1..], ["-7", "1.50", "text", "6162", "gr", "", "x"], "{rows:?}");
            assert_eq!((rows[2][1..7].to_vec(), &rows[2][7]), (rows[0][1..7].to_vec(), &Value::Null.to_string()), "{rows:?}");
            // DDL changes no rows: the count is unknown or 0, not -1 read as four billion.
            assert!(c.execute("COMMENT ON TABLE dx_any IS 'x'", 1).unwrap().affected.unwrap_or(0) == 0, "affected rows of DDL");
        }
        assert!(c.execute("SELEKT nonsense", 1).is_err(), "bad SQL must fail");
        assert_eq!(c.execute(one, 1).unwrap().rows.len(), 1, "usable after an error");

        let tables = c.tables().unwrap();
        let t = tables.iter().find(|t| t.name.to_string().to_lowercase().ends_with("dx_any")).unwrap_or_else(|| panic!("dx_any not listed"));
        assert!(c.columns(&t.name).unwrap().iter().any(|x| x.name.eq_ignore_ascii_case("id")), "columns of {}", t.name);
        let objs = c.objects().unwrap();
        let mut kinds: std::collections::BTreeMap<&str, usize> = Default::default();
        for o in &objs {
            *kinds.entry(o.kind.as_str()).or_default() += 1;
        }
        eprintln!("flavor={flavor} tables={} objects={kinds:?}", tables.len());
        assert!(objs.iter().any(|o| o.kind == "database" && o.detail.contains("current")) || flavor == "oracle" || flavor == "db2", "no current database: {kinds:?}");
        assert!(objs.iter().any(|o| o.kind == "tablesize" && o.name == t.name.to_string()), "no size row spelled {:?}", t.name);
        assert!(objs.iter().any(|o| o.kind == "tool"), "no tools: {kinds:?}");
        c.execute("DROP TABLE dx_any", 1).unwrap();

        // A dot in a table's name is part of it.
        let d = Dialect::from_server(&flavor).unwrap_or_default();
        let dotted = d.quote_ident("v1.0_dx");
        let _ = c.execute(&format!("DROP TABLE {dotted}"), 1);
        c.execute(&ddl.replace("dx_any", &dotted), 1).unwrap();
        let t = c.tables().unwrap().into_iter().map(|t| t.name).find(|t| t.name == "v1.0_dx").expect("v1.0_dx is listed");
        assert_eq!(c.columns(&t).unwrap().len(), 2, "columns of {t:?}");
        c.execute(&format!("DROP TABLE {}", d.quote_table(&t)), 1).unwrap();

        streams_and_cancels(&mut c, series, slow, one);

        // A server behind this one that cannot be reached: its SQLSTATE is the one of a lost connection.
        if flavor == "postgresql" {
            c.execute("CREATE EXTENSION IF NOT EXISTS dblink", 1).unwrap();
            let r = c.execute("SELECT * FROM dblink('host=127.0.0.1 port=1', 'SELECT 1') AS t(a int)", 1);
            assert!(matches!(r, Err(Error::Query(_))), "{r:?}");
        }
        // The server ends the session: not the same as a statement that failed.
        let (me, kill) = match flavor.as_str() {
            "postgresql" => ("SELECT pg_backend_pid()", "SELECT pg_terminate_backend"),
            "mysql" | "mariadb" => ("SELECT CONNECTION_ID()", "KILL "),
            "sqlserver" => ("SELECT @@SPID", "KILL "),
            _ => return,
        };
        // Microsoft's driver opens an idle connection again by itself, unless told not to.
        let mut own = cfg.clone();
        if flavor == "sqlserver" {
            own.options.get_mut("connection_string").unwrap().push_str(";ConnectRetryCount=0");
        }
        let mut c = OdbcDriver.connect(&own).unwrap();
        let id = c.execute(me, 1).unwrap().rows[0][0].to_string();
        let sql = if kill.starts_with("SELECT") { format!("{kill}({id})") } else { format!("{kill}{id}") };
        OdbcDriver.connect(&cfg).unwrap().execute(&sql, 1).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let r = c.execute(one, 1);
        assert!(matches!(r, Err(Error::Connect(_))), "{r:?}");
    }

    /// Batched streaming, the row limit, an early stop, column names of an empty result, and a cancel
    /// from another thread that leaves the connection usable.
    fn streams_and_cancels(c: &mut Box<dyn Connection>, series: &str, slow: &str, one: &str) {
        let mut sizes = vec![];
        let end = c.stream(series, 10_000, &mut |b| { sizes.push(b.rows.len()); std::ops::ControlFlow::Continue(()) }).unwrap();
        assert_eq!((sizes.iter().sum::<usize>(), sizes[0] <= BATCH_ROWS, sizes.len() > 1, end.truncated), (1200, true, true, false), "stream: {sizes:?}");

        let mut got = 0;
        let end = c.stream(series, 700, &mut |b| { got += b.rows.len(); std::ops::ControlFlow::Continue(()) }).unwrap();
        assert_eq!((got, end.truncated), (700, true), "stream limit");

        let mut first = 0;
        let end = c.stream(series, 10_000, &mut |b| { first = b.rows.len(); std::ops::ControlFlow::Break(()) }).unwrap();
        assert!(end.truncated && first <= BATCH_ROWS, "early stop");
        assert_eq!(c.execute(one, 1).unwrap().rows.len(), 1, "usable after an early stop");

        let mut cols = vec![];
        c.stream(&format!("SELECT * FROM ({series}) e WHERE 1 = 0"), 10, &mut |b| { cols = b.columns; std::ops::ControlFlow::Continue(()) }).unwrap();
        assert_eq!(cols.iter().map(|c| c.to_lowercase()).collect::<Vec<_>>(), ["n"], "an empty result still has columns");

        if slow.is_empty() {
            return;
        }
        let cancel = c.canceller().unwrap();
        let t = std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(1500)); cancel(); });
        let t0 = Instant::now();
        let r = c.stream(slow, 10, &mut |_| std::ops::ControlFlow::Continue(()));
        t.join().unwrap();
        assert!(t0.elapsed().as_secs() < 15, "cancel took {:?} ({r:?})", t0.elapsed());
        assert_eq!(c.execute(one, 1).unwrap().rows.len(), 1, "usable after cancel");
    }

    /// Same servers as [`live_any`].
    #[test]
    fn live_transaction() {
        let Ok(cs) = std::env::var("DATRIX_TEST_ODBC_ANY") else { return };
        let cfg = ConnectionConfig { name: "t".into(), driver: "odbc".into(), options: [("connection_string".to_string(), cs)].into_iter().collect() };
        let (mut a, mut b) = (OdbcDriver.connect(&cfg).unwrap(), OdbcDriver.connect(&cfg).unwrap());
        if !cfg.options["connection_string"].contains("Oracle") && !cfg.options["connection_string"].contains("DB2") {
            return; // the others know BEGIN themselves
        }
        let _ = a.execute("DROP TABLE dx_odbc_tx", 1);
        a.execute("CREATE TABLE dx_odbc_tx(i INT NOT NULL)", 1).unwrap();
        // (Not a SELECT: IBM's Linux driver reports lengths in 32 bits, which odbc-api refuses.)
        let mut seen = || b.execute("UPDATE dx_odbc_tx SET i = 1", 1).unwrap().affected.unwrap_or(0);
        for (end, want) in [("ROLLBACK", 0), ("COMMIT", 1), ("COMMIT", 2)] {
            for sql in ["BEGIN", "INSERT INTO dx_odbc_tx VALUES (1)", end] {
                a.execute(sql, 1).unwrap_or_else(|e| panic!("{sql}: {e}"));
            }
            assert_eq!(seen(), want, "another connection, after {end}");
        }
        a.execute("INSERT INTO dx_odbc_tx VALUES (1)", 1).unwrap();
        assert_eq!(seen(), 3, "outside a transaction each statement counts at once");
        a.execute("DROP TABLE dx_odbc_tx", 1).unwrap();
    }
}
