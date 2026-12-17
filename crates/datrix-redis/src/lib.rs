//! Redis and Valkey (same wire protocol). The editor is a command console: each line is one command in
//! redis-cli syntax. The sidebar lists the server's databases, the first keys of this one (SCAN, never
//! KEYS) and a few server tools. There are no tables, so the SQL-only parts of the app stay unused.

use datrix_core::*;
use redis::{ConnectionAddr, IntoConnectionInfo, ProtocolVersion, RedisConnectionInfo, Value as R};
use std::time::{Duration, Instant};

pub struct RedisDriver;

/// Keys listed in the sidebar; the console's `SCAN` reaches the rest.
// ponytail: about 1000 keys, then a "More keys" item continues the SCAN in the console; a paged key browser is DTX-011.
const KEY_CAP: usize = 1000;

impl Driver for RedisDriver {
    fn id(&self) -> &'static str {
        "redis"
    }
    fn display_name(&self) -> &'static str {
        "Redis / Valkey"
    }
    fn fields(&self) -> Vec<FieldSpec> {
        known_fields("redis")
    }
    fn connect(&self, cfg: &ConnectionConfig) -> Result<Box<dyn Connection>> {
        let o = |k: &str| cfg.options.get(k).map(|s| s.trim()).unwrap_or("");
        let host = if o("host").is_empty() { "localhost" } else { o("host") }.to_string();
        let port = parse_port(o("port"), 6379)?;
        let db = db_index(o("database"))?;
        let addr = if o("tls") == "off" { ConnectionAddr::Tcp(host, port) } else { ConnectionAddr::TcpTls { host, port, insecure: false, tls_params: None } };
        let mut auth = RedisConnectionInfo::default().set_db(db);
        if !o("user").is_empty() {
            auth = auth.set_username(o("user"));
        }
        // The password is not trimmed: spaces may be part of it.
        if let Some(p) = cfg.options.get("password").filter(|p| !p.is_empty()) {
            auth = auth.set_password(p);
        }
        let open = |p: ProtocolVersion| -> redis::RedisResult<redis::Connection> {
            let info = addr.clone().into_connection_info()?.set_redis_settings(auth.clone().set_protocol(p));
            redis::Client::open(info)?.get_connection_with_timeout(Duration::from_secs(10))
        };
        // RESP3 answers hashes and configs as maps (shown as key/value rows); servers before Redis 6 refuse HELLO.
        let c = match open(ProtocolVersion::RESP3) {
            Err(e) if !(e.is_io_error() || e.is_timeout() || e.is_connection_refusal()) => open(ProtocolVersion::RESP2),
            r => r,
        }
        .map_err(|e| Error::Connect(e.to_string()))?;
        Ok(Box::new(RedisConn { c, db }))
    }
}

/// `""` = 0; accepts `3` and `db3` (the sidebar's database names).
fn db_index(s: &str) -> Result<i64> {
    let n = s.strip_prefix("db").unwrap_or(s);
    if n.is_empty() {
        return Ok(0);
    }
    n.parse::<i64>().ok().filter(|n| *n >= 0).ok_or_else(|| Error::Connect(format!("Database \"{s}\" is not a database number (0, 1, 2...)")))
}

struct RedisConn {
    c: redis::Connection,
    db: i64,
}

fn q(e: redis::RedisError) -> Error {
    if e.is_io_error() { Error::Connect(e.to_string()) } else { Error::Query(e.to_string()) }
}

/// Splits one console line like redis-cli: spaces separate arguments, `"..."` understands `\n \r \t \" \\ \xHH`,
/// `'...'` only `\'`.
fn split_args(line: &str) -> Result<Vec<Vec<u8>>> {
    let (mut out, mut it) = (vec![], line.bytes().peekable());
    loop {
        while it.next_if(u8::is_ascii_whitespace).is_some() {}
        let Some(&first) = it.peek() else { return Ok(out) };
        let mut arg = vec![];
        if first == b'"' || first == b'\'' {
            it.next();
            loop {
                match it.next() {
                    None => return Err(Error::Query("unbalanced quotes".into())),
                    Some(c) if c == first => break,
                    Some(b'\\') if first == b'\'' && it.peek() == Some(&b'\'') => arg.push(it.next().unwrap()),
                    Some(b'\\') if first == b'"' => match it.next() {
                        Some(b'n') => arg.push(b'\n'),
                        Some(b'r') => arg.push(b'\r'),
                        Some(b't') => arg.push(b'\t'),
                        Some(b'x') => {
                            let hex = [it.next().unwrap_or(0), it.next().unwrap_or(0)];
                            let h = std::str::from_utf8(&hex).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
                            arg.push(h.ok_or_else(|| Error::Query("bad \\x escape".into()))?);
                        }
                        Some(c) => arg.push(c),
                        None => return Err(Error::Query("unbalanced quotes".into())),
                    },
                    Some(c) => arg.push(c),
                }
            }
            if it.peek().is_some_and(|c| !c.is_ascii_whitespace()) {
                return Err(Error::Query("closing quote must be followed by a space".into()));
            }
        } else {
            while let Some(c) = it.next_if(|c| !c.is_ascii_whitespace()) {
                arg.push(c);
            }
        }
        out.push(arg);
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// One reply value as a grid cell; nested replies become one line of text.
fn cell(v: &R) -> Value {
    match v {
        R::Nil => Value::Null,
        R::Int(i) => Value::Int(*i),
        R::Double(d) => Value::Float(*d),
        R::BulkString(b) => match std::str::from_utf8(b) {
            Ok(s) => Value::Text(s.into()),
            Err(_) => Value::Blob(b.clone()),
        },
        other => Value::Text(render(other)),
    }
}

fn render(v: &R) -> String {
    let list = |xs: &[R]| xs.iter().map(render).collect::<Vec<_>>().join(", ");
    match v {
        R::Nil => "(nil)".into(),
        R::Int(i) => i.to_string(),
        R::Double(d) => d.to_string(),
        R::Boolean(b) => b.to_string(),
        R::BulkString(b) => text(b),
        R::SimpleString(s) => s.clone(),
        R::Okay => "OK".into(),
        R::VerbatimString { text, .. } => text.clone(),
        R::BigNumber(n) => format!("{n:?}"),
        R::Array(xs) | R::Set(xs) | R::Push { data: xs, .. } => format!("[{}]", list(xs)),
        R::Map(kv) | R::Attribute { attributes: kv, .. } => format!("{{{}}}", kv.iter().map(|(k, v)| format!("{}: {}", render(k), render(v))).collect::<Vec<_>>().join(", ")),
        R::ServerError(e) => format!("(error) {e}"),
        other => format!("{other:?}"),
    }
}

/// A command reply as a grid: maps are key/value rows, lists one row per item (a list of equal-length lists,
/// like `ZRANGE .. WITHSCORES`, one column per position), `INFO` and other multi-line text one row per line.
fn to_result(cmd: &str, v: R) -> ResultSet {
    let one = |name: &str, rows: Vec<Vec<Value>>| ResultSet { columns: vec![name.into()], rows, ..Default::default() };
    let base = cmd.split(' ').next().unwrap_or(cmd);
    let scan = ["scan", "sscan", "hscan", "zscan"].into_iter().find(|c| base.eq_ignore_ascii_case(c));
    match v {
        // `[cursor, [items]]`: one row per key / member (field and value pairs for HSCAN and ZSCAN), the cursor to
        // continue with on the first row (0 = done). A page can be empty while the cursor goes on (MATCH).
        R::Array(xs) if scan.is_some() && xs.len() == 2 && matches!(&xs[1], R::Array(_)) => {
            let R::Array(items) = &xs[1] else { unreachable!() };
            // `HSCAN .. NOVALUES` (Redis 7.4+, Valkey 8) answers fields only; it is passed as `hscan novalues`.
            let pairs = matches!(scan, Some("hscan" | "zscan")) && !cmd.eq_ignore_ascii_case("hscan novalues");
            let mut columns: Vec<String> = if pairs { vec!["field".into(), "value".into()] } else { vec!["key".into()] };
            columns.push("next cursor".into());
            let mut rows: Vec<Vec<Value>> = if pairs {
                items.chunks(2).map(|p| vec![cell(&p[0]), p.get(1).map_or(Value::Null, cell), Value::Null]).collect()
            } else {
                items.iter().map(|k| vec![cell(k), Value::Null]).collect()
            };
            if rows.is_empty() {
                rows.push(vec![Value::Null; columns.len()]);
            }
            if let Some(last) = rows[0].last_mut() {
                *last = cell(&xs[0]);
            }
            ResultSet { columns, rows, ..Default::default() }
        }
        R::Attribute { data, .. } => to_result(cmd, *data),
        R::Map(kv) => ResultSet { columns: vec!["key".into(), "value".into()], rows: kv.iter().map(|(k, v)| vec![cell(k), cell(v)]).collect(), ..Default::default() },
        R::Array(xs) | R::Set(xs) => {
            let width = match xs.first() {
                Some(R::Array(a)) if a.len() > 1 && xs.iter().all(|x| matches!(x, R::Array(b) if b.len() == a.len())) => a.len(),
                _ => 0,
            };
            if width == 0 {
                return one("value", xs.iter().map(|x| vec![cell(x)]).collect());
            }
            let rows = xs.iter().map(|x| if let R::Array(a) = x { a.iter().map(cell).collect() } else { vec![] }).collect();
            ResultSet { columns: (1..=width).map(|i| i.to_string()).collect(), rows, ..Default::default() }
        }
        R::VerbatimString { text: t, .. } if cmd.eq_ignore_ascii_case("info") => to_result(cmd, R::BulkString(t.into_bytes())),
        R::BulkString(b) if cmd.eq_ignore_ascii_case("info") => {
            let (mut section, mut rows) = (String::new(), vec![]);
            for l in text(&b).lines().map(str::trim).filter(|l| !l.is_empty()) {
                match l.strip_prefix('#') {
                    Some(s) => section = s.trim().to_string(),
                    None => {
                        let (k, v) = l.split_once(':').unwrap_or((l, ""));
                        rows.push(vec![Value::Text(section.clone()), Value::Text(k.into()), Value::Text(v.into())]);
                    }
                }
            }
            ResultSet { columns: vec!["section".into(), "field".into(), "value".into()], rows, ..Default::default() }
        }
        R::BulkString(b) if b.contains(&b'\n') && std::str::from_utf8(&b).is_ok() => {
            one("value", text(&b).lines().filter(|l| !l.is_empty()).map(|l| vec![Value::Text(l.into())]).collect())
        }
        R::Okay => ResultSet { columns: vec!["value".into()], rows: vec![vec![Value::Text("OK".into())]], ..Default::default() },
        other => one("value", vec![vec![cell(&other)]]),
    }
}

/// Commands that add, remove or rename keys (or change their expiry). They report what they did as an affected
/// count, which also tells the app to reload the sidebar's key list.
fn changes_keys(cmd: &str) -> bool {
    const KEYSPACE: [&str; 21] = [
        "del", "unlink", "set", "setex", "psetex", "setnx", "mset", "msetnx", "expire", "pexpire", "expireat", "pexpireat", "persist", "rename",
        "renamenx", "copy", "move", "restore", "flushdb", "flushall", "swapdb",
    ];
    KEYSPACE.iter().any(|c| cmd.eq_ignore_ascii_case(c))
}

/// Commands that turn the connection into a push stream; the console would hang on them.
fn refused(cmd: &str) -> bool {
    ["subscribe", "psubscribe", "ssubscribe", "monitor", "sync", "psync"].iter().any(|c| cmd.eq_ignore_ascii_case(c))
}

/// A key's time to live (ms) in the sidebar's few characters: `45s`, `46m`, `5h`, `3d`.
fn short_ttl(ms: i64) -> String {
    let s = (ms + 999) / 1000;
    match s {
        ..100 => format!("{s}s"),
        100..6000 => format!("{}m", s / 60),
        6000..86_400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

/// Command that shows a key's value, by its type. Its first argument is always the raw key, quoted: the app takes
/// the key from there for its key menu (`key_commands::key_arg`), since the object's name is lossy for non-UTF-8 keys.
fn view_command(kind: &str, key: &[u8]) -> String {
    let k = redis_quote(key);
    match kind {
        "string" => format!("GET {k}"),
        "hash" => format!("HGETALL {k}"),
        "list" => format!("LRANGE {k} 0 999"),
        "set" => format!("SMEMBERS {k}"),
        "zset" => format!("ZRANGE {k} 0 999 WITHSCORES"),
        "stream" => format!("XRANGE {k} - + COUNT 1000"),
        "ReJSON-RL" => format!("JSON.GET {k}"),
        _ => format!("TYPE {k}"),
    }
}

impl RedisConn {
    fn run(&mut self, args: &[Vec<u8>]) -> Result<R> {
        let mut c = redis::cmd(&text(&args[0]));
        for a in &args[1..] {
            c.arg(a.as_slice());
        }
        c.query(&mut self.c).map_err(q)
    }
}

impl Connection for RedisConn {
    /// Runs each line of `sql` as a command and shows the last reply. Lines starting with `#` or `--` are comments.
    fn execute(&mut self, sql: &str, limit: usize) -> Result<ResultSet> {
        let start = Instant::now();
        let mut rs = ResultSet { columns: vec!["value".into()], ..Default::default() };
        for line in sql.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("--")) {
            let args = split_args(line.trim_end_matches(';'))?;
            let Some(cmd) = args.first().map(|a| text(a)) else { continue };
            if refused(&cmd) {
                return Err(Error::Query(format!("{cmd} streams replies forever and is not supported in the console")));
            }
            let v = self.run(&args)?;
            rs = match &v {
                R::Int(n) if changes_keys(&cmd) => ResultSet { affected: Some((*n).max(0) as u64), ..Default::default() },
                R::Okay | R::SimpleString(_) if changes_keys(&cmd) => ResultSet { affected: Some(1), ..Default::default() },
                // HSCAN NOVALUES lists fields only, so the grid must not pair them up.
                _ if cmd.eq_ignore_ascii_case("hscan") && args.iter().any(|a| a.eq_ignore_ascii_case(b"novalues")) => to_result("hscan novalues", v),
                _ => to_result(&cmd, v),
            };
        }
        rs.truncated = rs.rows.len() > limit;
        rs.rows.truncate(limit);
        rs.elapsed_ms = start.elapsed().as_millis();
        Ok(rs)
    }

    fn tables(&mut self) -> Result<Vec<TableInfo>> {
        Ok(vec![])
    }

    fn columns(&mut self, _table: &datrix_core::TableRef) -> Result<Vec<ColumnInfo>> {
        Ok(vec![])
    }

    fn objects(&mut self) -> Result<Vec<DbObject>> {
        let mut out = vec![];
        // Databases: their count is a server setting (managed services may hide CONFIG), key counts come from INFO.
        let count: i64 = redis::cmd("CONFIG").arg("GET").arg("databases").query::<std::collections::HashMap<String, i64>>(&mut self.c).ok().and_then(|m| m.get("databases").copied()).unwrap_or(16);
        let keyspace: String = redis::cmd("INFO").arg("keyspace").query(&mut self.c).unwrap_or_default();
        for i in 0..count.max(self.db + 1) {
            let keys = keyspace.lines().find_map(|l| l.strip_prefix(&format!("db{i}:keys="))).and_then(|r| r.split(',').next()).unwrap_or("0");
            let keys = format!("{keys} {}", if keys == "1" { "key" } else { "keys" });
            let detail = if i == self.db { format!("current · {keys}") } else { keys };
            out.push(DbObject::new("database", "", &format!("db{i}"), &detail, ""));
        }
        // Keys: SCAN pages until the cap, then TYPE and PTTL of all of them in one round trip.
        let (mut cursor, mut keys) = (0u64, Vec::<Vec<u8>>::new());
        loop {
            let (next, page): (u64, Vec<Vec<u8>>) = redis::cmd("SCAN").arg(cursor).arg("COUNT").arg(KEY_CAP).query(&mut self.c).map_err(q)?;
            keys.extend(page);
            cursor = next;
            // Whole pages only, so the cursor continues exactly after the listed keys.
            if cursor == 0 || keys.len() >= KEY_CAP {
                break;
            }
        }
        keys.sort();
        let mut p = redis::pipe();
        for k in &keys {
            p.cmd("TYPE").arg(k.as_slice()).cmd("PTTL").arg(k.as_slice());
        }
        let meta: Vec<(String, i64)> = if keys.is_empty() { vec![] } else { p.query(&mut self.c).map_err(q)? };
        for (k, (kind, ttl)) in keys.iter().zip(meta) {
            let detail = if ttl > 0 { format!("{kind} · {}", short_ttl(ttl)) } else { kind.clone() };
            out.push(DbObject::new("key", "", &text(k), &detail, &view_command(&kind, k)));
        }
        if cursor != 0 {
            out.push(DbObject::new("keypage", "", "More keys...", "SCAN", &format!("SCAN {cursor} COUNT {KEY_CAP}")));
        }
        let tool = |n: &str, cmd: &str| DbObject::new("tool", "", n, cmd, cmd);
        out.extend([
            tool("Server Info", "INFO"),
            tool("Session Manager", "CLIENT LIST"),
            tool("Slow Log", "SLOWLOG GET 128"),
            tool("Server Config", "CONFIG GET *"),
            tool("Memory Stats", "MEMORY STATS"),
        ]);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(l: &str) -> Vec<String> {
        split_args(l).unwrap().iter().map(|a| text(a)).collect()
    }

    #[test]
    fn console_lines_split_like_redis_cli() {
        assert_eq!(args(r#"  SET  "a b" 'it\'s'  x"#), ["SET", "a b", "it's", "x"]);
        assert_eq!(split_args(r#"SET k "\x00\xff\n""#).unwrap()[2], vec![0, 0xff, b'\n']);
        assert!(split_args("GET \"open").is_err() && split_args("GET \"a\"b").is_err() && split_args("GET \"\\xzz\"").is_err());
        assert!(split_args("   ").unwrap().is_empty());
        // Any key survives the trip through a sidebar command.
        let key = b"we\"ird \\ key\n\x01\xfe".to_vec();
        assert_eq!(split_args(&view_command("hash", &key)).unwrap(), vec![b"HGETALL".to_vec(), key]);
    }

    #[test]
    fn replies_become_grids() {
        let b = |s: &str| R::BulkString(s.as_bytes().to_vec());
        let rs = to_result("HGETALL", R::Map(vec![(b("f"), R::Int(1))]));
        assert_eq!((rs.columns, rs.rows), (vec!["key".to_string(), "value".into()], vec![vec![Value::Text("f".into()), Value::Int(1)]]));
        let rs = to_result("ZRANGE", R::Array(vec![R::Array(vec![b("m"), R::Double(1.5)]), R::Array(vec![b("n"), R::Double(2.0)])]));
        assert_eq!((rs.columns.len(), rs.rows[1][1].clone()), (2, Value::Float(2.0)));
        assert_eq!(to_result("LRANGE", R::Array(vec![b("a"), R::Nil])).rows, vec![vec![Value::Text("a".into())], vec![Value::Null]]);
        let rs = to_result("info", b("# Server\r\nredis_version:7.4.0\r\n\r\n# Clients\r\nconnected_clients:1\r\n"));
        assert_eq!(rs.rows[1], vec![Value::Text("Clients".into()), Value::Text("connected_clients".into()), Value::Text("1".into())]);
        assert_eq!(to_result("GET", R::BulkString(vec![0xff])).rows, vec![vec![Value::Blob(vec![0xff])]]);
        assert_eq!(to_result("SET", R::Okay).rows, vec![vec![Value::Text("OK".into())]]);
        assert_eq!(render(&R::Array(vec![b("id"), R::Array(vec![b("f"), b("v")])])), "[id, [f, v]]");
        let rs = to_result("SCAN", R::Array(vec![b("17"), R::Array(vec![b("a"), b("b")])]));
        assert_eq!((rs.columns, rs.rows), (vec!["key".to_string(), "next cursor".into()], vec![vec![Value::Text("a".into()), Value::Text("17".into())], vec![Value::Text("b".into()), Value::Null]]));
        let rs = to_result("hscan", R::Array(vec![b("0"), R::Array(vec![b("f"), b("v")])]));
        assert_eq!(rs.rows, vec![vec![Value::Text("f".into()), Value::Text("v".into()), Value::Text("0".into())]]);
        let rs = to_result("hscan novalues", R::Array(vec![b("0"), R::Array(vec![b("f"), b("g")])]));
        assert_eq!((rs.columns.len(), rs.rows.len()), (2, 2), "NOVALUES: one field per row");
        assert_eq!(to_result("SCAN", R::Array(vec![b("9"), R::Array(vec![])])).rows, vec![vec![Value::Null, Value::Text("9".into())]], "an empty page still carries its cursor");
        assert_eq!((db_index("").unwrap(), db_index("db3").unwrap(), db_index(" 2".trim()).unwrap()), (0, 3, 2));
        assert_eq!([short_ttl(1), short_ttl(45_000), short_ttl(2_772_000), short_ttl(18_000_000), short_ttl(300_000_000)], ["1s", "45s", "46m", "5h", "3d"]);
        assert!(db_index("x").is_err() && db_index("-1").is_err());
    }

    /// Needs a server: DATRIX_TEST_REDIS="host:port" (no password, TLS off). Works with Redis and Valkey.
    #[test]
    fn live_roundtrip() {
        let Ok(hp) = std::env::var("DATRIX_TEST_REDIS") else { return };
        let (h, p) = hp.split_once(':').unwrap();
        let cfg = ConnectionConfig {
            name: "t".into(),
            driver: "redis".into(),
            options: [("host", h), ("port", p), ("database", "db15"), ("tls", "off")].into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
        };
        let mut c = RedisDriver.connect(&cfg).unwrap();
        c.execute("FLUSHDB", 1).unwrap();
        let rs = c.execute("SET dx:s \"hello world\"\nHSET dx:h a 1 b 2\nRPUSH dx:l x y z\nZADD dx:z 1 m 2 n\nXADD dx:x * f v\nEXPIRE dx:s 100\nHGETALL dx:h", 100).unwrap();
        // RESP3 (Redis 6+, Valkey) answers a map, shown as key/value rows; Redis 5 (RESP2) a flat list.
        assert!((rs.columns == ["key", "value"] && rs.rows.len() == 2) || rs.rows.len() == 4, "{rs:?}");
        assert_eq!(c.execute("GET dx:s", 10).unwrap().rows, vec![vec![Value::Text("hello world".into())]]);
        let rs = c.execute("LRANGE dx:l 0 -1", 2).unwrap();
        assert!(rs.truncated && rs.rows.len() == 2);
        assert!(c.execute("HGET dx:s a", 1).is_err(), "WRONGTYPE is an error");
        assert!(c.execute("SUBSCRIBE ch", 1).is_err());
        assert_eq!(c.execute("SET dx:tmp 1", 1).unwrap().affected, Some(1));
        assert_eq!(c.execute("DEL dx:tmp dx:nope", 1).unwrap().affected, Some(1), "DEL reports the keys it removed");
        assert_eq!(c.execute("INCR dx:n", 1).unwrap().rows, vec![vec![Value::Int(1)]], "other replies stay results");
        c.execute("DEL dx:n", 1).unwrap();
        let objs = c.objects().unwrap();
        assert!(objs.iter().any(|o| o.kind == "database" && o.name == "db15" && o.detail.starts_with("current · 5")), "{objs:?}");
        let s = objs.iter().find(|o| o.kind == "key" && o.name == "dx:s").unwrap();
        assert_eq!(s.detail, "string · 1m", "TTL 100 s");
        // Every key's sidebar command runs.
        for o in objs.iter().filter(|o| o.kind == "key" || o.kind == "tool") {
            c.execute(&o.ddl, 100).unwrap_or_else(|e| panic!("{}: {e}", o.ddl));
        }
        assert!(c.execute("INFO server", 100).unwrap().rows.iter().any(|r| matches!(&r[1], Value::Text(f) if f == "redis_version" || f == "valkey_version")));
        c.execute("FLUSHDB", 1).unwrap();
    }
}
