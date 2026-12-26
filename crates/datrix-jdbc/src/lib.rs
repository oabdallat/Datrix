//! JDBC driver: runs a small Java sidecar process (needs a JDK on the machine, only when this
//! driver is used) that loads the user's JDBC jars. Talks to it over a line protocol on stdio.

use datrix_core::catalog;
use datrix_core::*;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Instant;


/// Environment variables passed on to the Java sidecar (everything else is dropped).
const ENV_ALLOW: &[&str] = &[
    "SystemRoot", "windir", "PATH", "TEMP", "TMP", "TMPDIR", "HOME", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "XDG_DATA_HOME",
    "JAVA_HOME", "JAVA_TOOL_OPTIONS", "JDK_JAVA_OPTIONS", "_JAVA_OPTIONS", "KRB5CCNAME", "KRB5_CONFIG", "KRB5_KTNAME", "KRB5_CLIENT_KTNAME",
    "SSL_CERT_FILE", "SSL_CERT_DIR", "TNS_ADMIN", "LANG", "LC_ALL", "LD_LIBRARY_PATH", "HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY", "http_proxy", "https_proxy", "no_proxy",
];

/// Longest reply line accepted from the sidecar (a row with huge cells); more is an error, not an allocation.
const MAX_LINE: u64 = 64 * 1024 * 1024;

/// How long the sidecar may take to open the database connection.
const CONNECT_DEADLINE: std::time::Duration = std::time::Duration::from_secs(45);

const SIDECAR_SRC: &str = include_str!("../sidecar/Sidecar.java");
/// The sidecar compiled by build.rs; empty when the build machine had no JDK.
const SIDECAR_JAR: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/sidecar.jar"));

pub struct JdbcDriver;

impl Driver for JdbcDriver {
    fn id(&self) -> &'static str {
        "jdbc"
    }
    fn display_name(&self) -> &'static str {
        "JDBC (generic, needs Java)"
    }
    fn fields(&self) -> Vec<FieldSpec> {
        datrix_core::known_fields("jdbc")
    }
    fn connect(&self, cfg: &ConnectionConfig) -> Result<Box<dyn Connection>> {
        let o = |k: &str| cfg.options.get(k).map(String::as_str).unwrap_or("");
        let dir = dirs_dir().ok_or_else(|| Error::Connect("no user data directory".into()))?;
        std::fs::create_dir_all(&dir).map_err(|e| Error::Connect(e.to_string()))?;
        let java = java_exe(o("java"));
        let mut cmd = Command::new(&java);
        // Only what a JVM needs: tokens and cloud credentials from the user's environment must not reach the
        // JDBC driver (third-party code, run with the database password in hand).
        cmd.env_clear();
        for k in ENV_ALLOW {
            if let Some(v) = std::env::var_os(k) {
                cmd.env(k, v);
            }
        }
        // Precompiled: a Java runtime is enough. Otherwise `java Sidecar.java` compiles it, which needs a JDK.
        let precompiled = !SIDECAR_JAR.is_empty();
        let target = if precompiled { dir.join("Sidecar.jar") } else { dir.join("Sidecar.java") };
        let content: &[u8] = if precompiled { SIDECAR_JAR } else { SIDECAR_SRC.as_bytes() };
        if std::fs::read(&target).map(|b| b != content).unwrap_or(true) {
            std::fs::write(&target, content).map_err(|e| Error::Connect(e.to_string()))?;
        }
        if precompiled {
            cmd.arg("-cp").arg(&target).arg("Sidecar");
        } else {
            cmd.arg(&target);
        }
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| {
            Error::Connect(format!(
                "Java 11 or newer is needed for JDBC drivers, but `{}` could not be started ({e}). Install one from Drivers & plugins (Java runtime), or set its path under Advanced.",
                java.display()
            ))
        })?;
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut conn = Jdbc { child: Arc::new(Mutex::new(child)), stdin: Arc::new(Mutex::new(stdin)), stdout, flavor: catalog::flavor_of(o("url")) };
        // Credentials travel over stdin, never on the command line.
        let stopped = |e: std::io::Error| {
            let hint = if precompiled { "Is `java` version 11 or newer?" } else { "This build runs the sidecar from source, which needs a full JDK 11+ (a JRE is not enough)." };
            Error::Connect(format!("The Java sidecar stopped before connecting. {hint} ({e})"))
        };
        // An unreachable database host otherwise leaves the sidecar (and "Connecting") waiting for ever: kill it after the deadline.
        let (done, rx) = std::sync::mpsc::channel::<()>();
        let (watched, fired) = (conn.child.clone(), Arc::new(std::sync::atomic::AtomicBool::new(false)));
        let flag = fired.clone();
        let dog = std::thread::spawn(move || {
            if rx.recv_timeout(CONNECT_DEADLINE).is_err() {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
                let _ = watched.lock().unwrap_or_else(|e| e.into_inner()).kill();
            }
        });
        let reply = conn
            .send(&["CONNECT", o("url"), o("user"), o("password"), o("driver_class"), o("jars")])
            .and_then(|_| conn.recv());
        let _ = done.send(());
        let _ = dog.join();
        if fired.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Error::Connect(format!("The database did not answer within {}s (is the host reachable?)", CONNECT_DEADLINE.as_secs())));
        }
        let reply = reply.map_err(stopped)?;
        match reply[0].as_str() {
            "OK" => Ok(Box::new(conn)),
            _ => Err(Error::Connect(reply.get(1).cloned().unwrap_or_else(|| "unknown error".into()))),
        }
    }
}

/// The `java` to run: the configured path, else `$JAVA_HOME/bin/java`, else whatever is on PATH.
fn java_exe(configured: &str) -> std::path::PathBuf {
    let configured = configured.trim();
    if !configured.is_empty() && configured != "java" {
        return configured.into();
    }
    std::env::var_os("JAVA_HOME")
        .map(|h| std::path::Path::new(&h).join("bin").join(format!("java{}", std::env::consts::EXE_SUFFIX)))
        .filter(|p| p.exists())
        .unwrap_or_else(|| "java".into())
}

fn dirs_dir() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_DATA_HOME"))
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".local/share")))?;
    Some(base.join("datrix").join("jdbc"))
}

struct Jdbc {
    child: Arc<Mutex<Child>>,
    /// Shared so the canceller can write `CANCEL` while a worker thread is blocked reading rows.
    stdin: Arc<Mutex<ChildStdin>>,
    stdout: BufReader<ChildStdout>,
    /// `sqlserver`, `postgresql`...: picks the catalog queries behind the sidebar (see `objects`).
    flavor: String,
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n").replace('\r', "\\r")
}

/// `None` = SQL NULL.
fn unesc(s: &str) -> Option<String> {
    if s == "\\N" {
        return None;
    }
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

fn send_line(stdin: &Mutex<ChildStdin>, fields: &[&str]) -> std::io::Result<()> {
    let line = fields.iter().map(|f| esc(f)).collect::<Vec<_>>().join("\t");
    let mut w = stdin.lock().unwrap_or_else(|e| e.into_inner());
    writeln!(w, "{line}")?;
    w.flush()
}

/// The sidecar ended, and its connection with it.
fn gone(e: std::io::Error) -> Error {
    Error::Connect(e.to_string())
}

impl Jdbc {
    fn send(&mut self, fields: &[&str]) -> std::io::Result<()> {
        send_line(&self.stdin, fields)
    }

    fn recv(&mut self) -> std::io::Result<Vec<String>> {
        let mut line = String::new();
        let n = std::io::Read::take(&mut self.stdout, MAX_LINE + 1).read_line(&mut line)?;
        if n == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "JDBC sidecar exited"));
        }
        if n as u64 > MAX_LINE {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "the JDBC sidecar sent a line longer than 64 MB"));
        }
        let line = line.trim_end_matches(['\n', '\r']);
        // NULL cells become the sentinel "\u{0}" so callers can tell them from empty strings.
        Ok(line.split('\t').map(|f| unesc(f).unwrap_or_else(|| "\0".into())).collect())
    }

    fn rpc(&mut self, fields: &[&str]) -> Result<Vec<Vec<String>>> {
        self.send(fields).map_err(gone)?;
        let mut out = Vec::new();
        loop {
            let m = self.recv().map_err(gone)?;
            match m[0].as_str() {
                "ERR" => return Err(Error::Query(m.get(1).cloned().unwrap_or_default())),
                "LOST" => return Err(Error::Connect(m.get(1).cloned().unwrap_or_default())),
                "END" => {
                    out.push(m);
                    return Ok(out);
                }
                "AFFECTED" | "OK" => {
                    out.push(m);
                    return Ok(out);
                }
                _ => out.push(m),
            }
        }
    }
}

/// `schema.table`, or the bare name for `public` (like the native PostgreSQL driver) and for schema-less databases.
fn qualify(schema: &str, table: &str) -> TableRef {
    TableRef::new(if schema.eq_ignore_ascii_case("public") { "" } else { schema }, table)
}

fn cell(s: &String) -> Value {
    if s == "\0" { Value::Null } else { Value::Text(s.clone()) }
}

impl Connection for Jdbc {
    fn execute(&mut self, sql: &str, limit: usize) -> Result<ResultSet> {
        collect(|sink| self.stream(sql, limit, sink))
    }

    /// The sidecar sends one line per row as it reads them; rows are grouped into batches here.
    /// Stopping early (sink says break) sends `CANCEL` and drains the rest of the reply.
    fn stream(&mut self, sql: &str, limit: usize, sink: Sink) -> Result<StreamEnd> {
        let start = Instant::now();
        self.send(&["EXEC", &limit.to_string(), sql]).map_err(gone)?;
        let end = |truncated, affected| StreamEnd { affected, elapsed_ms: start.elapsed().as_millis(), truncated };
        let mut batch = Batch::default();
        let (mut sent_any, mut stopped) = (false, false);
        loop {
            let m = self.recv().map_err(gone)?;
            match m[0].as_str() {
                "RS" => batch.columns = m[1..].to_vec(),
                "R" if !stopped => {
                    batch.rows.push(m[1..].iter().map(cell).collect());
                    if batch.rows.len() >= BATCH_ROWS {
                        sent_any = true;
                        stopped = sink(std::mem::take(&mut batch)).is_break();
                        if stopped {
                            let _ = self.send(&["CANCEL"]);
                        }
                    }
                }
                "END" => {
                    let truncated = stopped || m.get(1).map(String::as_str) == Some("1");
                    if !stopped && (!sent_any || !batch.rows.is_empty()) {
                        let _ = sink(batch); // last (or only, possibly empty) batch carries the columns
                    }
                    return Ok(end(truncated, None));
                }
                "AFFECTED" => {
                    let _ = sink(Batch::default());
                    return Ok(end(false, m.get(1).and_then(|n| n.parse().ok())));
                }
                "ERR" if stopped => return Ok(end(true, None)), // the abort we asked for
                "ERR" => return Err(Error::Query(m.get(1).cloned().unwrap_or_default())),
                "LOST" => return Err(Error::Connect(m.get(1).cloned().unwrap_or_default())),
                _ => {}
            }
        }
    }

    fn canceller(&self) -> Option<Canceller> {
        let stdin = self.stdin.clone();
        Some(Arc::new(move || {
            let _ = send_line(&stdin, &["CANCEL"]);
        }))
    }

    fn tables(&mut self) -> Result<Vec<TableInfo>> {
        let mut v: Vec<TableInfo> = self
            .rpc(&["TABLES"])?
            .into_iter()
            .filter(|m| m[0] == "R")
            .map(|m| TableInfo { name: qualify(&m[1], &m[2]), is_view: m[3] == "1" })
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(v)
    }

    /// User schemas (the sidebar nests tables under them), then what the flavor's catalog queries find
    /// (databases, sequences, routines, indexes, triggers, users). Every part is best effort.
    fn objects(&mut self) -> Result<Vec<DbObject>> {
        let schema_name = |s: &str| if s.eq_ignore_ascii_case("public") { "public".to_string() } else { s.to_string() };
        let mut out: Vec<DbObject> = vec![];
        // ClickHouse's "schemas" are its databases, which the Databases folder already lists.
        if self.flavor != "clickhouse" {
            out.extend(self.rpc(&["SCHEMAS"])?.into_iter().filter(|m| m[0] == "R").map(|m| DbObject::new("schema", "", &schema_name(&m[1]), "", "")));
        }
        // The flavor's own catalog (databases, indexes, triggers, tools...) replaces the generic routine list.
        let flavor = self.flavor.clone();
        let found = catalog::list(self, &flavor);
        // Only for flavors with no routine queries of their own. An empty answer from those means "none", and the
        // generic fallback can be very slow: Oracle's getProcedures() took ~6 minutes on an account with no routines.
        let has_routine_queries = catalog::queries(&flavor).iter().any(|(k, _)| matches!(*k, "function" | "procedure"));
        if !has_routine_queries {
            if let Ok(rows) = self.rpc(&["ROUTINES"]) {
                out.extend(rows.into_iter().filter(|m| m[0] == "R").map(|m| DbObject::new(if m[3] == "1" { "procedure" } else { "function" }, &schema_name(&m[1]), &m[2], "", "")));
            }
        }
        out.extend(found);
        catalog::mark_system(&mut out);
        Ok(out)
    }

    fn foreign_keys(&mut self) -> Result<Vec<ForeignKey>> {
        let list = |s: &str| s.split('\u{1f}').map(String::from).collect::<Vec<_>>();
        Ok(self
            .rpc(&["FKS"])?
            .into_iter()
            .filter(|m| m[0] == "R")
            .map(|m| ForeignKey { table: qualify(&m[1], &m[2]), ref_table: qualify(&m[3], &m[4]), columns: list(&m[5]), ref_columns: list(&m[6]) })
            .collect())
    }

    fn columns(&mut self, table: &TableRef) -> Result<Vec<ColumnInfo>> {
        Ok(self
            .rpc(&["COLUMNS", &table.name, table.schema.as_deref().unwrap_or("")])?
            .into_iter()
            .filter(|m| m[0] == "R")
            .map(|m| ColumnInfo { name: m[1].clone(), data_type: m[2].clone(), nullable: m[3] == "1", primary_key: m[4] == "1" })
            .collect())
    }
}

impl Drop for Jdbc {
    fn drop(&mut self) {
        let _ = self.send(&["QUIT"]);
        let mut c = self.child.lock().unwrap_or_else(|e| e.into_inner());
        let _ = c.kill();
        let _ = c.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_qualified_like_the_native_drivers() {
        assert_eq!(qualify("public", "t"), "t".into());
        assert_eq!(qualify("PUBLIC", "T"), "T".into());
        assert_eq!(qualify("", "t"), "t".into());
        assert_eq!(qualify("dbo", "t"), "dbo.t".into());
    }

    #[test]
    fn escaping_roundtrip() {
        let s = "a\tb\nc\\d\re";
        assert_eq!(unesc(&esc(s)).as_deref(), Some(s));
        assert_eq!(unesc("\\N"), None);
        assert_eq!(unesc(&esc("\\N")).as_deref(), Some("\\N"));
    }

    /// Needs Java and the H2 jar (an in-memory database, no server): DATRIX_TEST_H2_JAR=/path/h2.jar,
    /// optionally DATRIX_TEST_JDBC_JAVA. Covers the sidecar, browsing and streaming without Docker.
    #[test]
    fn live_h2_roundtrip() {
        let Ok(jar) = std::env::var("DATRIX_TEST_H2_JAR") else { return };
        let options = [
            ("url", "jdbc:h2:mem:datrix;DB_CLOSE_DELAY=-1".to_string()),
            ("jars", jar),
            ("java", std::env::var("DATRIX_TEST_JDBC_JAVA").unwrap_or_else(|_| "java".into())),
            ("driver_class", "org.h2.Driver".to_string()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        let mut c = JdbcDriver.connect(&ConnectionConfig { name: "t".into(), driver: "jdbc".into(), options }).unwrap();
        c.execute("CREATE TABLE people(id INT PRIMARY KEY, name VARCHAR(20) NOT NULL)", 10).unwrap();
        c.execute("INSERT INTO people VALUES (1, 'ann'), (2, 'bob')", 10).unwrap();
        let rs = c.execute("SELECT id, name FROM people ORDER BY id", 10).unwrap();
        assert_eq!((rs.columns.len(), rs.rows.len()), (2, 2));
        assert!(c.tables().unwrap().iter().any(|t| t.name.to_string().eq_ignore_ascii_case("people")));
        let cols = c.columns(&"PEOPLE".into()).unwrap();
        assert!(cols.iter().any(|x| x.name.eq_ignore_ascii_case("id") && x.primary_key));

        // Schema layout: user schemas only, other schemas' tables qualified, keys and routines listed.
        c.execute("CREATE SCHEMA audit", 1).unwrap();
        c.execute("CREATE TABLE audit.log(id INT PRIMARY KEY, person INT, FOREIGN KEY (person) REFERENCES public.people(id))", 1).unwrap();
        let names: Vec<String> = c.tables().unwrap().into_iter().map(|t| t.name.to_string().to_lowercase()).collect();
        assert!(names.contains(&"people".into()) && names.contains(&"audit.log".into()), "{names:?}");
        // System tables are listed too (the sidebar's switch hides them), always behind their schema.
        assert!(names.iter().any(|n| n.starts_with("information_schema.")), "{names:?}");
        let objs = c.objects().unwrap();
        let schemas: Vec<String> = objs.iter().filter(|o| o.kind == "schema").map(|o| o.name.to_lowercase()).collect();
        assert!(schemas.contains(&"public".into()) && schemas.contains(&"audit".into()) && schemas.contains(&"information_schema".into()), "{schemas:?}");
        assert!(c.columns(&"AUDIT.LOG".into()).unwrap().iter().any(|x| x.name.eq_ignore_ascii_case("id") && x.primary_key));
        let fks = c.foreign_keys().unwrap();
        assert!(fks.iter().any(|f| f.table.to_string().eq_ignore_ascii_case("audit.log") && f.ref_table.to_string().eq_ignore_ascii_case("people") && f.columns == ["PERSON"]), "{fks:?}");

        // A dot in a table's name is part of it, in the default schema and in another one.
        for t in [TableRef::new("", "v1.0_data"), TableRef::new("AUDIT", "v1.0_data")] {
            c.execute(&format!("CREATE TABLE {}(id INT PRIMARY KEY)", Dialect::Ansi.quote_table(&t)), 1).unwrap();
            assert!(c.tables().unwrap().iter().any(|x| x.name == t), "{t:?} is listed");
            assert!(matches!(&c.columns(&t).unwrap()[..], [id] if id.primary_key), "columns of {t:?}");
        }

        let mut sizes = vec![];
        let end = c.stream("SELECT x FROM SYSTEM_RANGE(1, 1200)", 10_000, &mut |b| { sizes.push(b.rows.len()); std::ops::ControlFlow::Continue(()) }).unwrap();
        assert_eq!((sizes.iter().sum::<usize>(), end.truncated), (1200, false));
        let mut got = 0;
        let end = c.stream("SELECT x FROM SYSTEM_RANGE(1, 1200)", 700, &mut |b| { got += b.rows.len(); std::ops::ControlFlow::Continue(()) }).unwrap();
        assert_eq!((got, end.truncated), (700, true));
        assert!(c.execute("SELEKT 1", 1).is_err());
        assert_eq!(c.execute("SELECT 7 AS v", 1).unwrap().rows.len(), 1); // still usable after an error
    }

    /// Every catalog query of a flavor against a real server. DATRIX_TEST_CAT = lines of
    /// `flavor|jdbc url|user|password|jar;jar|driver class`; DATRIX_TEST_JDBC_JAVA = java. Fails on any query error.
    #[test]
    fn live_catalog_queries() {
        let Ok(spec) = std::env::var("DATRIX_TEST_CAT") else { return };
        let java = std::env::var("DATRIX_TEST_JDBC_JAVA").unwrap_or_else(|_| "java".into());
        let mut failures = vec![];
        for line in spec.lines().filter(|l| !l.trim().is_empty()) {
            let f: Vec<&str> = line.split('|').collect();
            let options = [("url", f[1]), ("user", f[2]), ("password", f[3]), ("jars", f[4]), ("driver_class", f[5]), ("java", java.as_str())]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            let cfg = ConnectionConfig { name: "t".into(), driver: "jdbc".into(), options };
            let mut c = match JdbcDriver.connect(&cfg) {
                Ok(c) => c,
                Err(e) => {
                    failures.push(format!("{}: connect failed: {e}", f[0]));
                    continue;
                }
            };
            for (kind, sql) in catalog::queries(f[0]) {
                match c.execute(&sql, 3000) {
                    Ok(rs) if rs.columns.len() == 4 => eprintln!("{:<12} {kind:<12} ok, {} rows", f[0], rs.rows.len()),
                    Ok(rs) => failures.push(format!("{} {kind}: {} columns, want 4", f[0], rs.columns.len())),
                    Err(e) => failures.push(format!("{} {kind}: {e}", f[0])),
                }
            }
            for (name, _, sql) in catalog::tools(f[0]) {
                // A tool the account may not run is hidden by `catalog::list`; only syntax errors are failures.
                match c.execute(sql, 5) {
                    Ok(_) => eprintln!("{:<12} tool {name} ok", f[0]),
                    Err(e) if e.to_string().contains("ORA-00942") || e.to_string().to_lowercase().contains("permission") => eprintln!("{:<12} tool {name} needs a grant", f[0]),
                    Err(e) => failures.push(format!("{} tool {name}: {e}", f[0])),
                }
            }
            let objs = c.objects().unwrap();
            let mut kinds: std::collections::BTreeMap<&str, usize> = Default::default();
            for o in &objs {
                *kinds.entry(o.kind.as_str()).or_default() += 1;
            }
            eprintln!("{:<12} objects(): {kinds:?}", f[0]);
            // A size bar only shows when the size row is named exactly like the table in the list.
            let t0 = Instant::now();
            let tables: Vec<String> = c.tables().unwrap().into_iter().map(|t| t.name.to_string()).collect();
            eprintln!("{:<12} tables(): {} in {} ms", f[0], tables.len(), t0.elapsed().as_millis());
            let sizes: Vec<&DbObject> = objs.iter().filter(|o| o.kind == "tablesize").collect();
            if !sizes.is_empty() && !sizes.iter().any(|o| tables.contains(&o.name)) {
                failures.push(format!("{} tablesize names {:?} match no listed table (e.g. {:?})", f[0], sizes.iter().take(3).map(|o| &o.name).collect::<Vec<_>>(), tables.iter().take(3).collect::<Vec<_>>()));
            }
            // The server ends the session: not the same as a statement that failed.
            let (me, kill) = match f[0] {
                "postgresql" => ("SELECT pg_backend_pid()", "SELECT pg_terminate_backend(#)"),
                "mariadb" => ("SELECT CONNECTION_ID()", "KILL #"),
                "sqlserver" => ("SELECT @@SPID", "KILL #"),
                _ => continue,
            };
            if !matches!(c.execute("SELEC nope", 1), Err(Error::Query(_))) {
                failures.push(format!("{}: an error in the SQL is not a lost connection", f[0]));
            }
            // A server behind this one that cannot be reached: its SQLSTATE is the one of a lost connection.
            if f[0] == "postgresql" {
                c.execute("CREATE EXTENSION IF NOT EXISTS dblink", 1).unwrap();
                let r = c.execute("SELECT * FROM dblink('host=127.0.0.1 port=1', 'SELECT 1') AS t(a int)", 1);
                if !matches!(r, Err(Error::Query(_))) {
                    failures.push(format!("{}: only the other server is gone: {r:?}", f[0]));
                }
            }
            let id = c.execute(me, 1).unwrap().rows[0][0].to_string();
            JdbcDriver.connect(&cfg).unwrap().execute(&kill.replace('#', &id), 1).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(500));
            match c.execute("SELECT 1", 1) {
                Err(Error::Connect(_)) => {}
                r => failures.push(format!("{}: the lost connection was not noticed: {r:?}", f[0])),
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("
"));
    }

    /// Needs a JDK and a JDBC driver. DATRIX_TEST_JDBC_URL (+ _JARS, _JAVA, _CLASS, _USER, _PASSWORD) against PostgreSQL.
    #[test]
    fn live_stream_and_cancel() {
        let Ok(url) = std::env::var("DATRIX_TEST_JDBC_URL") else { return };
        let env = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
        let options = [
            ("url", url),
            ("jars", env("DATRIX_TEST_JDBC_JARS", "")),
            ("java", env("DATRIX_TEST_JDBC_JAVA", "java")),
            ("driver_class", env("DATRIX_TEST_JDBC_CLASS", "org.postgresql.Driver")),
            ("user", env("DATRIX_TEST_JDBC_USER", "postgres")),
            ("password", env("DATRIX_TEST_JDBC_PASSWORD", "datrix")),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        let mut c = JdbcDriver.connect(&ConnectionConfig { name: "t".into(), driver: "jdbc".into(), options }).unwrap();
        let rows = "SELECT g AS n FROM generate_series(1, 1200) g";

        let mut sizes = vec![];
        let end = c.stream(rows, 10_000, &mut |b| { sizes.push(b.rows.len()); std::ops::ControlFlow::Continue(()) }).unwrap();
        assert_eq!((sizes.iter().sum::<usize>(), sizes[0], end.truncated), (1200, BATCH_ROWS, false));

        let mut got = 0;
        let end = c.stream(rows, 700, &mut |b| { got += b.rows.len(); std::ops::ControlFlow::Continue(()) }).unwrap();
        assert_eq!((got, end.truncated), (700, true));

        let mut first = 0;
        let end = c.stream(rows, 10_000, &mut |b| { first = b.rows.len(); std::ops::ControlFlow::Break(()) }).unwrap();
        assert!(end.truncated && first == BATCH_ROWS);

        let mut cols = vec![];
        c.stream("SELECT 1 AS x WHERE false", 10, &mut |b| { cols = b.columns; std::ops::ControlFlow::Continue(()) }).unwrap();
        assert_eq!(cols, ["x"]);

        let cancel = c.canceller().unwrap();
        let t = std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(1500)); cancel(); });
        let t0 = Instant::now();
        let r = c.stream("SELECT pg_sleep(20)", 10, &mut |_| std::ops::ControlFlow::Continue(()));
        t.join().unwrap();
        assert!(r.is_ok() && t0.elapsed().as_secs() < 10, "cancel took {:?}: {r:?}", t0.elapsed());
        assert_eq!(c.execute("SELECT 7 AS v", 1).unwrap().rows.len(), 1); // connection still usable
    }

    /// DATRIX_TEST_DB2 / DATRIX_TEST_ORACLE (`host:port`) with the driver's jar in DATRIX_TEST_DB2_JAR / DATRIX_TEST_ORACLE_JAR.
    fn fetch_servers() -> Vec<(&'static str, ConnectionConfig)> {
        let one = |var: &str, id: &'static str, class: &str, user: &str, url: &dyn Fn(&str) -> String| {
            let hp = std::env::var(var).ok()?;
            let jar = std::env::var(format!("{var}_JAR")).unwrap_or_else(|_| panic!("{var}_JAR is not set"));
            let options = [("url", url(&hp)), ("user", user.into()), ("password", "datrix".into()), ("jars", jar), ("driver_class", class.into()), ("java", "java".into())];
            Some((id, ConnectionConfig { name: "t".into(), driver: "jdbc".into(), options: options.into_iter().map(|(k, v)| (k.to_string(), v)).collect() }))
        };
        [
            one("DATRIX_TEST_DB2", "db2", "com.ibm.db2.jcc.DB2Driver", "db2inst1", &|hp| format!("jdbc:db2://{hp}/datrix")),
            one("DATRIX_TEST_ORACLE", "oracle", "oracle.jdbc.OracleDriver", "system", &|hp| format!("jdbc:oracle:thin:@//{hp}/FREEPDB1")),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    #[test]
    fn live_transaction() {
        for (id, cfg) in fetch_servers() {
            let (mut a, mut b) = (JdbcDriver.connect(&cfg).unwrap(), JdbcDriver.connect(&cfg).unwrap());
            let _ = a.execute("DROP TABLE dx_tx", 1);
            a.execute("CREATE TABLE dx_tx(i INT NOT NULL PRIMARY KEY)", 1).unwrap();
            let mut count = || b.execute("SELECT COUNT(*) FROM dx_tx", 1).unwrap().rows[0][0].to_string();
            for (end, want) in [("ROLLBACK", "0"), (" commit ", "1")] {
                for sql in ["BEGIN", "INSERT INTO dx_tx VALUES (1)", end] {
                    a.execute(sql, 1).unwrap_or_else(|e| panic!("{id} {sql}: {e}"));
                }
                assert_eq!(count(), want, "{id} after {end}");
            }
            a.execute("INSERT INTO dx_tx VALUES (2)", 1).unwrap();
            assert_eq!(count(), "2", "{id}: outside a transaction each statement counts at once");
            a.execute("COMMIT", 1).unwrap(); // without a transaction: nothing to do, no error
            a.execute("DELETE FROM dx_tx", 1).unwrap();
            // The second row fails: the first must go too.
            let p = datrix_application::commands::import_csv::Parsed { columns: vec!["I".into()], rows: vec![vec!["7".into()]; 2], quoted_empty: Default::default() };
            let t = a.tables().unwrap().into_iter().find(|t| t.name.name.eq_ignore_ascii_case("dx_tx")).unwrap().name;
            let r = datrix_application::commands::import_csv::run(a.as_mut(), &t, &p, Dialect::Fetch, false);
            assert!(r.is_err(), "{id}");
            assert_eq!(count(), "0", "{id}: a failed import leaves nothing: {r:?}");
            if id == "oracle" {
                // The rows are refused only by the COMMIT: what is written afterwards must count again.
                let _ = a.execute("DROP TABLE dx_late", 1);
                a.execute("CREATE TABLE dx_late(i INT UNIQUE DEFERRABLE INITIALLY DEFERRED)", 1).unwrap();
                let e = datrix_application::commands::import_csv::run(a.as_mut(), &"DX_LATE".into(), &p, Dialect::Fetch, false).unwrap_err();
                assert!(e.contains("commit failed"), "{e}");
                a.execute("INSERT INTO dx_late VALUES (9)", 1).unwrap();
                assert_eq!(b.execute("SELECT COUNT(*) FROM dx_late", 1).unwrap().rows[0][0].to_string(), "1");
                a.execute("DROP TABLE dx_late", 1).unwrap();
            }
            if id == "db2" {
                b.execute("SET CURRENT LOCK TIMEOUT 2", 1).unwrap();
                a.execute("BEGIN", 1).unwrap();
                a.execute("LOCK TABLE dx_tx IN SHARE MODE", 1).unwrap();
                assert!(b.execute("INSERT INTO dx_tx VALUES (3)", 1).is_err(), "the lock holds");
                a.execute("ROLLBACK", 1).unwrap();
                b.execute("INSERT INTO dx_tx VALUES (3)", 1).unwrap();
            }
            a.execute("DROP TABLE dx_tx", 1).unwrap();
        }
    }
}
