//! Datrix core: the driver contract every database plugin implements.
//!
//! Drivers are deliberately synchronous and `Send`; the host runs them on worker
//! threads so the UI never blocks. The same trait can later be served
//! out-of-process (JSON-RPC over stdio) for isolated, separately-downloaded plugins.

pub mod catalog;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    /// The connection cannot be opened or, from a statement, was lost: nothing more can be done on it.
    #[error("connection failed: {0}")]
    Connect(String),
    #[error("{0}")]
    Query(String),
    #[error("unknown driver: {0}")]
    UnknownDriver(String),
}
pub type Result<T> = std::result::Result<T, Error>;

/// A single cell value, driver-neutral.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Null,
    Int(i64),
    Float(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Null => f.write_str("NULL"),
            Value::Int(i) => write!(f, "{i}"),
            Value::Float(x) => write!(f, "{x}"),
            Value::Text(s) => f.write_str(s),
            Value::Blob(b) => write!(f, "<{} bytes>", b.len()),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ResultSet {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    /// Rows affected, for statements that don't return rows.
    pub affected: Option<u64>,
    pub elapsed_ms: u128,
    /// True when the row limit cut the result short.
    pub truncated: bool,
}

/// A table or view. `schema` is `None` in databases without schemas and for `public`. A dot in `name` is part of the name.
///
/// On the plugin wire it is one string, as before this type existed: `schema.name`, or the bare name. A bare name with a
/// dot in it gets a leading dot (`.v1.0_data`), so the first dot always ends the schema.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "String", from = "String")]
pub struct TableRef {
    pub schema: Option<String>,
    pub name: String,
}

impl TableRef {
    /// `schema` may be empty.
    pub fn new(schema: &str, name: impl Into<String>) -> Self {
        Self { schema: (!matches!(schema, "" | "public")).then(|| schema.to_string()), name: name.into() }
    }
    /// The schema, if any, then the name.
    pub fn parts(&self) -> impl Iterator<Item = &str> {
        self.schema.as_deref().into_iter().chain([self.name.as_str()])
    }
}

/// For people to read: `v1.0_data` may be a table in `v1` or a name with a dot. Never take it apart again.
impl std::fmt::Display for TableRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.parts().collect::<Vec<_>>().join("."))
    }
}

/// Reads the wire form; use [`TableRef::new`] for a name that comes from a database.
impl From<String> for TableRef {
    fn from(s: String) -> Self {
        match s.split_once('.') {
            Some((schema, name)) => Self { schema: (!schema.is_empty()).then(|| schema.to_string()), name: name.to_string() },
            None => Self { schema: None, name: s },
        }
    }
}

impl From<&str> for TableRef {
    fn from(s: &str) -> Self {
        s.to_string().into()
    }
}

impl From<TableRef> for String {
    fn from(t: TableRef) -> Self {
        if t.schema.is_none() && t.name.contains('.') { format!(".{}", t.name) } else { t.to_string() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableInfo {
    pub name: TableRef,
    pub is_view: bool,
}

/// A non-table database object for the browser tree (database, schema, sequence, function, index,
/// role...). `kind` is a lowercase word the UI groups by; `ddl` is its source when cheap to get.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct DbObject {
    pub kind: String,
    /// Owning schema; empty for objects that live outside one (databases, roles).
    pub schema: String,
    pub name: String,
    /// Short facts shown beside the name (owner, size, arguments...).
    pub detail: String,
    pub ddl: String,
}

impl DbObject {
    pub fn new(kind: &str, schema: &str, name: &str, detail: &str, ddl: &str) -> Self {
        Self { kind: kind.into(), schema: schema.into(), name: name.into(), detail: detail.into(), ddl: ddl.into() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub primary_key: bool,
}

/// A foreign key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForeignKey {
    pub table: TableRef,
    pub columns: Vec<String>,
    pub ref_table: TableRef,
    pub ref_columns: Vec<String>,
}

/// What a connection is for, so that a production database is not mistaken for another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Environment {
    #[default]
    None,
    Dev,
    Test,
    Prod,
}

impl Environment {
    pub const ALL: [Self; 4] = [Self::None, Self::Dev, Self::Test, Self::Prod];
    /// As saved in [`ConnectionConfig::options`]; empty for none.
    pub fn key(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Dev => "dev",
            Self::Test => "test",
            Self::Prod => "prod",
        }
    }
    pub fn from_key(key: &str) -> Self {
        Self::ALL.into_iter().find(|e| e.key() == key).unwrap_or_default()
    }
}

/// Names in [`ConnectionConfig::options`] that Datrix itself reads. They are options and not fields because the struct
/// is also sent to driver plugins, where a new field would break the installed ones.
pub const OPT_ENVIRONMENT: &str = "environment";
pub const OPT_READ_ONLY: &str = "read_only";

/// Saved connection settings. Secrets never live here; they go in the OS keyring.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionConfig {
    pub name: String,
    pub driver: String,
    /// Driver-specific options (path, host, port, user, ...).
    pub options: BTreeMap<String, String>,
}

impl ConnectionConfig {
    pub fn environment(&self) -> Environment {
        self.options.get(OPT_ENVIRONMENT).map_or(Environment::None, |v| Environment::from_key(v))
    }
    pub fn read_only(&self) -> bool {
        self.options.get(OPT_READ_ONLY).is_some_and(|v| v == "on")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FieldKind {
    Text,
    Number,
    Password,
    File,
    /// On/off switch stored as "on" / "off". Shown under Advanced.
    Toggle,
}

/// One input of a driver's connection form. The UI renders forms from these.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: FieldKind,
    pub default: &'static str,
}

impl FieldSpec {
    pub const fn new(key: &'static str, label: &'static str, kind: FieldKind, default: &'static str) -> Self {
        Self { key, label, kind, default }
    }
}

/// Empty = the default port; anything else must be a valid port, or we would silently reach another server.
pub fn parse_port(raw: &str, default: u16) -> Result<u16> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(default);
    }
    raw.parse::<u16>().ok().filter(|p| *p != 0).ok_or_else(|| Error::Connect(format!("Port \"{raw}\" is not a valid port number (1-65535)")))
}

/// How a database spells SQL. This is the one place that knows dialect differences, so the
/// application layer never branches on a driver name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Dialect {
    /// Double-quoted identifiers, `''` is the only string escape (SQLite, PostgreSQL, ...).
    #[default]
    Ansi,
    /// Like [`Dialect::Ansi`], but binary literals are `'\x..'` (bytea): `X'..'` would read as a bit string.
    Postgres,
    /// Like [`Dialect::Ansi`], but there are no savepoints and any error ends the transaction: COMMIT then rolls back, and
    /// says nothing about it (DuckDB).
    DuckDb,
    /// Backtick identifiers; backslash is an escape character inside strings.
    MySql,
    /// `SELECT TOP n`, and paging needs `OFFSET .. FETCH` behind an `ORDER BY` (SQL Server).
    SqlServer,
    /// `FETCH FIRST n ROWS ONLY` / `OFFSET n ROWS`, statements without a trailing `;` (Oracle 12c+, DB2).
    Fetch,
    /// Double-quoted identifiers, backslash escapes inside strings, and row changes are
    /// `ALTER TABLE .. UPDATE / DELETE` mutations (ClickHouse).
    ClickHouse,
}

impl Dialect {
    pub fn for_driver(id: &str) -> Self {
        match id {
            "mysql" => Dialect::MySql,
            "postgres" => Dialect::Postgres,
            "duckdb" => Dialect::DuckDb,
            _ => Dialect::Ansi,
        }
    }
    /// Dialect from a server's self-description (`SELECT VERSION()` / `@@VERSION`, ODBC DBMS name).
    /// For generic ODBC/JDBC connections, where the driver id says nothing about the database.
    pub fn from_server(banner: &str) -> Option<Self> {
        let b = banner.to_lowercase();
        if b.contains("mysql") || b.contains("mariadb") {
            Some(Dialect::MySql)
        } else if b.contains("microsoft sql server") {
            Some(Dialect::SqlServer)
        } else if b.contains("oracle") || b.contains("db2") {
            Some(Dialect::Fetch)
        } else if b.contains("postgres") {
            Some(Dialect::Postgres)
        } else if b.contains("clickhouse") {
            Some(Dialect::ClickHouse)
        } else if b.contains("duckdb") {
            Some(Dialect::DuckDb)
        } else if b.contains("sqlite") {
            Some(Dialect::Ansi)
        } else {
            None
        }
    }
    /// Dialect of a catalog JDBC driver (the `jdbc_driver` option). Unknown ids keep the ANSI default.
    pub fn for_jdbc(preset: &str) -> Self {
        match preset {
            "mariadb" | "mysql" => Dialect::MySql,
            "sqlserver" => Dialect::SqlServer,
            "oracle" | "db2" => Dialect::Fetch,
            "postgresql" | "postgres" => Dialect::Postgres,
            "clickhouse" => Dialect::ClickHouse,
            _ => Dialect::Ansi,
        }
    }
    /// Makes the server refuse writes for the rest of the session, where every server of the dialect can. PostgreSQL
    /// can too, but behind PgBouncer the setting would reach the other clients of the pool.
    pub fn read_only_session(self) -> Option<&'static str> {
        match self {
            Dialect::MySql => Some("SET SESSION TRANSACTION READ ONLY"),
            _ => None,
        }
    }
    /// `SELECT * <rest>` cut to `n` rows; `rest` is `FROM ...` with any WHERE / ORDER BY. A statement
    /// terminator is added only where the dialect's drivers accept one.
    pub fn limited(self, rest: &str, n: usize) -> String {
        self.limited_cols("*", rest, n)
    }
    /// Like [`Dialect::limited`] with an explicit select list instead of `*`.
    pub fn limited_cols(self, list: &str, rest: &str, n: usize) -> String {
        match self {
            Dialect::SqlServer => format!("SELECT TOP {n} {list} {rest}"),
            Dialect::Fetch => format!("SELECT {list} {rest} FETCH FIRST {n} ROWS ONLY"),
            _ => format!("SELECT {list} {rest} LIMIT {n};"),
        }
    }
    /// Rows `offset..offset + n` of `body` (a single SELECT, no trailing `;`).
    pub fn page(self, body: &str, offset: usize, n: usize) -> String {
        match self {
            Dialect::SqlServer => format!("SELECT * FROM ({body}) AS datrix_page ORDER BY (SELECT NULL) OFFSET {offset} ROWS FETCH NEXT {n} ROWS ONLY"),
            Dialect::Fetch => format!("SELECT * FROM ({body}) datrix_page OFFSET {offset} ROWS FETCH NEXT {n} ROWS ONLY"),
            _ => format!("SELECT * FROM ({body}) AS datrix_page LIMIT {n} OFFSET {offset}"),
        }
    }
    pub fn quote_ident(self, s: &str) -> String {
        match self {
            Dialect::MySql => format!("`{}`", s.replace('`', "``")),
            Dialect::Ansi | Dialect::Postgres | Dialect::DuckDb | Dialect::SqlServer | Dialect::Fetch => format!("\"{}\"", s.replace('"', "\"\"")),
            // Backslash escapes inside quoted names too.
            Dialect::ClickHouse => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\"\"")),
        }
    }
    /// `UPDATE t SET .. WHERE ..`; on ClickHouse a mutation that has finished when the statement returns.
    pub fn update(self, table: &str, set: &str, wh: &str) -> String {
        match self {
            Dialect::ClickHouse => format!("ALTER TABLE {table} UPDATE {set} WHERE {wh} SETTINGS mutations_sync = 2"),
            _ => format!("UPDATE {table} SET {set} WHERE {wh}"),
        }
    }
    /// `DELETE FROM t WHERE ..`; on ClickHouse a mutation that has finished when the statement returns.
    pub fn delete(self, table: &str, wh: &str) -> String {
        match self {
            Dialect::ClickHouse => format!("ALTER TABLE {table} DELETE WHERE {wh} SETTINGS mutations_sync = 2"),
            _ => format!("DELETE FROM {table} WHERE {wh}"),
        }
    }
    pub fn quote_table(self, t: &TableRef) -> String {
        t.parts().map(|p| self.quote_ident(p)).collect::<Vec<_>>().join(".")
    }
    pub fn quote_str(self, s: &str) -> String {
        let s = s.replace('\'', "''");
        let s = if matches!(self, Dialect::MySql | Dialect::ClickHouse) { s.replace('\\', "\\\\") } else { s };
        // SQL Server reads a plain literal as varchar and turns characters outside the code page into `?`.
        // (Oracle/DB2 convert through the database character set; left plain until verified on a server.)
        let national = self == Dialect::SqlServer && !s.is_ascii();
        format!("{}'{s}'", if national { "N" } else { "" })
    }
}

/// A Redis / Valkey console argument in redis-cli syntax: always double-quoted, with `\" \\ \n \r \t` and `\xHH`
/// for other non-printable bytes, so any key or value survives being typed back in.
pub fn redis_quote(b: &[u8]) -> String {
    let mut s = String::from("\"");
    for &c in b {
        match c {
            b'"' => s.push_str("\\\""),
            b'\\' => s.push_str("\\\\"),
            b'\n' => s.push_str("\\n"),
            b'\r' => s.push_str("\\r"),
            b'\t' => s.push_str("\\t"),
            0x20..=0x7e => s.push(c as char),
            _ => s.push_str(&format!("\\x{c:02x}")),
        }
    }
    s.push('"');
    s
}

/// What a driver's editor takes. The UI and the use cases go by this, never by the driver's id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryLanguage {
    Sql,
    /// One Redis / Valkey command per line.
    RedisCommands,
    /// Kibana Dev Tools requests (`GET /_search` and a JSON body); text without a request line is SQL.
    Rest,
    /// MongoDB database commands as JSON documents.
    MongoJson,
}

impl QueryLanguage {
    /// The short name the editor shows, and the one the use cases take (`lang`).
    pub fn label(self) -> &'static str {
        match self {
            QueryLanguage::Sql => "SQL",
            QueryLanguage::RedisCommands => "CMD",
            QueryLanguage::Rest => "REST",
            QueryLanguage::MongoJson => "JSON",
        }
    }
}

/// What a driver can do, so the UI can say so up front instead of failing later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub transactions: bool,
    pub foreign_keys: bool,
    /// The statement that makes the server itself refuse writes for the rest of the session.
    pub read_only_session: Option<&'static str>,
    pub query_language: QueryLanguage,
    /// It has tables to browse, create, alter and diagram; without them the editor is a console.
    pub tables: bool,
    /// Its sidebar lists keys of numbered databases that one command can change together (Redis / Valkey).
    pub keys: bool,
}

impl Capabilities {
    pub fn for_driver(id: &str) -> Self {
        let read_only_session = if id == "sqlite" { Some("PRAGMA query_only = ON") } else { Dialect::for_driver(id).read_only_session() };
        let sql = Capabilities { transactions: true, foreign_keys: id != "odbc", read_only_session, query_language: QueryLanguage::Sql, tables: true, keys: false };
        // ODBC exposes no portable foreign-key metadata. Redis (MULTI is not BEGIN), Elasticsearch and MongoDB (whose
        // transactions span commands of a session, not a console) have neither, nor tables.
        let console = |query_language| Capabilities { transactions: false, foreign_keys: false, tables: false, query_language, ..sql };
        match id {
            "redis" => Capabilities { keys: true, ..console(QueryLanguage::RedisCommands) },
            "elastic" => console(QueryLanguage::Rest),
            "mongodb" => console(QueryLanguage::MongoJson),
            _ => sql,
        }
    }
}

/// Rows per [`Batch`]: small enough to show quickly, big enough to amortise the hand-off.
pub const BATCH_ROWS: usize = 500;

/// A slice of a streamed result. The first batch of every stream carries the column names (and may
/// have no rows, e.g. an empty table or a statement that returns nothing); later ones leave
/// `columns` empty.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Batch {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
}

/// How a stream finished.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StreamEnd {
    /// Also set for a SELECT that was cut short and changed something, with all the rows it ran over: it must not be run
    /// again to see more of them.
    pub affected: Option<u64>,
    pub elapsed_ms: u128,
    /// More rows existed than were delivered (row limit hit, or the consumer stopped early).
    pub truncated: bool,
}

/// Receives batches; return `Break` to stop the query early.
pub type Sink<'a> = &'a mut dyn FnMut(Batch) -> std::ops::ControlFlow<()>;

/// Interrupts whatever the connection is running. Callable from any thread while a worker
/// thread is blocked inside the driver.
pub type Canceller = std::sync::Arc<dyn Fn() + Send + Sync>;

/// Delivers an already-complete result through a sink, in batches.
pub fn emit(rs: ResultSet, sink: Sink) -> StreamEnd {
    let end = StreamEnd { affected: rs.affected, elapsed_ms: rs.elapsed_ms, truncated: rs.truncated };
    let mut rows = rs.rows.into_iter().peekable();
    let mut first = Batch { columns: rs.columns, rows: vec![] };
    loop {
        first.rows.extend(rows.by_ref().take(BATCH_ROWS));
        let done = rows.peek().is_none();
        if sink(std::mem::take(&mut first)).is_break() {
            return StreamEnd { truncated: end.truncated || !done, ..end };
        }
        if done {
            return end;
        }
    }
}

/// Runs a stream to completion and gathers it into one [`ResultSet`].
pub fn collect(run: impl FnOnce(Sink) -> Result<StreamEnd>) -> Result<ResultSet> {
    let mut rs = ResultSet::default();
    let end = run(&mut |b| {
        if rs.columns.is_empty() {
            rs.columns = b.columns;
        }
        rs.rows.extend(b.rows);
        std::ops::ControlFlow::Continue(())
    })?;
    (rs.affected, rs.elapsed_ms, rs.truncated) = (end.affected, end.elapsed_ms, end.truncated);
    Ok(rs)
}

pub trait Connection: Send {
    /// Runs `sql`, returning at most `limit` rows (sets `truncated` if more existed).
    fn execute(&mut self, sql: &str, limit: usize) -> Result<ResultSet>;
    /// Like [`execute`](Self::execute) but hands rows over in batches as they are read, so memory
    /// stays bounded and the caller can stop early. The default runs `execute` and slices the
    /// result; drivers that can read lazily override it.
    fn stream(&mut self, sql: &str, limit: usize, sink: Sink) -> Result<StreamEnd> {
        Ok(emit(self.execute(sql, limit)?, sink))
    }
    /// A handle that interrupts a running statement from another thread, if the driver can.
    fn canceller(&self) -> Option<Canceller> {
        None
    }
    /// Whether a transaction is open, where the driver can tell without asking the server.
    fn in_transaction(&self) -> Option<bool> {
        None
    }
    /// Cancelling had to close the connection or it was [lost](Self::lost), so its transaction is gone;
    /// [`reopen`](Self::reopen) opens it again.
    fn closed(&self) -> bool {
        false
    }
    /// The server or the network ended the connection: not the user, with a cancel.
    fn lost(&self) -> bool {
        false
    }
    /// Opens the connection again if it is [`closed`](Self::closed); true when that was needed. Whatever was open with it (a
    /// transaction, temporary tables) is gone, so this is only for the start of a piece of work, never inside one.
    fn reopen(&mut self) -> Result<bool> {
        Ok(false)
    }
    fn tables(&mut self) -> Result<Vec<TableInfo>>;
    /// Everything else worth browsing (schemas, sequences, functions, roles...). Best effort:
    /// drivers skip what the user may not read. The default is "nothing", which keeps a flat table list.
    fn objects(&mut self) -> Result<Vec<DbObject>> {
        Ok(vec![])
    }
    fn columns(&mut self, table: &TableRef) -> Result<Vec<ColumnInfo>>;
    /// Every foreign key in the database. Drivers that can't tell return none.
    fn foreign_keys(&mut self) -> Result<Vec<ForeignKey>> {
        Ok(vec![])
    }
}

pub trait Driver: Send + Sync {
    fn id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn fields(&self) -> Vec<FieldSpec>;
    fn connect(&self, cfg: &ConnectionConfig) -> Result<Box<dyn Connection>>;
    fn dialect(&self) -> Dialect {
        Dialect::for_driver(self.id())
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities::for_driver(self.id())
    }
}

/// Installed drivers. Only drivers the user installed are registered.
#[derive(Default)]
pub struct Registry {
    drivers: BTreeMap<&'static str, Box<dyn Driver>>,
}

impl Registry {
    /// Adds a driver. The first registration of an id wins, so an installed plugin can never shadow a
    /// built-in one; returns false when the id was already taken.
    pub fn register(&mut self, d: Box<dyn Driver>) -> bool {
        match self.drivers.entry(d.id()) {
            std::collections::btree_map::Entry::Occupied(_) => false,
            std::collections::btree_map::Entry::Vacant(v) => {
                v.insert(d);
                true
            }
        }
    }
    pub fn connect(&self, cfg: &ConnectionConfig) -> Result<Box<dyn Connection>> {
        self.drivers
            .get(cfg.driver.as_str())
            .ok_or_else(|| Error::UnknownDriver(cfg.driver.clone()))?
            .connect(cfg)
    }
    pub fn get(&self, id: &str) -> Option<&dyn Driver> {
        self.drivers.get(id).map(|d| &**d)
    }
    pub fn ids(&self) -> impl Iterator<Item = &&'static str> {
        self.drivers.keys()
    }
}

/// Drivers Datrix knows about even when they are not installed, so the new-connection wizard can
/// show the whole list and the right fields before any download. The drivers themselves reuse
/// [`known_fields`], so the two cannot drift apart.
pub struct KnownDriver {
    pub id: &'static str,
    pub name: &'static str,
    pub blurb: &'static str,
}

pub const KNOWN_DRIVERS: &[KnownDriver] = &[
    KnownDriver { id: "sqlite", name: "SQLite", blurb: "A single file, or in memory" },
    KnownDriver { id: "duckdb", name: "DuckDB", blurb: "A single file for analytics, or in memory" },
    KnownDriver { id: "postgres", name: "PostgreSQL", blurb: "Server over the network" },
    KnownDriver { id: "mysql", name: "MySQL / MariaDB", blurb: "Server over the network" },
    KnownDriver { id: "redis", name: "Redis / Valkey", blurb: "Key-value server, command console" },
    KnownDriver { id: "elastic", name: "Elasticsearch / OpenSearch", blurb: "Search server, REST console and SQL" },
    KnownDriver { id: "mongodb", name: "MongoDB", blurb: "Document database, JSON command console" },
    KnownDriver { id: "odbc", name: "ODBC (generic)", blurb: "Any database with an ODBC driver" },
    KnownDriver { id: "jdbc", name: "JDBC (custom jar, needs Java)", blurb: "Any database: point Datrix at a JDBC driver jar yourself" },
];

/// Connection form fields for a driver id; empty for an unknown id.
pub fn known_fields(id: &str) -> Vec<FieldSpec> {
    use FieldKind::*;
    let server = |port, db, user| {
        vec![
            FieldSpec::new("host", "Host", Text, "localhost"),
            FieldSpec::new("port", "Port", Number, port),
            FieldSpec::new("database", "Database", Text, db),
            FieldSpec::new("user", "User", Text, user),
            FieldSpec::new("password", "Password", Password, ""),
            // Secure by default: verified TLS. Set to "off" for local/dev servers without TLS.
            FieldSpec::new("tls", "Use TLS (verify server certificate)", Toggle, "on"),
        ]
    };
    match id {
        "sqlite" | "duckdb" => vec![FieldSpec::new("path", "Database file (:memory: = throwaway)", File, "")],
        "postgres" => server("5432", "postgres", "postgres"),
        "mysql" => server("3306", "", "root"),
        // `database` is the database number (0-15 by default); `user` only for ACL users (Redis 6+).
        "redis" => vec![
            FieldSpec::new("host", "Host", Text, "localhost"),
            FieldSpec::new("port", "Port", Number, "6379"),
            FieldSpec::new("database", "Database number", Number, "0"),
            FieldSpec::new("user", "User (optional, ACL)", Text, ""),
            FieldSpec::new("password", "Password", Password, ""),
            FieldSpec::new("tls", "Use TLS (verify server certificate)", Toggle, "on"),
        ],
        // An API key wins over user and password. ES 8 starts with a self-signed certificate: switch `verify` off for it.
        "elastic" => vec![
            FieldSpec::new("host", "Host", Text, "localhost"),
            FieldSpec::new("port", "Port", Number, "9200"),
            FieldSpec::new("user", "User (optional)", Text, ""),
            FieldSpec::new("password", "Password", Password, ""),
            FieldSpec::new("api_key", "API key (optional)", Password, ""),
            FieldSpec::new("tls", "Use HTTPS", Toggle, "on"),
            FieldSpec::new("verify", "Verify server certificate", Toggle, "on"),
        ],
        // A connection string (replica sets, `mongodb+srv://`) wins over host and port; user and password win over its own.
        "mongodb" => vec![
            FieldSpec::new("host", "Host", Text, "localhost"),
            FieldSpec::new("port", "Port", Number, "27017"),
            FieldSpec::new("database", "Database", Text, ""),
            FieldSpec::new("user", "User (optional)", Text, ""),
            FieldSpec::new("password", "Password", Password, ""),
            FieldSpec::new("auth_source", "Authentication database (empty = admin)", Text, ""),
            FieldSpec::new("tls", "Use TLS (verify server certificate)", Toggle, "on"),
            FieldSpec::new("uri", "Connection string (optional, mongodb:// or mongodb+srv://, without the password)", Text, ""),
        ],
        "odbc" => vec![
            FieldSpec::new("connection_string", "DSN or connection string (e.g. DSN=mydb or Driver={...};Server=...)", Text, ""),
            FieldSpec::new("user", "User (optional)", Text, ""),
            FieldSpec::new("password", "Password (optional)", Password, ""),
        ],
        "jdbc" => vec![
            FieldSpec::new("url", "JDBC URL (jdbc:...)", Text, ""),
            FieldSpec::new("driver_class", "Driver class", Text, ""),
            FieldSpec::new("jars", "Driver jar path(s), ';' separated", File, ""),
            FieldSpec::new("user", "User", Text, ""),
            FieldSpec::new("password", "Password", Password, ""),
            FieldSpec::new("java", "Java executable", Text, "java"),
        ],
        // A catalog JDBC driver (`jdbc_driver` option): the URL, class and jars come from the catalog,
        // so only the usual server fields are asked; the rest are optional overrides under Advanced.
        "jdbc-preset" => vec![
            FieldSpec::new("host", "Host", Text, "localhost"),
            FieldSpec::new("port", "Port", Number, ""),
            FieldSpec::new("database", "Database", Text, ""),
            FieldSpec::new("user", "User", Text, ""),
            FieldSpec::new("password", "Password", Password, ""),
            // Only offered for drivers that have a switch for it (see `datrix_plugins::jdbc::tls_off_suffix`).
            FieldSpec::new("tls", "Use TLS (verify server certificate)", Toggle, "on"),
            FieldSpec::new("url", "JDBC URL override (empty = built from the General page)", Text, ""),
            FieldSpec::new("driver_class", "Driver class override", Text, ""),
            FieldSpec::new("jars", "Extra jar path(s), ';' separated", File, ""),
            FieldSpec::new("java", "Java executable", Text, "java"),
        ],
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emit_batches_and_collect_roundtrip() {
        let rows: Vec<Vec<Value>> = (0..1203).map(|i| vec![Value::Int(i)]).collect();
        let rs = ResultSet { columns: vec!["n".into()], rows, ..Default::default() };
        let mut sizes = vec![];
        emit(rs.clone(), &mut |b| {
            sizes.push((b.columns.len(), b.rows.len()));
            std::ops::ControlFlow::Continue(())
        });
        assert_eq!(sizes, [(1, 500), (0, 500), (0, 203)]);
        let back = collect(|s| Ok(emit(rs.clone(), s))).unwrap();
        assert_eq!((back.columns.len(), back.rows.len(), back.truncated), (1, 1203, false));
        // an empty result still delivers its header
        let mut n = 0;
        emit(ResultSet { columns: vec!["a".into()], ..Default::default() }, &mut |b| {
            n += b.columns.len();
            std::ops::ControlFlow::Continue(())
        });
        assert_eq!(n, 1);
        // stopping early marks the result truncated
        let end = emit(rs, &mut |_| std::ops::ControlFlow::Break(()));
        assert!(end.truncated);
    }

    #[test]
    fn clickhouse_escapes_backslashes_and_mutates() {
        let d = Dialect::ClickHouse;
        assert_eq!(Dialect::for_jdbc("clickhouse"), d);
        assert_eq!(Dialect::from_server("ClickHouse"), Some(d));
        // `\'` ends nothing in ClickHouse unless the backslash itself is escaped.
        assert_eq!(d.quote_str("a\\' OR 1=1 --"), "'a\\\\'' OR 1=1 --'");
        assert_eq!(d.quote_ident("a\\b\"c"), "\"a\\\\b\"\"c\"");
        assert_eq!(d.update("t", "a = 1", "id = 2"), "ALTER TABLE t UPDATE a = 1 WHERE id = 2 SETTINGS mutations_sync = 2");
        assert_eq!(d.delete("t", "id = 2"), "ALTER TABLE t DELETE WHERE id = 2 SETTINGS mutations_sync = 2");
        assert_eq!(Dialect::Ansi.update("t", "a = 1", "id = 2"), "UPDATE t SET a = 1 WHERE id = 2");
    }

    #[test]
    fn dialects_quote_differently() {
        assert_eq!(Dialect::Ansi.quote_table(&"a.b\"c".into()), "\"a\".\"b\"\"c\"");
        assert_eq!(Dialect::MySql.quote_table(&"a.b".into()), "`a`.`b`");
        assert_eq!(Dialect::Ansi.quote_str("it's \\"), "'it''s \\'");
        assert_eq!(Dialect::MySql.quote_str("it's \\"), "'it''s \\\\'");
        assert_eq!(parse_port("", 5432).unwrap(), 5432);
        assert_eq!(parse_port(" 6543 ", 5432).unwrap(), 6543);
        assert!(parse_port("54a32", 5432).is_err() && parse_port("70000", 5432).is_err() && parse_port("0", 5432).is_err());
        assert_eq!(Dialect::SqlServer.quote_str("日本語 it's"), "N'日本語 it''s'");
        assert_eq!(Dialect::SqlServer.quote_str("plain"), "'plain'");
        assert_eq!(Dialect::MySql.quote_str("日本語"), "'日本語'");
        assert_eq!(Dialect::for_driver("mysql"), Dialect::MySql);
        assert_eq!(Dialect::from_server("8.0.36-MySQL Community"), Some(Dialect::MySql));
        assert_eq!(Dialect::from_server("10.11.2-MariaDB"), Some(Dialect::MySql));
        // What `SELECT @@version_comment` returns on a stock server (VERSION() is just "8.4.13" there).
        assert_eq!(Dialect::from_server("MySQL Community Server - GPL"), Some(Dialect::MySql));
        assert_eq!(Dialect::from_server("mariadb.org binary distribution"), Some(Dialect::MySql));
        assert_eq!(Dialect::from_server("8.4.13"), None);
        assert_eq!(Dialect::from_server("Microsoft SQL Server 2022"), Some(Dialect::SqlServer));
        assert_eq!(Dialect::from_server("PostgreSQL 17"), Some(Dialect::Postgres));
        assert_eq!(Dialect::for_driver("postgres"), Dialect::Postgres);
        assert_eq!((Dialect::for_driver("duckdb"), Dialect::from_server("DuckDB v2.0.1")), (Dialect::DuckDb, Some(Dialect::DuckDb)));
        assert_eq!(Dialect::from_server("whatever"), None);
        assert_eq!([Dialect::for_jdbc("mariadb"), Dialect::for_jdbc("sqlserver"), Dialect::for_jdbc("oracle"), Dialect::for_jdbc("clickhouse")], [Dialect::MySql, Dialect::SqlServer, Dialect::Fetch, Dialect::ClickHouse]);
        assert_eq!(Dialect::Ansi.limited("FROM t", 5), "SELECT * FROM t LIMIT 5;");
        assert_eq!(Dialect::SqlServer.limited("FROM t", 5), "SELECT TOP 5 * FROM t");
        assert_eq!(Dialect::Fetch.limited("FROM t", 5), "SELECT * FROM t FETCH FIRST 5 ROWS ONLY");
        assert!(Dialect::Fetch.page("SELECT 1", 10, 5).ends_with("OFFSET 10 ROWS FETCH NEXT 5 ROWS ONLY"));
        assert!(!Capabilities::for_driver("odbc").foreign_keys && Capabilities::for_driver("jdbc").foreign_keys);
        let langs = ["sqlite", "jdbc", "redis", "elastic", "mongodb"].map(|id| Capabilities::for_driver(id).query_language.label());
        assert_eq!(langs, ["SQL", "SQL", "CMD", "REST", "JSON"]);
        assert!(Capabilities::for_driver("redis").keys && !Capabilities::for_driver("mongodb").tables && Capabilities::for_driver("odbc").tables);
        assert_eq!(Dialect::Postgres.quote_table(&"qa.Odd.Name".into()), "\"qa\".\"Odd.Name\"");
    }

    #[test]
    fn a_dot_in_a_table_name_survives_quoting_and_the_wire() {
        for (schema, name, wire, quoted) in [
            ("", "t", "t", "\"t\""),
            ("public", "t", "t", "\"t\""),
            ("qa", "t", "qa.t", "\"qa\".\"t\""),
            ("", "v1.0_data", ".v1.0_data", "\"v1.0_data\""),
            ("", ".x", "..x", "\".x\""),
            ("qa", "v1.0_data", "qa.v1.0_data", "\"qa\".\"v1.0_data\""),
        ] {
            let t = TableRef::new(schema, name);
            assert_eq!(String::from(t.clone()), wire);
            assert_eq!(TableRef::from(wire), t);
            assert_eq!(Dialect::Ansi.quote_table(&t), quoted);
        }
        assert_eq!(TableRef::new("", "v1.0_data").to_string(), "v1.0_data");
        assert_ne!(TableRef::new("", "v1.0_data"), TableRef::new("v1", "0_data"));
    }
}
