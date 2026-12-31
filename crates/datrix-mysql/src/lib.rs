use datrix_core::*;
use mysql::mysql_common::proto::codec::error::PacketCodecError;
use mysql::prelude::Queryable;
use mysql::{Conn, OptsBuilder, SslOpts};
use std::time::{Duration, Instant};

pub struct MysqlDriver;

impl Driver for MysqlDriver {
    fn id(&self) -> &'static str {
        "mysql"
    }
    fn display_name(&self) -> &'static str {
        "MySQL / MariaDB"
    }
    fn fields(&self) -> Vec<FieldSpec> {
        datrix_core::known_fields("mysql")
    }
    fn connect(&self, cfg: &ConnectionConfig) -> Result<Box<dyn Connection>> {
        let o = |k: &str| cfg.options.get(k).map(String::as_str).unwrap_or("");
        let db = o("database");
        let mut b = OptsBuilder::new()
            .ip_or_hostname(Some(o("host")))
            .tcp_port(datrix_core::parse_port(o("port"), 3306)?)
            .user(Some(o("user")))
            .pass(Some(o("password")))
            .db_name((!db.is_empty()).then_some(db))
            .tcp_connect_timeout(Some(Duration::from_secs(10)))
            // Report rows matched, not rows changed: saving a cell with its current value is a success, not "0 rows".
            .additional_capabilities(mysql::consts::CapabilityFlags::CLIENT_FOUND_ROWS);
        if o("tls") != "off" {
            b = b.ssl_opts(Some(SslOpts::default()));
        }
        let opts: mysql::Opts = b.into();
        let conn = Conn::new(opts.clone()).map_err(|e| Error::Connect(e.to_string()))?;
        let id = conn.connection_id();
        // KILL QUERY must come from a second connection; the first is busy inside the driver. Without a database: opening
        // one waits as well while the statement to stop is a DROP DATABASE.
        let opts: mysql::Opts = OptsBuilder::from_opts(opts).db_name(None::<String>).into();
        let cancel: Canceller = std::sync::Arc::new(move || {
            if let Ok(mut c) = Conn::new(opts.clone()) {
                let _ = c.query_drop(format!("KILL QUERY {id}"));
            }
        });
        Ok(Box::new(MyConn(conn, cancel)))
    }
}

struct MyConn(Conn, Canceller);

fn q(e: mysql::Error) -> Error {
    // The server's own words for it: shutting down, connection killed (MariaDB), closed for being idle.
    let ended = matches!(&e, mysql::Error::MySqlError(m) if matches!(m.code, 1053 | 1927 | 4031));
    // Too large to send: nothing was sent.
    let unsent = matches!(&e, mysql::Error::CodecError(PacketCodecError::PacketTooLarge) | mysql::Error::DriverError(mysql::DriverError::PacketTooLarge));
    if ended || (e.is_connectivity_error() && !unsent) { Error::Connect(e.to_string()) } else { Error::Query(e.to_string()) }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Int,
    Float,
    Other,
}

fn kind(t: mysql::consts::ColumnType) -> Kind {
    use mysql::consts::ColumnType::*;
    match t {
        MYSQL_TYPE_TINY | MYSQL_TYPE_SHORT | MYSQL_TYPE_LONG | MYSQL_TYPE_LONGLONG | MYSQL_TYPE_INT24 | MYSQL_TYPE_YEAR => Kind::Int,
        MYSQL_TYPE_FLOAT | MYSQL_TYPE_DOUBLE => Kind::Float,
        _ => Kind::Other,
    }
}

fn convert(v: mysql::Value, k: Kind) -> Value {
    use mysql::Value as V;
    match v {
        // The text protocol sends every scalar as bytes; recover numbers using the column type.
        V::Bytes(b) if k != Kind::Other => {
            let s = String::from_utf8_lossy(&b);
            let parsed = match k {
                Kind::Int => s.parse().ok().map(Value::Int),
                _ => s.parse().ok().map(Value::Float),
            };
            parsed.unwrap_or_else(|| Value::Text(s.into_owned()))
        }
        V::NULL => Value::Null,
        V::Int(i) => Value::Int(i),
        V::UInt(u) => i64::try_from(u).map(Value::Int).unwrap_or_else(|_| Value::Text(u.to_string())),
        V::Float(f) => Value::Float(f as f64),
        V::Double(d) => Value::Float(d),
        V::Bytes(b) => match String::from_utf8(b) {
            Ok(s) => Value::Text(s),
            Err(e) => Value::Blob(e.into_bytes()),
        },
        V::Date(y, mo, d, h, mi, s, us) => {
            Value::Text(format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}{}", if us > 0 { format!(".{us:06}") } else { String::new() }))
        }
        V::Time(neg, d, h, mi, s, _) => {
            Value::Text(format!("{}{:02}:{mi:02}:{s:02}", if neg { "-" } else { "" }, d * 24 + h as u32))
        }
    }
}

impl Connection for MyConn {
    fn execute(&mut self, sql: &str, limit: usize) -> Result<ResultSet> {
        collect(|sink| self.stream(sql, limit, sink))
    }

    fn stream(&mut self, sql: &str, limit: usize, sink: Sink) -> Result<StreamEnd> {
        let start = Instant::now();
        let mut res = self.0.query_iter(sql).map_err(q)?;
        let mut end = StreamEnd::default();
        match res.iter() {
            None => drop(sink(Batch::default())),
            Some(set) => {
                let columns: Vec<String> = set.columns().as_ref().iter().map(|c| c.name_str().into_owned()).collect();
                if columns.is_empty() {
                    end.affected = Some(set.affected_rows());
                }
                let kinds: Vec<Kind> = set.columns().as_ref().iter().map(|c| kind(c.column_type())).collect();
                if sink(Batch { columns, rows: vec![] }).is_break() {
                    end.truncated = true;
                } else {
                    let (mut sent, mut batch, mut stopped) = (0usize, Vec::with_capacity(BATCH_ROWS), false);
                    for row in set {
                        if sent + batch.len() >= limit {
                            end.truncated = true;
                            break;
                        }
                        batch.push(row.map_err(q)?.unwrap().into_iter().enumerate().map(|(i, v)| convert(v, kinds[i])).collect());
                        if batch.len() >= BATCH_ROWS {
                            sent += batch.len();
                            if sink(Batch { columns: vec![], rows: std::mem::take(&mut batch) }).is_break() {
                                stopped = true;
                                break;
                            }
                        }
                    }
                    if stopped {
                        end.truncated = true;
                    } else if !batch.is_empty() {
                        let _ = sink(Batch { columns: vec![], rows: batch });
                    }
                }
            }
        }
        if end.truncated {
            // Dropping the result reads whatever is left of it off the wire, so cutting a huge result
            // short would still transfer all of it. Kill the query first; the connection stays usable.
            (self.1)();
        }
        drop(res);
        end.elapsed_ms = start.elapsed().as_millis();
        Ok(end)
    }

    fn canceller(&self) -> Option<Canceller> {
        Some(self.1.clone())
    }

    fn tables(&mut self) -> Result<Vec<TableInfo>> {
        let rows: Vec<(String, String)> = self
            .0
            .query(
                "SELECT table_name, table_type FROM information_schema.tables \
                 WHERE table_schema = DATABASE() ORDER BY table_name",
            )
            .map_err(q)?;
        Ok(rows.into_iter().map(|(name, t)| TableInfo { name: TableRef::new("", name), is_view: t == "VIEW" }).collect())
    }

    fn objects(&mut self) -> Result<Vec<DbObject>> {
        let mut out = vec![];
        let c = &mut self.0;
        let pairs = |c: &mut Conn, sql: &str| -> Vec<(String, String)> {
            c.query::<(Option<String>, Option<String>), _>(sql).unwrap_or_default().into_iter().map(|(a, b)| (a.unwrap_or_default(), b.unwrap_or_default())).collect()
        };
        for (n, d) in pairs(
            c,
            "SELECT schema_name, CONCAT(default_character_set_name, IF(schema_name = DATABASE(), ' · current', '')) FROM information_schema.schemata \
             ORDER BY 1",
        ) {
            out.push(DbObject::new("database", "", &n, &d, ""));
        }
        // Definitions come with each object so a click opens something.
        let triples = |c: &mut mysql::Conn, sql: &str| -> Vec<(String, String, String)> {
            c.query::<(Option<String>, Option<String>, Option<String>), _>(sql)
                .unwrap_or_default()
                .into_iter()
                .map(|(a, b, d)| (a.unwrap_or_default(), b.unwrap_or_default(), d.unwrap_or_default()))
                .collect()
        };
        for (n, sz) in pairs(c, "SELECT table_name, CAST(data_length + index_length AS CHAR) FROM information_schema.tables WHERE table_schema = DATABASE() AND table_type = 'BASE TABLE'") {
            out.push(DbObject::new("tablesize", "", &n, &sz, ""));
        }
        for (n, t, body) in triples(c, "SELECT routine_name, routine_type, routine_definition FROM information_schema.routines WHERE routine_schema = DATABASE() ORDER BY 1") {
            out.push(DbObject::new(if t == "PROCEDURE" { "procedure" } else { "function" }, "", &n, "", &body));
        }
        for (n, t, body) in triples(c, "SELECT trigger_name, event_object_table, action_statement FROM information_schema.triggers WHERE trigger_schema = DATABASE() ORDER BY 1") {
            out.push(DbObject::new("trigger", "", &n, &t, &body));
        }
        for (n, t, cols) in triples(
            c,
            "SELECT index_name, table_name, GROUP_CONCAT(column_name ORDER BY seq_in_index) FROM information_schema.statistics              WHERE table_schema = DATABASE() GROUP BY table_name, index_name ORDER BY 2, 1",
        ) {
            out.push(DbObject::new("index", "", &n, &t, &format!("-- index on {t} ({cols})")));
        }
        for (n, t, body) in triples(c, "SELECT event_name, status, event_definition FROM information_schema.events WHERE event_schema = DATABASE() ORDER BY 1") {
            out.push(DbObject::new("event", "", &n, &t, &body));
        }
        for (n, h) in pairs(c, "SELECT user, host FROM mysql.user ORDER BY 1, 2") {
            out.push(DbObject::new("user", "", &n, &h, ""));
        }
        // Server-wide System Info catalogs; clicking one shows its row.
        let lit = |s: &str| format!("'{}'", s.replace('\'', "''"));
        for (n, d) in pairs(c, "SELECT engine, support FROM information_schema.engines ORDER BY 1") {
            out.push(DbObject::new("sys", "Storage Engines", &n, &d, &format!("SELECT * FROM information_schema.engines WHERE engine = {}", lit(&n))));
        }
        for (n, d) in pairs(c, "SELECT character_set_name, default_collate_name FROM information_schema.character_sets ORDER BY 1") {
            out.push(DbObject::new("sys", "Charsets", &n, &d, &format!("SELECT * FROM information_schema.character_sets WHERE character_set_name = {}", lit(&n))));
        }
        for (n, d) in pairs(c, "SELECT collation_name, character_set_name FROM information_schema.collations ORDER BY 1") {
            out.push(DbObject::new("sys", "Collations", &n, &d, &format!("SELECT * FROM information_schema.collations WHERE collation_name = {}", lit(&n))));
        }
        for (n, d) in pairs(c, "SELECT plugin_name, plugin_status FROM information_schema.plugins ORDER BY 1") {
            out.push(DbObject::new("sys", "Plugins", &n, &d, &format!("SELECT * FROM information_schema.plugins WHERE plugin_name = {}", lit(&n))));
        }
        // Tools: each one is a query whose result opens in a tab.
        let tool = |name: &str, detail: &str, sql: &str| DbObject::new("tool", "", name, detail, sql);
        out.push(tool("Session Manager", "processlist", "SHOW FULL PROCESSLIST"));
        out.push(tool("Server Status", "global status", "SHOW GLOBAL STATUS"));
        out.push(tool("Server Variables", "global variables", "SHOW GLOBAL VARIABLES"));
        out.push(tool("InnoDB Status", "engine status", "SHOW ENGINE INNODB STATUS"));
        Ok(out)
    }

    fn columns(&mut self, table: &TableRef) -> Result<Vec<ColumnInfo>> {
        let rows: Vec<(String, String, String, String)> = self
            .0
            .exec(
                "SELECT column_name, column_type, is_nullable, column_key FROM information_schema.columns \
                 WHERE table_schema = DATABASE() AND table_name = ? ORDER BY ordinal_position",
                (&table.name,),
            )
            .map_err(q)?;
        Ok(rows
            .into_iter()
            .map(|(name, data_type, n, k)| ColumnInfo { name, data_type, nullable: n == "YES", primary_key: k == "PRI" })
            .collect())
    }

    fn foreign_keys(&mut self) -> Result<Vec<datrix_core::ForeignKey>> {
        let rows: Vec<(String, String, String, String, String)> = self
            .0
            .exec(
                "SELECT table_name, constraint_name, column_name, referenced_table_name, referenced_column_name \
                 FROM information_schema.key_column_usage \
                 WHERE table_schema = DATABASE() AND referenced_table_name IS NOT NULL \
                 ORDER BY table_name, constraint_name, ordinal_position",
                (),
            )
            .map_err(q)?;
        let mut out: Vec<(String, datrix_core::ForeignKey)> = vec![];
        for (table, cname, col, ref_table, ref_col) in rows {
            let (table, ref_table) = (TableRef::new("", table), TableRef::new("", ref_table));
            match out.last_mut() {
                Some((n, fk)) if *n == cname && fk.table == table => {
                    fk.columns.push(col);
                    fk.ref_columns.push(ref_col);
                }
                _ => out.push((cname, datrix_core::ForeignKey { table, columns: vec![col], ref_table, ref_columns: vec![ref_col] })),
            }
        }
        Ok(out.into_iter().map(|(_, k)| k).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sidebar kinds on MySQL, with definitions so a click opens something.
    #[test]
    fn live_navigator_objects() {
        let Ok(hp) = std::env::var("DATRIX_TEST_MYSQL") else { return };
        let (h, p) = hp.split_once(':').unwrap();
        let cfg = ConnectionConfig {
            name: "t".into(),
            driver: "mysql".into(),
            options: [("host", h), ("port", p), ("database", "datrix"), ("user", "root"), ("password", "datrix"), ("tls", "off")]
                .into_iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
        };
        let mut c = MysqlDriver.connect(&cfg).unwrap();
        for sql in [
            "DROP TABLE IF EXISTS nav_t",
            "DROP FUNCTION IF EXISTS nav_f",
            "DROP PROCEDURE IF EXISTS nav_p",
            "DROP EVENT IF EXISTS nav_e",
            "CREATE TABLE nav_t(id int primary key auto_increment, n varchar(20))",
            "CREATE INDEX nav_ix ON nav_t(n)",
            "CREATE FUNCTION nav_f(a int) RETURNS int DETERMINISTIC RETURN a + 1",
            "CREATE PROCEDURE nav_p() SELECT 1",
            "CREATE TRIGGER nav_trg BEFORE INSERT ON nav_t FOR EACH ROW SET NEW.n = 'x'",
            "CREATE EVENT nav_e ON SCHEDULE EVERY 1 DAY DO SELECT 1",
        ] {
            c.execute(sql, 1).unwrap_or_else(|e| panic!("{sql}: {e}"));
        }
        let objs = c.objects().unwrap();
        for kind in ["database", "function", "procedure", "index", "trigger", "event", "user", "sys", "tool", "tablesize"] {
            assert!(objs.iter().any(|o| o.kind == kind), "no {kind}");
        }
        for (kind, name) in [("function", "nav_f"), ("trigger", "nav_trg"), ("event", "nav_e")] {
            let o = objs.iter().find(|o| o.kind == kind && o.name == name).unwrap_or_else(|| panic!("no {kind} {name}"));
            assert!(!o.ddl.is_empty(), "{kind} {name} has no definition");
        }
        assert!(objs.iter().any(|o| o.kind == "tablesize" && o.name == "nav_t"));
        assert!(objs.iter().any(|o| o.kind == "database" && o.name == "mysql"), "system databases are listed for the toggle");
        for sql in ["DROP TABLE nav_t", "DROP FUNCTION nav_f", "DROP PROCEDURE nav_p", "DROP EVENT nav_e"] {
            c.execute(sql, 1).unwrap();
        }
    }

    /// Needs a server: DATRIX_TEST_MYSQL="host:port" (root/datrix, db `datrix`, TLS off).
    #[test]
    fn live_roundtrip() {
        let Ok(hp) = std::env::var("DATRIX_TEST_MYSQL") else { return };
        let (h, p) = hp.split_once(':').unwrap();
        let cfg = ConnectionConfig {
            name: "t".into(),
            driver: "mysql".into(),
            options: [("host", h), ("port", p), ("database", "datrix"), ("user", "root"), ("password", "datrix"), ("tls", "off")]
                .into_iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
        };
        let mut c = MysqlDriver.connect(&cfg).unwrap();
        c.execute("DROP TABLE IF EXISTS t_dx", 10).unwrap();
        c.execute("CREATE TABLE t_dx(id int primary key, n varchar(20) not null)", 10).unwrap();
        assert_eq!(c.execute("INSERT INTO t_dx VALUES (1,'a'),(2,'b'),(3,'c')", 10).unwrap().affected, Some(3));
        let rs = c.execute("SELECT * FROM t_dx ORDER BY id", 2).unwrap();
        assert!(rs.truncated && rs.rows.len() == 2 && rs.rows[0][0] == Value::Int(1));
        assert!(c.tables().unwrap().iter().any(|t| t.name == "t_dx".into()));
        let cols = c.columns(&"t_dx".into()).unwrap();
        assert!(cols[0].primary_key && !cols[1].nullable);
        assert!(c.execute("SELEC nope", 10).is_err());
        c.execute("DROP TABLE t_dx", 10).unwrap();
    }

    #[test]
    fn live_foreign_keys() {
        let Ok(hp) = std::env::var("DATRIX_TEST_MYSQL") else { return };
        let (h, p) = hp.split_once(':').unwrap();
        let cfg = ConnectionConfig {
            name: "t".into(),
            driver: "mysql".into(),
            options: [("host", h), ("port", p), ("database", "datrix"), ("user", "root"), ("password", "datrix"), ("tls", "off")]
                .into_iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
        };
        let mut c = MysqlDriver.connect(&cfg).unwrap();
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
