use datrix_core::*;
use postgres::{types::Type, Client, NoTls, SimpleQueryMessage};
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

fn q(e: impl std::error::Error) -> Error {
    Error::Query(chain(&e))
}

/// `postgres::Error` prints just "db error"; the server's message is in its source chain.
fn chain(e: &dyn std::error::Error) -> String {
    let mut m = e.to_string();
    let mut src = e.source();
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
        _ => Value::Text(s.into()),
    }
}

impl PgConn {
    /// Streams a SELECT through a server-side cursor, `FETCH`ing one batch at a time, so memory use
    /// is bounded by a batch and the consumer can stop at any point. `None` = not cursor-able.
    fn select_stream(&mut self, sql: &str, limit: usize, sink: Sink) -> Result<Option<StreamEnd>> {
        let start = Instant::now();
        let Ok(stmt) = self.0.prepare(sql) else { return Ok(None) };
        let types: Vec<Type> = stmt.columns().iter().map(|c| c.type_().clone()).collect();
        let names: Vec<String> = stmt.columns().iter().map(|c| c.name().to_string()).collect();
        let body = sql.trim().trim_end_matches(';');
        // Inside a transaction the user opened (BEGIN ...), the cursor joins it and is only closed
        // afterwards: starting our own transaction would end theirs with the ROLLBACK below. In
        // autocommit now() equals the statement's own timestamp; in an explicit transaction it is older.
        // A failed probe means an aborted transaction: let the plain path report the error.
        let in_tx = match self.0.simple_query("SELECT now() <> statement_timestamp()") {
            Ok(m) => m.iter().any(|m| matches!(m, SimpleQueryMessage::Row(r) if r.get(0) == Some("t"))),
            Err(_) => return Ok(None),
        };
        let declare = format!("DECLARE datrix_c NO SCROLL CURSOR FOR {body}");
        if self.0.simple_query(&if in_tx { declare } else { format!("BEGIN READ ONLY; {declare}") }).is_err() {
            if !in_tx {
                let _ = self.0.simple_query("ROLLBACK");
            }
            return Ok(None);
        }
        // `Ok(None)` = the cursor path cannot run this statement; the plain path takes over.
        let mut header = Some(names);
        let result = (|| -> Result<Option<bool>> {
            let mut sent = 0;
            loop {
                // one row past the limit tells us whether the result was cut short
                let want = BATCH_ROWS.min(limit + 1 - sent);
                let msgs = match self.0.simple_query(&format!("FETCH FORWARD {want} FROM datrix_c")) {
                    Ok(m) => m,
                    // `SELECT nextval(..)` and friends: planning in the read-only cursor transaction succeeds,
                    // the first FETCH is what refuses. Nothing was sent yet, so retry without the cursor.
                    Err(e) if header.is_some() && e.code() == Some(&postgres::error::SqlState::READ_ONLY_SQL_TRANSACTION) => return Ok(None),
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
                if over {
                    return Ok(Some(true));
                }
                if got < want {
                    return Ok(Some(false));
                }
            }
        })();
        let _ = self.0.simple_query(if in_tx { "CLOSE datrix_c" } else { "ROLLBACK" });
        Ok(result?.map(|truncated| StreamEnd { affected: None, elapsed_ms: start.elapsed().as_millis(), truncated }))
    }

    /// Everything that is not a plain SELECT (DDL, DML, multi-statement): buffered.
    fn run_simple(&mut self, sql: &str, limit: usize) -> Result<ResultSet> {
        let start = Instant::now();
        let mut rs = ResultSet::default();
        for m in self.0.simple_query(sql).map_err(q)? {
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
                SimpleQueryMessage::CommandComplete(n) if rs.columns.is_empty() => {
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
        if is_select(sql) {
            if let Some(end) = self.select_stream(sql, limit, sink)? {
                return Ok(end);
            }
        }
        Ok(emit(self.run_simple(sql, limit)?, sink))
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
                TableInfo { name: if s == "public" { n } else { format!("{s}.{n}") }, is_view: t == "VIEW" }
            })
            .collect())
    }

    fn objects(&mut self) -> Result<Vec<DbObject>> {
        const USER_SCHEMA: &str = "n.nspname NOT LIKE 'pg\\_%' AND n.nspname <> 'information_schema'";
        const PLAIN: &str = "schemaname NOT LIKE 'pg\\_%' AND schemaname <> 'information_schema'";
        let mut out = vec![];
        // Each query is best effort: a missing privilege or an old server skips that group only.
        let mut run = |sql: String, f: &dyn Fn(&postgres::Row) -> DbObject| {
            if let Ok(rows) = self.0.query(sql.as_str(), &[]) {
                out.extend(rows.iter().map(f));
            }
        };
        let s = |r: &postgres::Row, i: usize| r.try_get::<_, Option<String>>(i).ok().flatten().unwrap_or_default();
        run(
            "SELECT d.datname::text, pg_get_userbyid(d.datdba)::text, pg_size_pretty(pg_database_size(d.datname)), d.datname = current_database() \
             FROM pg_database d WHERE NOT d.datistemplate AND has_database_privilege(d.datname, 'CONNECT') ORDER BY 1"
                .into(),
            &|r| {
                let cur = r.try_get::<_, bool>(3).unwrap_or(false);
                DbObject::new("database", "", &s(r, 0), &format!("{}{}", if cur { "current · " } else { "" }, s(r, 2)), "")
            },
        );
        run(
            "SELECT n.nspname::text, pg_get_userbyid(n.nspowner)::text FROM pg_namespace n WHERE n.nspname NOT LIKE 'pg\\_toast%' AND n.nspname NOT LIKE 'pg\\_temp\\_%' ORDER BY 1".to_string(),
            &|r| DbObject::new("schema", "", &s(r, 0), &s(r, 1), ""),
        );
        run(
            format!("SELECT n.nspname::text, c.relname::text, pg_total_relation_size(c.oid)::text FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE c.relkind IN ('r','m','p') AND {USER_SCHEMA}"),
            &|r| DbObject::new("tablesize", "", &if s(r, 0) == "public" { s(r, 1) } else { format!("{}.{}", s(r, 0), s(r, 1)) }, &s(r, 2), ""),
        );
        run(
            format!("SELECT schemaname::text, matviewname::text, definition FROM pg_matviews WHERE {PLAIN} ORDER BY 1, 2"),
            &|r| DbObject::new("matview", &s(r, 0), &s(r, 1), "", &format!("CREATE MATERIALIZED VIEW {} AS\n{}", qualified(&s(r, 0), &s(r, 1)), s(r, 2))),
        );
        run(
            format!(
                "SELECT schemaname::text, sequencename::text, data_type::text || ' · next ' || coalesce((last_value + increment_by)::text, start_value::text) \
                 FROM pg_sequences WHERE {PLAIN} ORDER BY 1, 2"
            ),
            &|r| DbObject::new("sequence", &s(r, 0), &s(r, 1), &s(r, 2), &format!("SELECT * FROM {}", qualified(&s(r, 0), &s(r, 1)))),
        );
        run(
            format!("SELECT n.nspname::text, t.typname::text, CASE t.typtype WHEN 'e' THEN 'enum' WHEN 'd' THEN 'domain' ELSE 'composite' END, 'SELECT * FROM pg_type WHERE oid = ' || t.oid FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace WHERE (t.typtype IN ('e','d') OR (t.typtype = 'c' AND EXISTS (SELECT 1 FROM pg_class c WHERE c.oid = t.typrelid AND c.relkind = 'c'))) AND {USER_SCHEMA} ORDER BY 1, 2"),
            &|r| DbObject::new("datatype", &s(r, 0), &s(r, 1), &s(r, 2), &s(r, 3)),
        );
        run(
            format!(
                "SELECT n.nspname::text, c.relname::text, '', 'SELECT * FROM ' || quote_ident(n.nspname) || '.' || quote_ident(c.relname) \
                 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE c.relkind = 'f' AND {USER_SCHEMA} ORDER BY 1, 2"
            ),
            &|r| DbObject::new("foreigntable", &s(r, 0), &s(r, 1), &s(r, 2), &s(r, 3)),
        );
        run(
            format!(
                "SELECT n.nspname::text, p.proname || '(' || pg_get_function_identity_arguments(p.oid) || ')', '', 'SELECT * FROM pg_aggregate WHERE aggfnoid = ' || p.oid \
                 FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace WHERE p.prokind = 'a' AND {USER_SCHEMA} ORDER BY 1, 2"
            ),
            &|r| DbObject::new("aggregate", &s(r, 0), &s(r, 1), &s(r, 2), &s(r, 3)),
        );
        run(
            format!(
                "SELECT n.nspname::text, p.proname::text, pg_get_function_identity_arguments(p.oid), p.prokind::text, pg_get_functiondef(p.oid) \
                 FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
                 WHERE {USER_SCHEMA} AND p.prokind IN ('f','p') \
                   AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.objid = p.oid AND d.deptype = 'e') \
                 ORDER BY 1, 2 LIMIT 2000"
            ),
            &|r| DbObject::new(if s(r, 3) == "p" { "procedure" } else { "function" }, &s(r, 0), &format!("{}({})", s(r, 1), s(r, 2)), "", &s(r, 4)),
        );
        run(
            format!("SELECT schemaname::text, indexname::text, tablename::text || CASE WHEN EXISTS (SELECT 1 FROM pg_constraint k JOIN pg_class x ON x.oid = k.conindid JOIN pg_namespace n ON n.oid = x.relnamespace WHERE k.contype IN ('p','u','x') AND x.relname = indexname AND n.nspname = schemaname) THEN ' - constraint' ELSE '' END, indexdef FROM pg_indexes WHERE {PLAIN} ORDER BY 1, 3, 2 LIMIT 3000"),
            &|r| DbObject::new("index", &s(r, 0), &s(r, 1), &s(r, 2), &s(r, 3)),
        );
        run(
            format!(
                "SELECT n.nspname::text, t.tgname::text, c.relname::text, pg_get_triggerdef(t.oid) FROM pg_trigger t \
                 JOIN pg_class c ON c.oid = t.tgrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE NOT t.tgisinternal AND {USER_SCHEMA} ORDER BY 1, 3, 2 LIMIT 2000"
            ),
            &|r| DbObject::new("trigger", &s(r, 0), &s(r, 1), &s(r, 2), &s(r, 3)),
        );
        run(
            "SELECT rolname::text, concat_ws(', ', CASE WHEN rolsuper THEN 'superuser' END, CASE WHEN rolcanlogin THEN 'login' END, CASE WHEN rolcreatedb THEN 'createdb' END) \
             FROM pg_roles WHERE rolname NOT LIKE 'pg\\_%' ORDER BY 1"
                .into(),
            &|r| DbObject::new("role", "", &s(r, 0), &s(r, 1), ""),
        );
        run("SELECT extname::text, extversion FROM pg_extension ORDER BY 1".into(), &|r| DbObject::new("extension", "", &s(r, 0), &s(r, 1), ""));

        // Per-database groups beside the schemas. Clicking one shows its catalog row.
        let row_of = |table: &str, col: &str, name: &str| format!("SELECT * FROM {table} WHERE {col} = {}", lit(name));
        run("SELECT evtname::text, evtevent::text || ' · ' || evtenabled::text FROM pg_event_trigger ORDER BY 1".into(), &|r| {
            DbObject::new("eventtrigger", "", &s(r, 0), &s(r, 1), &row_of("pg_event_trigger", "evtname", &s(r, 0)))
        });
        run("SELECT pubname::text, pg_get_userbyid(pubowner)::text FROM pg_publication ORDER BY 1".into(), &|r| {
            DbObject::new("publication", "", &s(r, 0), &s(r, 1), &row_of("pg_publication", "pubname", &s(r, 0)))
        });
        run("SELECT subname::text, pg_get_userbyid(subowner)::text FROM pg_subscription ORDER BY 1".into(), &|r| {
            DbObject::new("subscription", "", &s(r, 0), &s(r, 1), &row_of("pg_subscription", "subname", &s(r, 0)))
        });
        run("SELECT spcname::text, pg_get_userbyid(spcowner)::text || ' · ' || pg_size_pretty(pg_tablespace_size(spcname)) FROM pg_tablespace ORDER BY 1".into(), &|r| {
            DbObject::new("tablespace", "", &s(r, 0), &s(r, 1), &row_of("pg_tablespace", "spcname", &s(r, 0)))
        });

        // Server-wide: pgAgent jobs (only when the extension is installed), then the System Info catalogs.
        run("SELECT jobname::text, CASE WHEN jobenabled THEN 'enabled' ELSE 'disabled' END FROM pgagent.pga_job ORDER BY 1".into(), &|r| {
            DbObject::new("job", "", &s(r, 0), &s(r, 1), &row_of("pgagent.pga_job", "jobname", &s(r, 0)))
        });
        run("SELECT amname::text, amtype::text FROM pg_am ORDER BY 1".into(), &|r| {
            DbObject::new("sys", "Access Methods", &s(r, 0), if s(r, 1) == "t" { "table" } else { "index" }, &row_of("pg_am", "amname", &s(r, 0)))
        });
        run(
            "SELECT enc::text FROM (SELECT DISTINCT pg_encoding_to_char(i) AS enc FROM generate_series(0, 60) i) x WHERE enc <> '' ORDER BY 1".into(),
            &|r| DbObject::new("sys", "Encodings", &s(r, 0), "", &format!("SELECT {} AS encoding, pg_char_to_encoding({0}) AS id", lit(&s(r, 0)))),
        );
        run("SELECT DISTINCT ON (collname) collname::text, collprovider::text FROM pg_collation ORDER BY collname LIMIT 3000".into(), &|r| {
            let prov = match s(r, 1).as_str() {
                "i" => "icu",
                "c" => "libc",
                "d" => "default",
                _ => "",
            };
            DbObject::new("sys", "Collations", &s(r, 0), prov, &row_of("pg_collation", "collname", &s(r, 0)))
        });
        run("SELECT lanname::text, CASE WHEN lanpltrusted THEN 'trusted' ELSE 'untrusted' END FROM pg_language ORDER BY 1".into(), &|r| {
            DbObject::new("sys", "Languages", &s(r, 0), &s(r, 1), &row_of("pg_language", "lanname", &s(r, 0)))
        });
        run(
            "SELECT name::text, default_version || CASE WHEN installed_version IS NOT NULL THEN ' · installed' ELSE '' END FROM pg_available_extensions ORDER BY 1".into(),
            &|r| DbObject::new("sys", "Available Extensions", &s(r, 0), &s(r, 1), &row_of("pg_available_extensions", "name", &s(r, 0))),
        );

        // Tools: each one is a query whose result opens in a tab.
        let tool = |name: &str, detail: &str, sql: &str| DbObject::new("tool", "", name, detail, sql);
        out.push(tool(
            "Session Manager",
            "pg_stat_activity",
            "SELECT pid, usename AS user, datname AS database, application_name, client_addr, state, wait_event_type, wait_event, \
             backend_start, now() - query_start AS running_for, left(query, 300) AS query \
             FROM pg_stat_activity WHERE backend_type = 'client backend' ORDER BY query_start DESC NULLS LAST",
        ));
        out.push(tool(
            "Lock Manager",
            "pg_locks",
            "SELECT l.pid, a.usename AS user, l.locktype, l.mode, l.granted, l.relation::regclass::text AS relation, a.state, \
             left(a.query, 300) AS query FROM pg_locks l LEFT JOIN pg_stat_activity a ON a.pid = l.pid ORDER BY l.granted, l.pid",
        ));
        out.push(tool(
            "Database Statistics",
            "pg_stat_database",
            "SELECT datname AS database, numbackends AS connections, xact_commit, xact_rollback, blks_read, blks_hit, \
             tup_returned, tup_fetched, tup_inserted, tup_updated, tup_deleted, deadlocks, temp_files, stats_reset \
             FROM pg_stat_database WHERE datname IS NOT NULL ORDER BY datname",
        ));
        out.push(tool("Replication", "pg_stat_replication", "SELECT * FROM pg_stat_replication"));
        out.push(tool("Server Settings", "pg_settings", "SELECT name, setting, unit, category, short_desc, source, pending_restart FROM pg_settings ORDER BY category, name"));
        Ok(out)
    }

    fn columns(&mut self, table: &str) -> Result<Vec<ColumnInfo>> {
        let (schema, name) = table.split_once('.').unwrap_or(("public", table));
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
                &[&schema, &name],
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
        let name = |s: String, n: String| if s == "public" { n } else { format!("{s}.{n}") };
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
        c.execute("DROP TABLE IF EXISTS t_dx; CREATE TABLE t_dx(id int primary key, n text)", 10).unwrap();
        assert_eq!(c.execute("INSERT INTO t_dx SELECT g, 'x'||g FROM generate_series(1,50) g", 10).unwrap().affected, Some(50));
        let rs = c.execute("SELECT * FROM t_dx ORDER BY id", 10).unwrap();
        assert!(rs.truncated && rs.rows.len() == 10 && rs.rows[0][0] == Value::Int(1));
        assert!(c.tables().unwrap().iter().any(|t| t.name == "t_dx"));
        assert!(c.columns("t_dx").unwrap()[0].primary_key);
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
        assert!(c.tables().unwrap().iter().any(|t| t.name == "nav.t") && c.tables().unwrap().iter().any(|t| t.name.starts_with("pg_catalog.")), "system tables are listed for the toggle");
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
        let k = fks.iter().find(|k| k.table == "fk_c").expect("fk_c");
        assert_eq!((k.ref_table.as_str(), k.columns.as_slice(), k.ref_columns.as_slice()), ("fk_p", &["pa".to_string(), "pb".to_string()][..], &["a".to_string(), "b".to_string()][..]));
        for t in ["fk_c", "fk_p"] {
            c.execute(&format!("DROP TABLE {t}"), 1).unwrap();
        }
    }
}
