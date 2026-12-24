mod objects;

use datrix_core::*;
use postgres::{error::{Severity, SqlState}, types::Type, Client, NoTls, SimpleQueryMessage};
use postgres_native_tls::MakeTlsConnector;
use std::time::Instant;

use std::sync::Arc;

/// `"schema"."name"` with embedded quotes doubled: catalog names are not trusted.
fn qualified(schema: &str, name: &str) -> String {
    let q = datrix_core::Dialect::Ansi;
    format!("{}.{}", q.quote_ident(schema), q.quote_ident(name))
}

pub struct PostgresDriver;

impl Driver for PostgresDriver {
    fn id(&self) -> &'static str {
        "postgres"
    }
    fn display_name(&self) -> &'static str {
        "PostgreSQL"
    }
    fn fields(&self) -> Vec<FieldSpec> {
        datrix_core::known_fields("postgres")
    }
    fn connect(&self, cfg: &ConnectionConfig) -> Result<Box<dyn Connection>> {
        let o = |k: &str| cfg.options.get(k).map(String::as_str).unwrap_or("");
        let mut c = postgres::Config::new();
        c.host(o("host")).dbname(o("database")).user(o("user")).password(o("password"));
        c.port(datrix_core::parse_port(o("port"), 5432)?);
        c.connect_timeout(std::time::Duration::from_secs(10));
        let err = |e: &dyn std::error::Error| Error::Connect(chain(e));
        let (client, cancel): (Client, Canceller) = if o("tls") == "off" {
            let client = c.connect(NoTls).map_err(|e| err(&e))?;
            let t = client.cancel_token();
            (client, Arc::new(move || drop(t.cancel_query(NoTls))))
        } else {
            let tls = native_tls::TlsConnector::new().map_err(|e| err(&e))?;
            // The default `Prefer` falls back to plaintext (password included) if the server, or someone
            // in between, answers the TLS request with "no". With TLS on, refuse instead.
            c.ssl_mode(postgres::config::SslMode::Require);
            let client = c.connect(MakeTlsConnector::new(tls.clone())).map_err(|e| {
                let m = chain(&e);
                if m.contains("does not support TLS") {
                    Error::Connect(format!("{m}. The server has no TLS: turn off \"Use TLS\" in this connection if it is a trusted local server, or enable ssl on the server."))
                } else {
                    err(&e)
                }
            })?;
            let t = client.cancel_token();
            (client, Arc::new(move || drop(t.cancel_query(MakeTlsConnector::new(tls.clone())))))
        };
        Ok(Box::new(PgConn(client, cancel)))
    }
}

struct PgConn(Client, Canceller);

fn q(e: postgres::Error) -> Error {
    // A FATAL error (shutdown, idle timeout, terminated by an administrator) ends the session.
    let fatal = e.as_db_error().is_some_and(|d| matches!(d.parsed_severity(), Some(Severity::Fatal | Severity::Panic)));
    // (InvalidInput: the statement could not be put into a message, so nothing was sent.)
    let io = std::error::Error::source(&e).and_then(|s| s.downcast_ref::<std::io::Error>()).is_some_and(|s| s.kind() != std::io::ErrorKind::InvalidInput);
    if fatal || io || e.is_closed() { Error::Connect(chain(&e)) } else { Error::Query(chain(&e)) }
}

/// `postgres::Error` prints just "db error"; the server's message is in its source chain.
fn chain(e: &dyn std::error::Error) -> String {
    let mut m = e.to_string();
    let mut src = e.source();
    if let Some(x) = src.filter(|_| m == "db error") {
        m = x.to_string();
        src = x.source();
    }
    while let Some(x) = src {
        m.push_str(&format!(": {x}"));
        src = x.source();
    }
    m
}

/// A SQL string literal.
fn lit(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn is_select(sql: &str) -> bool {
    let w = sql.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    matches!(w.as_str(), "select" | "with" | "table" | "values")
}

fn convert(ty: Option<&Type>, s: Option<&str>) -> Value {
    let Some(s) = s else { return Value::Null };
    match ty {
        Some(t) if *t == Type::INT2 || *t == Type::INT4 || *t == Type::INT8 => {
            s.parse().map(Value::Int).unwrap_or_else(|_| Value::Text(s.into()))
        }
        Some(t) if *t == Type::FLOAT4 || *t == Type::FLOAT8 => {
            s.parse().map(Value::Float).unwrap_or_else(|_| Value::Text(s.into()))
        }
        // The server writes t and f.
        Some(t) if *t == Type::BOOL => Value::Text(if s == "t" { "true" } else { "false" }.into()),
        _ => Value::Text(s.into()),
    }
}

impl PgConn {
    /// Streams a SELECT through a server-side cursor, `FETCH`ing one batch at a time, so memory use
    /// is bounded by a batch and the consumer can stop at any point. `None` = not cursor-able; `why` has the error, if one said so;
    /// `refused`: because it writes.
    fn select_stream(&mut self, sql: &str, limit: usize, sink: Sink, why: &mut Option<Error>, refused: &mut bool) -> Result<Option<StreamEnd>> {
        let start = Instant::now();
        let stmt = match self.0.prepare(sql) {
            Ok(s) => s,
            Err(e) => {
                *why = Some(q(e));
                return Ok(None);
            }
        };
        let types: Vec<Type> = stmt.columns().iter().map(|c| c.type_().clone()).collect();
        let names: Vec<String> = stmt.columns().iter().map(|c| c.name().to_string()).collect();
        let body = sql.trim().trim_end_matches(';');
        // Inside a transaction the user opened (BEGIN ...), the cursor joins it and is only closed
        // afterwards: starting our own transaction would end theirs with the COMMIT below. In
        // autocommit now() equals the statement's own timestamp; in an explicit transaction it is older.
        // A failed probe means an aborted transaction: let the plain path report the error.
        let in_tx = match self.0.simple_query("SELECT now() <> statement_timestamp()") {
            Ok(m) => m.iter().any(|m| matches!(m, SimpleQueryMessage::Row(r) if r.get(0) == Some("t"))),
            Err(_) => return Ok(None),
        };
        let declare = format!("DECLARE datrix_c NO SCROLL CURSOR FOR {body}");
        if let Err(e) = self.0.simple_query(&if in_tx { declare } else { format!("BEGIN READ ONLY; {declare}") }) {
            *why = Some(q(e));
            if !in_tx {
                let _ = self.0.simple_query("ROLLBACK");
            }
            return Ok(None);
        }
        // `Ok(None)` = the cursor path cannot run this statement; the plain path takes over.
        let mut header = Some(names);
        // Read to its end or to the limit, not stopped by the consumer.
        let mut finished = false;
        let result = (|| -> Result<Option<bool>> {
            let mut sent = 0;
            loop {
                // one row past the limit tells us whether the result was cut short
                let want = BATCH_ROWS.min(limit + 1 - sent);
                let msgs = match self.0.simple_query(&format!("FETCH FORWARD {want} FROM datrix_c")) {
                    Ok(m) => m,
                    // `SELECT nextval(..)` and friends: planning in the read-only cursor transaction succeeds,
                    // the first FETCH is what refuses. Nothing was sent yet, so retry without the cursor.
                    Err(e) if header.is_some() && e.code() == Some(&SqlState::READ_ONLY_SQL_TRANSACTION) => {
                        *why = Some(q(e));
                        *refused = true;
                        return Ok(None);
                    }
                    Err(e) => return Err(q(e)),
                };
                if let Some(columns) = header.take() {
                    if sink(Batch { columns, rows: vec![] }).is_break() {
                        return Ok(Some(true));
                    }
                }
                let mut rows: Vec<Vec<Value>> = msgs
                    .into_iter()
                    .filter_map(|m| match m {
                        SimpleQueryMessage::Row(r) => Some((0..r.len()).map(|i| convert(types.get(i), r.get(i))).collect()),
                        _ => None,
                    })
                    .collect();
                let got = rows.len();
                let over = sent + got > limit;
                rows.truncate(limit - sent);
                sent += rows.len();
                if !rows.is_empty() && sink(Batch { columns: vec![], rows }).is_break() {
                    return Ok(Some(true));
                }
                if over || got < want {
                    finished = true;
                    return Ok(Some(over));
                }
            }
        })();
        let mut affected = None;
        let result = if in_tx {
            let _ = self.0.simple_query("CLOSE datrix_c");
            result
        } else {
            let result = result.and_then(|cut| match cut {
                Some(over) if finished => self.commit_select(over).map(|moved| {
                    affected = moved.map(|n| n + limit as u64 + 1);
                    cut
                }),
                _ => Ok(cut),
            });
            if !finished || result.is_err() {
                let _ = self.0.simple_query("ROLLBACK");
            }
            result
        };
        Ok(result?.map(|truncated| StreamEnd { affected, elapsed_ms: start.elapsed().as_millis(), truncated }))
    }

    /// Ends the cursor's transaction and keeps what the SELECT did: read-only still allows `set_config`, `pg_notify`,
    /// writes to temporary tables and, before PostgreSQL 16, large objects.
    ///
    /// shortcut: cut at the row limit, a SELECT is run to its end only if it wrote (has a transaction id), so
    /// `pg_notify` and `set_config` stop at the limit; skip the cursor for them if someone needs more.
    ///
    /// Returns how many rows were left when it had to run on.
    fn commit_select(&mut self, cut: bool) -> Result<Option<u64>> {
        // Servers without this function (before 10) answer with an error, which undoes the transaction as a stop does.
        let wrote = cut
            && self.0.simple_query("SELECT txid_current_if_assigned()").is_ok_and(|m| m.iter().any(|m| matches!(m, SimpleQueryMessage::Row(r) if r.get(0).is_some())));
        let mut left = None;
        if wrote {
            let moved = self.0.simple_query("MOVE FORWARD ALL FROM datrix_c").map_err(q)?;
            left = moved.iter().find_map(|m| if let SimpleQueryMessage::CommandComplete(n) = m { Some(*n) } else { None });
        }
        self.0.simple_query("COMMIT").map(|_| left).map_err(q)
    }

    /// Everything that is not a plain SELECT (DDL, DML, multi-statement): buffered. `writes`: it is a SELECT that does.
    fn run_simple(&mut self, sql: &str, limit: usize, writes: bool) -> std::result::Result<ResultSet, postgres::Error> {
        let start = Instant::now();
        let mut rs = ResultSet::default();
        for m in self.0.simple_query(sql)? {
            match m {
                SimpleQueryMessage::Row(r) => {
                    if rs.columns.is_empty() {
                        rs.columns = r.columns().iter().map(|c| c.name().to_string()).collect();
                    }
                    if rs.rows.len() < limit {
                        rs.rows.push((0..r.len()).map(|i| convert(None, r.get(i))).collect());
                    } else {
                        rs.truncated = true;
                    }
                }
                SimpleQueryMessage::CommandComplete(n) if rs.columns.is_empty() || (writes && rs.truncated) => {
                    rs.affected = Some(n);
                }
                _ => {}
            }
        }
        rs.elapsed_ms = start.elapsed().as_millis();
        Ok(rs)
    }
}

impl Connection for PgConn {
    fn execute(&mut self, sql: &str, limit: usize) -> Result<ResultSet> {
        collect(|sink| self.stream(sql, limit, sink))
    }

    fn stream(&mut self, sql: &str, limit: usize, sink: Sink) -> Result<StreamEnd> {
        let (mut why, mut refused) = (None, false);
        if is_select(sql) {
            if let Some(end) = self.select_stream(sql, limit, sink, &mut why, &mut refused)? {
                return Ok(end);
            }
        }
        let rs = self.run_simple(sql, limit, refused).map_err(|e| match why {
            // The failed attempt above ended the open transaction, and its error is the one that says why.
            Some(first) if matches!(first, Error::Connect(_)) || e.code() == Some(&SqlState::IN_FAILED_SQL_TRANSACTION) => first,
            _ => q(e),
        })?;
        Ok(emit(rs, sink))
    }

    fn canceller(&self) -> Option<Canceller> {
        Some(self.1.clone())
    }

    fn tables(&mut self) -> Result<Vec<TableInfo>> {
        let rows = self
            .0
            .query(
                "SELECT table_schema, table_name, table_type FROM information_schema.tables \
                 WHERE table_schema NOT LIKE 'pg\\_toast%' AND table_schema NOT LIKE 'pg\\_temp\\_%' \
                 ORDER BY table_schema, table_name",
                &[],
            )
            .map_err(q)?;
        Ok(rows
            .iter()
            .map(|r| {
                let (s, n, t): (String, String, String) = (r.get(0), r.get(1), r.get(2));
                TableInfo { name: TableRef::new(&s, n), is_view: t == "VIEW" }
            })
            .collect())
    }

    fn objects(&mut self) -> Result<Vec<DbObject>> {
        Ok(objects::read(&mut self.0))
    }

    fn columns(&mut self, table: &TableRef) -> Result<Vec<ColumnInfo>> {
        let schema = table.schema.as_deref().unwrap_or("public");
        let rows = self
            .0
            .query(
                "SELECT c.column_name, c.data_type, c.is_nullable = 'YES', \
                   EXISTS (SELECT 1 FROM information_schema.table_constraints tc \
                     JOIN information_schema.key_column_usage k USING (constraint_name, table_schema, table_name) \
                     WHERE tc.constraint_type = 'PRIMARY KEY' AND tc.table_schema = c.table_schema \
                       AND tc.table_name = c.table_name AND k.column_name = c.column_name) \
                 FROM information_schema.columns c WHERE c.table_schema = $1 AND c.table_name = $2 \
                 ORDER BY c.ordinal_position",
                &[&schema, &table.name],
            )
            .map_err(q)?;
        Ok(rows
            .iter()
            .map(|r| ColumnInfo { name: r.get(0), data_type: r.get(1), nullable: r.get(2), primary_key: r.get(3) })
            .collect())
    }

    fn foreign_keys(&mut self) -> Result<Vec<datrix_core::ForeignKey>> {
        let cols = |rel: &str, keys: &str| {
            format!(
                "ARRAY(SELECT a.attname::text FROM unnest(k.{keys}) WITH ORDINALITY u(n, o) \
                 JOIN pg_attribute a ON a.attrelid = k.{rel} AND a.attnum = u.n ORDER BY u.o)"
            )
        };
        let sql = format!(
            "SELECT cn.nspname::text, c.relname::text, rn.nspname::text, r.relname::text, {}, {} \
             FROM pg_constraint k \
             JOIN pg_class c ON c.oid = k.conrelid JOIN pg_namespace cn ON cn.oid = c.relnamespace \
             JOIN pg_class r ON r.oid = k.confrelid JOIN pg_namespace rn ON rn.oid = r.relnamespace \
             WHERE k.contype = 'f' AND cn.nspname NOT IN ('pg_catalog', 'information_schema') \
             ORDER BY 1, 2, k.conname",
            cols("conrelid", "conkey"),
            cols("confrelid", "confkey")
        );
        let name = |s: &str, n: &str| TableRef::new(s, n);
        Ok(self
            .0
            .query(&sql, &[])
            .map_err(q)?
            .iter()
            .map(|r| datrix_core::ForeignKey {
                table: name(r.get(0), r.get(1)),
                ref_table: name(r.get(2), r.get(3)),
                columns: r.get(4),
                ref_columns: r.get(5),
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs a server: DATRIX_TEST_PG="host:port" (password `datrix`, TLS off).
    #[test]
    fn live_roundtrip() {
        let Ok(hp) = std::env::var("DATRIX_TEST_PG") else { return };
        let (h, p) = hp.split_once(':').unwrap();
        let cfg = ConnectionConfig {
            name: "t".into(),
            driver: "postgres".into(),
            options: [("host", h), ("port", p), ("database", "datrix"), ("user", "postgres"), ("password", "datrix"), ("tls", "off")]
                .into_iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
        };
        let mut c = PostgresDriver.connect(&cfg).unwrap();
        let e = c.execute("SELECT * FROM no_such_table", 1).unwrap_err().to_string();
        assert!(e.starts_with("ERROR: relation"), "{e}");
        assert_eq!(c.execute("SELECT 1 = 1, 1 = 2", 1).unwrap().rows[0], [Value::Text("true".into()), Value::Text("false".into())]);
        c.execute("DROP TABLE IF EXISTS t_dx; CREATE TABLE t_dx(id int primary key, n text)", 10).unwrap();
        assert_eq!(c.execute("INSERT INTO t_dx SELECT g, 'x'||g FROM generate_series(1,50) g", 10).unwrap().affected, Some(50));
        let rs = c.execute("SELECT * FROM t_dx ORDER BY id", 10).unwrap();
        assert!(rs.truncated && rs.rows.len() == 10 && rs.rows[0][0] == Value::Int(1));
        assert!(c.tables().unwrap().iter().any(|t| t.name == "t_dx".into()));
        assert!(c.columns(&"t_dx".into()).unwrap()[0].primary_key);
        assert!(c.execute("SELECT nope", 10).is_err());
        c.execute("DROP TABLE t_dx", 10).unwrap();
    }

    /// A SELECT inside the user's own transaction must not end it.
    #[test]
    fn live_select_keeps_open_transaction() {
        let Ok(hp) = std::env::var("DATRIX_TEST_PG") else { return };
        let (h, p) = hp.split_once(':').unwrap();
        let cfg = ConnectionConfig {
            name: "t".into(),
            driver: "postgres".into(),
            options: [("host", h), ("port", p), ("database", "datrix"), ("user", "postgres"), ("password", "datrix"), ("tls", "off")]
                .into_iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
        };
        let mut c = PostgresDriver.connect(&cfg).unwrap();
        c.execute("DROP TABLE IF EXISTS t_tx; CREATE TABLE t_tx(id int)", 10).unwrap();
        c.execute("BEGIN", 10).unwrap();
        c.execute("INSERT INTO t_tx VALUES (1)", 10).unwrap();
        assert_eq!(c.execute("SELECT * FROM t_tx", 10).unwrap().rows.len(), 1);
        c.execute("COMMIT", 10).unwrap();
        assert_eq!(c.execute("SELECT * FROM t_tx", 10).unwrap().rows.len(), 1, "the insert survived the SELECT");
        c.execute("BEGIN", 10).unwrap();
        let e = c.execute("SELECT * FROM no_such_table", 10).unwrap_err().to_string();
        assert!(e.contains("no_such_table"), "{e}");
        c.execute("ROLLBACK", 10).unwrap();
        c.execute("DROP TABLE t_tx", 10).unwrap();
    }

    /// `SELECT nextval()` cannot run in the read-only cursor transaction; it must fall back, not fail.
    #[test]
    fn live_select_with_side_effects() {
        let Ok(hp) = std::env::var("DATRIX_TEST_PG") else { return };
        let (h, p) = hp.split_once(':').unwrap();
        let cfg = ConnectionConfig {
            name: "t".into(),
            driver: "postgres".into(),
            options: [("host", h), ("port", p), ("database", "datrix"), ("user", "postgres"), ("password", "datrix"), ("tls", "off")]
                .into_iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
        };
        let mut c = PostgresDriver.connect(&cfg).unwrap();
        c.execute("DROP SEQUENCE IF EXISTS s_dx; CREATE SEQUENCE s_dx", 10).unwrap();
        let rs = c.execute("SELECT nextval('s_dx') AS n", 10).unwrap();
        assert_eq!((rs.columns.len(), rs.rows.len()), (1, 1));
        assert_eq!(rs.rows[0][0].to_string(), "1");
        c.execute("DROP SEQUENCE s_dx", 10).unwrap();
    }

    /// What a SELECT did must stay done, also where the server allows it in the read-only cursor transaction: large
    /// objects before PostgreSQL 16, settings, notifications and temporary tables in every version.
    #[test]
    fn live_select_effects_are_kept() {
        let Ok(hp) = std::env::var("DATRIX_TEST_PG") else { return };
        let (h, p) = hp.split_once(':').unwrap();
        let cfg = ConnectionConfig {
            name: "t".into(),
            driver: "postgres".into(),
            options: [("host", h), ("port", p), ("database", "datrix"), ("user", "postgres"), ("password", "datrix"), ("tls", "off")]
                .into_iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
        };
        let mut c = PostgresDriver.connect(&cfg).unwrap();
        let one = |c: &mut Box<dyn Connection>, sql: &str| c.execute(sql, 10).unwrap().rows[0][0].to_string();
        let clean = "DO $$ BEGIN PERFORM lo_unlink(oid) FROM pg_largeobject_metadata WHERE oid BETWEEN 424200 AND 424299; END $$";
        c.execute(clean, 10).unwrap();

        c.execute("SELECT lo_from_bytea(424200, 'x')", 10).unwrap();
        assert_eq!(one(&mut c, "SELECT count(*) FROM pg_largeobject_metadata WHERE oid = 424200"), "1", "lo_from_bytea");
        c.execute("SELECT lo_put(424200, 0, 'yz')", 10).unwrap();
        assert_eq!(one(&mut c, "SELECT convert_from(lo_get(424200), 'UTF8')"), "yz", "lo_put");
        c.execute("SELECT lo_unlink(424200)", 10).unwrap();
        assert_eq!(one(&mut c, "SELECT count(*) FROM pg_largeobject_metadata WHERE oid = 424200"), "0", "lo_unlink");

        c.execute("SELECT set_config('datrix.kept', 'yes', false)", 10).unwrap();
        assert_eq!(one(&mut c, "SELECT current_setting('datrix.kept', true)"), "yes", "set_config");

        c.execute("CREATE TEMP TABLE kept(i int)", 10).unwrap();
        c.execute("CREATE FUNCTION pg_temp.keep(i int) RETURNS int LANGUAGE sql AS 'INSERT INTO kept VALUES (i) RETURNING i'", 10).unwrap();
        c.execute("SELECT pg_temp.keep(1)", 10).unwrap();
        assert_eq!(one(&mut c, "SELECT count(*) FROM kept"), "1", "temporary table");

        // More rows than the limit: every row's effect counts, not only those of the rows shown.
        let rs = c.execute("SELECT lo_create(424200 + g) FROM generate_series(1, 50) g", 10).unwrap();
        assert!(rs.truncated && rs.rows.len() == 10);
        assert_eq!(one(&mut c, "SELECT count(*) FROM pg_largeobject_metadata WHERE oid BETWEEN 424200 AND 424299"), "50", "past the limit");
        // Such a result says that it changed something: running it again for more rows would do it all once more.
        let cut = |c: &mut Box<dyn Connection>, sql: &str| c.execute(sql, 10).map(|r| (r.truncated, r.affected)).unwrap();
        c.execute(clean, 10).unwrap();
        assert_eq!(cut(&mut c, "SELECT lo_create(424200 + g) FROM generate_series(1, 50) g"), (true, Some(50)));
        assert_eq!(cut(&mut c, "SELECT pg_temp.keep(9) FROM generate_series(1, 50) g"), (true, Some(50)));
        c.execute("DELETE FROM kept WHERE i = 9", 10).unwrap();
        c.execute("DROP SEQUENCE IF EXISTS s_kept", 10).unwrap();
        c.execute("CREATE SEQUENCE s_kept", 10).unwrap();
        assert_eq!(cut(&mut c, "SELECT nextval('s_kept') FROM generate_series(1, 50) g"), (true, Some(50)), "refused by the cursor");
        c.execute("DROP SEQUENCE s_kept", 10).unwrap();
        assert_eq!(cut(&mut c, "SELECT g FROM generate_series(1, 50) g"), (true, None), "a plain read");
        // A failure past the limit undoes the statement, so it must not look like a success.
        c.execute(clean, 10).unwrap();
        assert!(c.execute("SELECT lo_create(424200 + g), 1 / (30 - g) FROM generate_series(1, 50) g", 10).is_err());
        assert_eq!(one(&mut c, "SELECT count(*) FROM pg_largeobject_metadata WHERE oid BETWEEN 424200 AND 424299"), "0", "failed past the limit");
        // The error left no transaction open.
        assert_eq!(one(&mut c, "SHOW transaction_read_only"), "off");
        // Stopped by the consumer: undone, also with no transaction left open.
        c.stream("SELECT pg_temp.keep(g) FROM generate_series(1, 2000) g", 5000, &mut |_| std::ops::ControlFlow::Break(())).unwrap();
        assert_eq!(one(&mut c, "SHOW transaction_read_only"), "off");
        assert_eq!(one(&mut c, "SELECT count(*) FROM kept"), "1", "stopped");
    }

    /// Every sidebar kind a PostgreSQL server can show appears, and table sizes use the table list's spelling.
    #[test]
    fn live_navigator_objects() {
        let Ok(hp) = std::env::var("DATRIX_TEST_PG") else { return };
        let (h, p) = hp.split_once(':').unwrap();
        let cfg = ConnectionConfig {
            name: "t".into(),
            driver: "postgres".into(),
            options: [("host", h), ("port", p), ("database", "datrix"), ("user", "postgres"), ("password", "datrix"), ("tls", "off")]
                .into_iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
        };
        let mut c = PostgresDriver.connect(&cfg).unwrap();
        for sql in [
            "DROP SCHEMA IF EXISTS nav CASCADE",
            "CREATE SCHEMA nav",
            "CREATE TABLE nav.t(id serial primary key, n text)",
            "CREATE INDEX nav_ix ON nav.t(n)",
            "CREATE VIEW nav.v AS SELECT * FROM nav.t",
            "CREATE MATERIALIZED VIEW nav.mv AS SELECT * FROM nav.t",
            "CREATE SEQUENCE nav.s",
            "CREATE TYPE nav.mood AS ENUM ('a','b')",
            "CREATE FUNCTION nav.f() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END $$",
            "CREATE TRIGGER nav_trg BEFORE INSERT ON nav.t FOR EACH ROW EXECUTE FUNCTION nav.f()",
            "CREATE AGGREGATE nav.agg(int) (sfunc = int4pl, stype = int4)",
            "CREATE EXTENSION IF NOT EXISTS file_fdw",
            "CREATE SERVER IF NOT EXISTS nav_srv FOREIGN DATA WRAPPER file_fdw",
            "CREATE FOREIGN TABLE nav.ft(x text) SERVER nav_srv OPTIONS (filename '/etc/hostname')",
        ] {
            c.execute(sql, 1).unwrap_or_else(|e| panic!("{sql}: {e}"));
        }
        let objs = c.objects().unwrap();
        for kind in ["database", "schema", "matview", "sequence", "datatype", "function", "index", "trigger", "foreigntable", "aggregate", "role", "extension", "tablesize", "tool", "sys"] {
            assert!(objs.iter().any(|o| o.kind == kind), "no {kind}");
        }
        assert!(objs.iter().any(|o| o.kind == "tablesize" && o.name == "nav.t" && o.detail.parse::<u64>().unwrap() > 0), "size of nav.t");
        assert!(c.tables().unwrap().iter().any(|t| t.name == "nav.t".into()) && c.tables().unwrap().iter().any(|t| t.name.schema.as_deref() == Some("pg_catalog")), "system tables are listed for the toggle");
        c.execute("DROP SCHEMA nav CASCADE", 1).unwrap();
    }

    #[test]
    fn live_foreign_keys() {
        let Ok(hp) = std::env::var("DATRIX_TEST_PG") else { return };
        let (h, p) = hp.split_once(':').unwrap();
        let cfg = ConnectionConfig {
            name: "t".into(),
            driver: "postgres".into(),
            options: [("host", h), ("port", p), ("database", "datrix"), ("user", "postgres"), ("password", "datrix"), ("tls", "off")]
                .into_iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
        };
        let mut c = PostgresDriver.connect(&cfg).unwrap();
        for t in ["fk_c", "fk_p"] {
            c.execute(&format!("DROP TABLE IF EXISTS {t}"), 1).unwrap();
        }
        c.execute("CREATE TABLE fk_p(a int, b int, PRIMARY KEY(a,b))", 1).unwrap();
        c.execute("CREATE TABLE fk_c(id int primary key, pa int, pb int, FOREIGN KEY (pa, pb) REFERENCES fk_p(a, b))", 1).unwrap();
        let fks = c.foreign_keys().unwrap();
        let k = fks.iter().find(|k| k.table == "fk_c".into()).expect("fk_c");
        assert_eq!((k.ref_table.name.as_str(), k.columns.as_slice(), k.ref_columns.as_slice()), ("fk_p", &["pa".to_string(), "pb".to_string()][..], &["a".to_string(), "b".to_string()][..]));
        for t in ["fk_c", "fk_p"] {
            c.execute(&format!("DROP TABLE {t}"), 1).unwrap();
        }
    }
}
