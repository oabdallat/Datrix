//! Round trips against real servers: DATRIX_TEST_PG, DATRIX_TEST_MYSQL (MySQL or MariaDB) and DATRIX_TEST_MONGO, each
//! `host:port` as for the driver tests. The vendor's tools must be on PATH. Uses databases named `datrix_bk_*` and drops them.

use datrix_application::commands::prepare_target;
use datrix_application::queries::backup_target::{self, Holds, Product};
use datrix_backup::{Control, STOPPED, Server, Version, backup, restore};
use datrix_core::{Connection, ConnectionConfig, Driver};
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Live {
    product: Product,
    driver: Box<dyn Driver>,
    cfg: ConnectionConfig,
    version: Version,
    dir: PathBuf,
    /// Dropped at the end, also when a test fails.
    dbs: Vec<String>,
}

impl Live {
    fn new(product: Product, test: &str, dbs: &[&str]) -> Option<Self> {
        let (var, id, user, driver): (_, _, _, Box<dyn Driver>) = match product {
            Product::Postgres => ("DATRIX_TEST_PG", "postgres", "postgres", Box::new(datrix_postgres::PostgresDriver)),
            Product::MySql => ("DATRIX_TEST_MYSQL", "mysql", "root", Box::new(datrix_mysql::MysqlDriver)),
            Product::Mongo => ("DATRIX_TEST_MONGO", "mongodb", "", Box::new(datrix_mongodb::MongoDriver)),
            Product::Oracle | Product::Db2 => unreachable!("see live_schema.rs"),
        };
        let hp = std::env::var(var).ok()?;
        let (h, p) = hp.rsplit_once(':').unwrap();
        let mut options = vec![("host", h), ("port", p), ("tls", "off"), ("database", if product == Product::Mongo { "datrix_test" } else { "datrix" })];
        if product != Product::Mongo {
            options.extend([("user", user), ("password", "datrix")]);
        }
        let cfg = ConnectionConfig { name: "t".into(), driver: id.into(), options: options.into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() };
        let dir = std::env::temp_dir().join(format!("datrix-live-{id}-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut l = Self { product, driver, cfg, version: Version { major: 0, mariadb: false }, dir, dbs: dbs.iter().map(|d| d.to_string()).collect() };
        let (major, mariadb) = backup_target::version(l.open("").as_mut(), product).unwrap();
        l.version = Version { major, mariadb };
        l.drop_all();
        Some(l)
    }

    /// A connection to `db`, or to the server when it is empty.
    fn open(&self, db: &str) -> Box<dyn Connection> {
        let mut cfg = self.cfg.clone();
        if !db.is_empty() {
            cfg.options.insert("database".into(), db.into());
        }
        self.driver.connect(&cfg).unwrap()
    }

    fn holds(&self, db: &str) -> Holds {
        if self.product != Product::Postgres {
            return backup_target::holds(self.open("").as_mut(), self.product, db).unwrap();
        }
        if backup_target::exists(self.open("").as_mut(), self.product, db).unwrap() { backup_target::holds(self.open(db).as_mut(), self.product, db).unwrap() } else { Holds::Missing }
    }

    fn create(&self, db: &str, statements: &[&str]) {
        prepare_target::execute(self.open("").as_mut(), self.product, db, Holds::Missing).unwrap();
        run(self.open(db).as_mut(), statements);
    }

    fn drop_all(&self) {
        let mut c = self.open("");
        for db in &self.dbs {
            let _ = match self.product {
                Product::Postgres => c.execute(&format!("DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)", db.replace('"', "\"\"")), 1),
                Product::MySql => c.execute(&format!("DROP DATABASE IF EXISTS `{}`", db.replace('`', "``")), 1),
                Product::Mongo => c.execute(&format!(r#"{{"dropDatabase":1,"$db":"{db}"}}"#), 1),
                Product::Oracle | Product::Db2 => unreachable!(),
            };
        }
    }

    fn server(&self) -> Server {
        Server::new(&self.cfg).unwrap()
    }

    fn backup(&self, db: &str, file: &str) -> PathBuf {
        let f = self.dir.join(file);
        backup(&self.server(), self.version, db, &f, &Control::default()).unwrap();
        f
    }

    fn restore(&self, db: &str, file: &Path, ctl: &Control) -> Result<(), String> {
        let holds = self.holds(db);
        restore(&self.server(), self.version, db, file, ctl, &mut || prepare_target::execute(self.open("").as_mut(), self.product, db, holds).map_err(|e| e.to_string()))
    }

    /// A control that is stopped as soon as something was copied.
    fn stopping(&self) -> Arc<Control> {
        let ctl = Arc::new(Control::default());
        let c = ctl.clone();
        std::thread::spawn(move || {
            let start = std::time::Instant::now();
            while c.bytes() == 0 && start.elapsed().as_secs() < 60 {
                std::thread::yield_now();
            }
            c.stop();
        });
        ctl
    }

    /// A backup that is stopped leaves the old file, and no other.
    fn stop_a_backup(&self, db: &str) {
        let f = self.dir.join("stopped");
        std::fs::write(&f, "old").unwrap();
        assert_eq!(backup(&self.server(), self.version, db, &f, &self.stopping()).unwrap_err(), STOPPED);
        assert_eq!(std::fs::read(&f).unwrap(), b"old");
        assert!(!self.dir.join("stopped.part").exists());
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.drop_all();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn run(c: &mut dyn Connection, statements: &[&str]) {
    for s in statements {
        c.execute(s, 1).unwrap_or_else(|e| panic!("{e}: {s}"));
    }
}

/// What these queries say, as text to compare.
fn print(c: &mut dyn Connection, queries: &[&str]) -> Vec<String> {
    let mut out = vec![];
    for q in queries {
        let rs = c.execute(q, 10_000).unwrap_or_else(|e| panic!("{e}: {q}"));
        assert!(!rs.rows.is_empty(), "nothing to compare: {q}");
        out.extend(rs.rows.iter().map(|r| format!("{q}: {r:?}")));
    }
    out
}

fn same(a: &[String], b: &[String]) {
    for (a, b) in a.iter().zip(b) {
        assert_eq!(a, b);
    }
    assert_eq!(a.len(), b.len());
}

const PG: &[&str] = &[
    "CREATE EXTENSION pg_trgm",
    "CREATE SCHEMA \"Odd schema\"",
    "CREATE TYPE mood AS ENUM ('sad', 'ok')",
    "CREATE DOMAIN positive AS int CHECK (VALUE > 0)",
    "CREATE TYPE pair AS (a int, b text)",
    "CREATE FUNCTION twice(i bigint) RETURNS bigint LANGUAGE sql IMMUTABLE AS 'SELECT $1 * 2'",
    "CREATE PROCEDURE nothing() LANGUAGE plpgsql AS 'BEGIN END'",
    "CREATE TABLE parent(id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY, n text NOT NULL)",
    "INSERT INTO parent(n) VALUES ('a'), ('b')",
    "CREATE TABLE t(id bigint PRIMARY KEY, p int REFERENCES parent ON DELETE CASCADE, f float8, d numeric(30, 10), t text, b bytea, j jsonb, m mood, q positive, r pair, a text[], ts timestamptz, g bigint GENERATED ALWAYS AS (twice(id)) STORED)",
    "INSERT INTO t(id, p, f, d, t, b, j, m, q, r, a, ts) VALUES (9007199254740993, 1, 'NaN', 'NaN', E'\u{1f600} caf\u{e9}\\n\\\\.\\ttab', '\\x00ff27', '{\"a\": [1, null]}', 'ok', 5, '(1,x)', '{a,NULL,\"b,c\"}', '2026-12-24 10:00+02'), (2, NULL, '-Infinity', 0.1, '', '', NULL, NULL, NULL, NULL, NULL, 'infinity'), (3, 2, 1e-300, 12345678901234567890.0123456789, NULL, NULL, 'null', 'sad', 1, NULL, '{}', NULL)",
    "CREATE INDEX t_expr ON t (lower(t)) WHERE id > 1",
    "CREATE INDEX t_trgm ON t USING gin (t gin_trgm_ops)",
    "CREATE TABLE \"Odd schema\".\"T \"\"q\"\"\"(\"A b\" int DEFAULT 7, CHECK (\"A b\" <> 3))",
    "INSERT INTO \"Odd schema\".\"T \"\"q\"\"\" VALUES (1)",
    "CREATE TABLE part(k int, v text) PARTITION BY RANGE (k)",
    "CREATE TABLE part_1 PARTITION OF part FOR VALUES FROM (0) TO (10)",
    "INSERT INTO part VALUES (1, 'x')",
    "CREATE VIEW v AS SELECT id, t FROM t",
    "CREATE MATERIALIZED VIEW mv AS SELECT count(*) AS n FROM t",
    "CREATE SEQUENCE s START 100",
    "SELECT nextval('s'), nextval('s')",
    "CREATE FUNCTION trg() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN NEW.n := upper(NEW.n); RETURN NEW; END'",
    "CREATE TRIGGER up BEFORE INSERT ON parent FOR EACH ROW EXECUTE FUNCTION trg()",
    "CREATE FUNCTION ev() RETURNS event_trigger LANGUAGE plpgsql AS 'BEGIN END'",
    "CREATE EVENT TRIGGER et ON ddl_command_end EXECUTE FUNCTION ev()",
    "ALTER TABLE parent ENABLE ROW LEVEL SECURITY",
    "CREATE POLICY pol ON parent USING (id > 0)",
    "COMMENT ON TABLE t IS 'it''s a table'",
    "DO $$ BEGIN PERFORM lo_from_bytea(4242, '\\x0102ff'); END $$",
];

const PG_PRINT: &[&str] = &[
    "SELECT n.nspname, c.relname, c.relkind, c.relispartition, obj_description(c.oid) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname !~ '^pg_' AND n.nspname <> 'information_schema' ORDER BY 1, 2",
    "SELECT attrelid::regclass::text, attname, format_type(atttypid, atttypmod), attnotnull, attidentity, attgenerated, pg_get_expr(adbin, adrelid) FROM pg_attribute JOIN pg_class c ON c.oid = attrelid LEFT JOIN pg_attrdef ON adrelid = attrelid AND adnum = attnum WHERE attnum > 0 AND relkind IN ('r', 'p', 'v', 'm') AND relnamespace IN ('public'::regnamespace, '\"Odd schema\"'::regnamespace) ORDER BY 1, attnum",
    "SELECT schemaname, indexname, indexdef FROM pg_indexes WHERE schemaname !~ '^pg_' ORDER BY 1, 2",
    "SELECT conrelid::regclass::text, conname, pg_get_constraintdef(oid) FROM pg_constraint WHERE connamespace IN ('public'::regnamespace, '\"Odd schema\"'::regnamespace) ORDER BY 1, 2",
    "SELECT proname, pg_get_functiondef(p.oid) FROM pg_proc p WHERE proname IN ('twice', 'nothing', 'trg', 'ev') ORDER BY 1",
    "SELECT tgname, pg_get_triggerdef(oid) FROM pg_trigger WHERE NOT tgisinternal ORDER BY 1",
    "SELECT evtname, evtevent FROM pg_event_trigger",
    "SELECT polname, pg_get_expr(polqual, polrelid) FROM pg_policy",
    "SELECT viewname, definition FROM pg_views WHERE schemaname = 'public'",
    "SELECT typname, typtype FROM pg_type WHERE typname IN ('mood', 'positive', 'pair') ORDER BY 1",
    "SELECT extname FROM pg_extension ORDER BY 1",
    "SELECT nspowner::regrole::text, nspacl::text FROM pg_namespace WHERE nspname = 'public' AND nspacl IS NOT NULL",
    "SELECT sequencename, last_value FROM pg_sequences ORDER BY 1",
    "SELECT oid, encode(lo_get(oid), 'hex') FROM pg_largeobject_metadata",
    "SELECT t::text FROM t ORDER BY id",
    "SELECT p::text FROM parent p ORDER BY id",
    "SELECT x::text FROM \"Odd schema\".\"T \"\"q\"\"\" x",
    "SELECT tableoid::regclass::text, k, v FROM part",
    "SELECT n FROM mv",
];

#[test]
fn postgres_round_trip() {
    let new = "datrix_bk_a\"b`c'd $e *";
    let dash = "-datrix_bk_dash=1";
    let Some(l) = Live::new(Product::Postgres, "trip", &["datrix_bk_pg", new, dash]) else { return };
    // The owner does not exist where it is restored.
    let mut server = l.open("");
    let _ = server.execute("DROP ROLE IF EXISTS datrix_bk_owner", 1);
    run(server.as_mut(), &["CREATE ROLE datrix_bk_owner"]);
    l.create("datrix_bk_pg", PG);
    run(l.open("datrix_bk_pg").as_mut(), &["ALTER TABLE parent OWNER TO datrix_bk_owner", "GRANT SELECT ON t TO datrix_bk_owner"]);
    // Nor does the place its owner kept a table in.
    let place = l.version.major >= 15;
    if place {
        let _ = server.execute("DROP TABLESPACE IF EXISTS datrix_bk_space", 1);
        run(server.as_mut(), &["SET allow_in_place_tablespaces = on", "CREATE TABLESPACE datrix_bk_space LOCATION ''"]);
        run(l.open("datrix_bk_pg").as_mut(), &["ALTER TABLE part_1 SET TABLESPACE datrix_bk_space"]);
    }
    let want = print(l.open("datrix_bk_pg").as_mut(), PG_PRINT);
    let file = l.backup("datrix_bk_pg", "a.dump");
    run(server.as_mut(), &["DROP DATABASE datrix_bk_pg", "DROP ROLE datrix_bk_owner"]);
    if place {
        run(server.as_mut(), &["DROP TABLESPACE datrix_bk_space"]);
    }
    let info = datrix_backup::inspect(&file).unwrap();
    assert_eq!((info.major, info.database.as_deref()), (Some(l.version.major), Some("datrix_bk_pg")), "{info:?}");
    assert!(info.made.is_some());

    assert_eq!(l.holds(new), Holds::Missing);
    l.restore(new, &file, &Control::default()).unwrap();
    same(&want, &print(l.open(new).as_mut(), PG_PRINT));
    run(l.open(new).as_mut(), &["INSERT INTO parent(n) VALUES ('c')"]);
    assert!(print(l.open(new).as_mut(), &["SELECT id, n FROM parent WHERE id = 3"])[0].contains('C'), "the identity goes on and the trigger works");

    // Over a copy that has everything already, and more.
    run(l.open(new).as_mut(), &["CREATE TABLE only_old(a int)", "CREATE SCHEMA old_too", "DO $$ BEGIN PERFORM lo_from_bytea(77, 'x'); END $$"]);
    assert!(matches!(l.holds(new), Holds::Objects(n) if n > 10));
    l.restore(new, &file, &Control::default()).unwrap();
    same(&want, &print(l.open(new).as_mut(), PG_PRINT));

    l.create(dash, &[]);
    assert_eq!(l.holds(dash), Holds::Empty);
    l.restore(dash, &file, &Control::default()).unwrap();
    same(&want, &print(l.open(dash).as_mut(), PG_PRINT));
}

#[test]
fn postgres_failure_and_stop_keep_the_old_copy() {
    let Some(l) = Live::new(Product::Postgres, "fail", &["datrix_bk_fail", "datrix_bk_old"]) else { return };
    let mut server = l.open("");
    let _ = server.execute("DROP ROLE IF EXISTS datrix_bk_gone", 1);
    run(server.as_mut(), &["CREATE ROLE datrix_bk_gone"]);
    l.create("datrix_bk_fail", &["CREATE TABLE big AS SELECT i, md5(i::text) AS t FROM generate_series(1, 400000) i", "DO $$ BEGIN PERFORM lo_from_bytea(4242, 'x'); END $$"]);
    l.stop_a_backup("datrix_bk_fail");
    let good = l.backup("datrix_bk_fail", "good");
    run(l.open("datrix_bk_fail").as_mut(), &["ALTER TABLE big ENABLE ROW LEVEL SECURITY", "CREATE POLICY p ON big TO datrix_bk_gone"]);
    let bad = l.backup("datrix_bk_fail", "bad");
    run(server.as_mut(), &["DROP DATABASE datrix_bk_fail", "DROP ROLE datrix_bk_gone"]);
    l.create("datrix_bk_old", &["CREATE TABLE old(a int)", "INSERT INTO old VALUES (1)"]);
    let old = |l: &Live| {
        assert_eq!(l.holds("datrix_bk_old"), Holds::Objects(1));
        assert_eq!(print(l.open("datrix_bk_old").as_mut(), &["SELECT a FROM old"]).len(), 1);
    };
    let e = l.restore("datrix_bk_old", &bad, &Control::default()).unwrap_err();
    assert!(e.contains("datrix_bk_gone"), "{e}");
    old(&l);
    assert_eq!(l.restore("datrix_bk_old", &good, &l.stopping()).unwrap_err(), STOPPED);
    old(&l);
    // The end of the file is missing: its table of contents, at the start, is whole.
    let bytes = std::fs::read(&good).unwrap();
    std::fs::write(&good, &bytes[..bytes.len() / 2]).unwrap();
    assert!(l.restore("datrix_bk_old", &good, &Control::default()).is_err());
    old(&l);
}

const MY: &[&str] = &[
    "CREATE TABLE parent(id INT AUTO_INCREMENT PRIMARY KEY, n VARCHAR(20) CHARACTER SET utf8mb4 NOT NULL) COMMENT 'it''s'",
    "INSERT INTO parent(id, n) VALUES (1, 'a'), (41, 'b')",
    "CREATE TABLE t(id BIGINT PRIMARY KEY, p INT, d DECIMAL(30, 10), t LONGTEXT CHARACTER SET utf8mb4, b LONGBLOB, j JSON, bits BIT(9), e ENUM('x', 'y'), ts DATETIME(6), g BIGINT GENERATED ALWAYS AS (id * 2) STORED, g2 BIGINT AS (id + 1) VIRTUAL, KEY pre (t(10)), FOREIGN KEY (p) REFERENCES parent(id) ON DELETE CASCADE)",
    "INSERT INTO t(id, p, d, t, b, j, bits, e, ts) VALUES (9007199254740993, 1, 12345678901234567890.0123456789, '\u{1f600} caf\u{e9}\\nUSE `x`;\\n-- it''s \\\\ \"q\"', x'00FF275C0A1A', '{\"a\": [1, null]}', b'100000001', 'y', '2026-12-24 10:00:00.123456'), (2, NULL, NULL, '', '', NULL, NULL, NULL, NULL), (3, 41, -0.1, 'CREATE DEFINER=`a`@`b` DEFINER=`a`@`b` x', NULL, 'null', b'0', 'x', NULL)",
    "CREATE TABLE lines_(id INT PRIMARY KEY, t TEXT)",
    "INSERT INTO lines_ VALUES (1, 'x\\n/*!50013 DEFINER=`a`@`b` SQL SECURITY DEFINER */\\nCREATE DEFINER=`a`@`b` VIEW')",
    "CREATE TABLE part(k INT, v INT) PARTITION BY RANGE (k) (PARTITION p0 VALUES LESS THAN (10), PARTITION p1 VALUES LESS THAN MAXVALUE)",
    "INSERT INTO part VALUES (1, 1), (100, 2)",
    "CREATE TABLE old_engine(a INT) ENGINE = MyISAM",
    "CREATE DEFINER = 'datrix_bk_gone'@'%' VIEW v AS SELECT id, t FROM t",
    "CREATE DEFINER = 'datrix_bk_gone'@'%' TRIGGER up BEFORE INSERT ON parent FOR EACH ROW SET NEW.n = upper(NEW.n)",
    "CREATE DEFINER = 'datrix_bk_gone'@'%' PROCEDURE pr(IN a INT) BEGIN\n-- a note\n/* another */ SELECT a; SELECT 'two\r\nlines\nCREATE DEFINER=`a`@`b` x'; END",
    "CREATE DEFINER = 'datrix_bk_gone'@'%' FUNCTION twice(i INT) RETURNS INT DETERMINISTIC RETURN i * 2",
    "CREATE DEFINER = 'datrix_bk_gone'@'%' EVENT ev ON SCHEDULE EVERY 1 YEAR DISABLE DO DELETE FROM old_engine",
];

const MY_PRINT: &[&str] = &[
    "SELECT TABLE_NAME, TABLE_TYPE, ENGINE, IF(TABLE_TYPE = 'SEQUENCE', NULL, TABLE_COLLATION), TABLE_COMMENT FROM information_schema.TABLES WHERE TABLE_SCHEMA = DATABASE() ORDER BY 1",
    "SELECT TABLE_NAME, COLUMN_NAME, COLUMN_TYPE, IS_NULLABLE, COLUMN_DEFAULT, EXTRA, GENERATION_EXPRESSION, CHARACTER_SET_NAME FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = DATABASE() ORDER BY 1, ORDINAL_POSITION",
    "SELECT TABLE_NAME, INDEX_NAME, SEQ_IN_INDEX, COLUMN_NAME, SUB_PART FROM information_schema.STATISTICS WHERE TABLE_SCHEMA = DATABASE() ORDER BY 1, 2, 3",
    "SELECT CONSTRAINT_NAME, TABLE_NAME, REFERENCED_TABLE_NAME, DELETE_RULE FROM information_schema.REFERENTIAL_CONSTRAINTS WHERE CONSTRAINT_SCHEMA = DATABASE()",
    "SELECT ROUTINE_NAME, ROUTINE_TYPE, ROUTINE_DEFINITION, HEX(ROUTINE_DEFINITION) FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = DATABASE() ORDER BY 1",
    "SELECT TRIGGER_NAME, ACTION_STATEMENT FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = DATABASE()",
    "SELECT EVENT_NAME, EVENT_DEFINITION, INTERVAL_VALUE, STATUS FROM information_schema.EVENTS WHERE EVENT_SCHEMA = DATABASE()",
    "SELECT PARTITION_NAME, PARTITION_DESCRIPTION FROM information_schema.PARTITIONS WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = 'part' ORDER BY 1",
    "SELECT id, p, d, t, HEX(t), HEX(b), j, HEX(bits), e, ts, g, g2 FROM t ORDER BY id",
    "SELECT id, HEX(n) FROM parent ORDER BY id",
    "SELECT id, HEX(t) FROM lines_",
    "SELECT * FROM part ORDER BY k",
    "SELECT id FROM v ORDER BY id",
    "SELECT twice(4)",
];

#[test]
fn mysql_round_trip() {
    let new = "datrix_bk_a`b\"c'd $e *";
    let dash = "-datrix_bk_dash=1";
    let Some(l) = Live::new(Product::MySql, "trip", &["datrix_bk_my", new, dash]) else { return };
    let mut server = l.open("");
    run(server.as_mut(), &["DROP USER IF EXISTS 'datrix_bk_gone'@'%'", "CREATE USER 'datrix_bk_gone'@'%'", "GRANT ALL ON *.* TO 'datrix_bk_gone'@'%'"]);
    l.create("datrix_bk_my", MY);
    if l.version.mariadb {
        run(l.open("datrix_bk_my").as_mut(), &["CREATE SEQUENCE s START WITH 100", "SELECT NEXT VALUE FOR s"]);
    }
    assert_eq!(backup_target::not_transactional(server.as_mut(), "datrix_bk_my").unwrap(), ["old_engine"]);
    let want = print(l.open("datrix_bk_my").as_mut(), MY_PRINT);
    let file = l.backup("datrix_bk_my", "a.sql");
    run(server.as_mut(), &["DROP DATABASE datrix_bk_my", "DROP USER 'datrix_bk_gone'@'%'"]);
    let info = datrix_backup::inspect(&file).unwrap();
    assert_eq!((info.major, info.mariadb, info.database.as_deref()), (Some(l.version.major), l.version.mariadb, Some("datrix_bk_my")), "{info:?}");

    assert_eq!(l.holds(new), Holds::Missing);
    l.restore(new, &file, &Control::default()).unwrap();
    same(&want, &print(l.open(new).as_mut(), MY_PRINT));
    run(l.open(new).as_mut(), &["INSERT INTO parent(n) VALUES ('c')", "CALL pr(1)"]);
    assert!(print(l.open(new).as_mut(), &["SELECT id, n FROM parent WHERE id = 42"])[0].contains('C'), "the numbering goes on and the trigger works");
    if l.version.mariadb {
        assert!(print(l.open(new).as_mut(), &["SELECT NEXT VALUE FOR s > 100"])[0].contains('1'));
    }

    // Over an older copy, with a session open in it, as the sidebar has. The database keeps its character set.
    run(server.as_mut(), &[&format!("ALTER DATABASE `{}` CHARACTER SET latin1", new.replace('`', "``"))]);
    run(l.open(new).as_mut(), &["CREATE TABLE only_old(a INT)", "CREATE PROCEDURE old_too() SELECT 1"]);
    let mut session = l.open(new);
    l.restore(new, &file, &Control::default()).unwrap();
    prepare_target::enter_again(session.as_mut(), Product::MySql, new).unwrap();
    same(&want, &print(session.as_mut(), MY_PRINT));
    assert!(print(session.as_mut(), &["SELECT @@character_set_database"])[0].contains("latin1"));

    l.create(dash, &[]);
    assert_eq!(l.holds(dash), Holds::Empty);
    l.restore(dash, &file, &Control::default()).unwrap();
    same(&want, &print(l.open(dash).as_mut(), MY_PRINT));
}

/// The end of Datrix itself, halfway: psql sees its input end, as at the end of a good restore.
#[test]
fn postgres_keeps_the_old_copy_when_datrix_is_killed() {
    const CHILD: &str = "DATRIX_BK_CHILD";
    let child = std::env::var(CHILD).ok();
    let Some(l) = Live::new(Product::Postgres, "kill", if child.is_some() { &[] } else { &["datrix_bk_kill", "datrix_bk_kept"] }) else { return };
    if let Some(file) = child {
        let _ = l.restore("datrix_bk_kept", std::path::Path::new(&file), &Control::default());
        return;
    }
    l.create("datrix_bk_kill", &["CREATE TABLE big AS SELECT i, repeat(md5(i::text), 8) AS t FROM generate_series(1, 1500000) i", "DO $$ BEGIN PERFORM lo_from_bytea(4242, 'x'); END $$"]);
    let file = l.backup("datrix_bk_kill", "f");
    l.create("datrix_bk_kept", &["CREATE TABLE old(a int)"]);
    let mut c = std::process::Command::new(std::env::current_exe().unwrap());
    let mut c = c.args(["--exact", "postgres_keeps_the_old_copy_when_datrix_is_killed"]).env(CHILD, &file).spawn().unwrap();
    let mut server = l.open("");
    let busy = |s: &mut dyn Connection, what: &str| !s.execute(&format!("SELECT 1 FROM pg_stat_activity WHERE datname = 'datrix_bk_kept' AND application_name = 'psql' AND query LIKE '{what}%'"), 1).unwrap().rows.is_empty();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !busy(server.as_mut(), "COPY") {
        assert!(std::time::Instant::now() < end && c.try_wait().unwrap().is_none(), "the restore was not seen at work");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    c.kill().unwrap();
    c.wait().unwrap();
    let _ = std::fs::remove_dir_all(l.dir.with_file_name(format!("datrix-live-postgres-kill-{}", c.id())));
    while busy(server.as_mut(), "") {
        assert!(std::time::Instant::now() < end, "psql did not end");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(l.holds("datrix_bk_kept"), Holds::Objects(1));
    run(l.open("datrix_bk_kept").as_mut(), &["SELECT a FROM old"]);
}

#[test]
fn mysql_limits_are_known() {
    let Some(mut l) = Live::new(Product::MySql, "limits", &["datrix_bk_limits"]) else { return };
    let mut server = l.open("");
    let float = ["CREATE TABLE t(a INT, f FLOAT, d DOUBLE)", "CREATE PROCEDURE p() SELECT 1", "CREATE TRIGGER g BEFORE INSERT ON t FOR EACH ROW SET NEW.a = 1"];
    l.create("datrix_bk_limits", &float);
    assert_eq!(backup_target::float_columns(server.as_mut(), "datrix_bk_limits").unwrap(), ["t.f"]);
    assert!(backup_target::hidden(server.as_mut(), "datrix_bk_limits").unwrap().is_empty());
    let grant = |what: &str| format!("GRANT {what} ON `datrix\\_bk\\_limits`.* TO 'datrix_bk_ro'@'%'");
    run(server.as_mut(), &["DROP USER IF EXISTS 'datrix_bk_ro'@'%'", "CREATE USER 'datrix_bk_ro'@'%' IDENTIFIED BY 'x'", "GRANT PROCESS ON *.* TO 'datrix_bk_ro'@'%'", &grant("SELECT, SHOW VIEW, LOCK TABLES, EVENT")]);
    let admin = l.cfg.clone();
    l.cfg.options.extend([("user".to_string(), "datrix_bk_ro".to_string()), ("password".to_string(), "x".to_string())]);
    assert_eq!(backup_target::hidden(l.open("datrix_bk_limits").as_mut(), "datrix_bk_limits").unwrap(), ["triggers", "routines"]);
    // It sees that there is a routine, and not what is in it: the tool says so itself.
    run(server.as_mut(), &[&grant("TRIGGER, EXECUTE")]);
    assert!(backup_target::hidden(l.open("datrix_bk_limits").as_mut(), "datrix_bk_limits").unwrap().is_empty());
    let r = backup(&l.server(), l.version, "datrix_bk_limits", &l.dir.join("f"), &Control::default());
    l.cfg = admin;
    run(server.as_mut(), &["DROP USER 'datrix_bk_ro'@'%'"]);
    assert!(r.is_err(), "a routine was left out in silence");
}

#[test]
fn mysql_stop() {
    let Some(l) = Live::new(Product::MySql, "stop", &["datrix_bk_stop", "datrix_bk_half"]) else { return };
    l.create("datrix_bk_stop", &["CREATE TABLE big(i INT AUTO_INCREMENT PRIMARY KEY, t CHAR(32))", "INSERT INTO big(t) VALUES (MD5(RAND()))"]);
    let mut c = l.open("datrix_bk_stop");
    for _ in 0..18 {
        run(c.as_mut(), &["INSERT INTO big(t) SELECT MD5(RAND()) FROM big"]);
    }
    l.stop_a_backup("datrix_bk_stop");
    let file = l.backup("datrix_bk_stop", "big");
    assert_eq!(l.restore("datrix_bk_half", &file, &l.stopping()).unwrap_err(), STOPPED);
}

/// Someone else reads a table in an open transaction: DROP DATABASE waits for them, for up to a year.
#[test]
fn stop_ends_the_wait_for_a_mysql_lock() {
    let Some(l) = Live::new(Product::MySql, "lock", &["datrix_bk_lock"]) else { return };
    let db = "datrix_bk_lock";
    l.create(db, &["CREATE TABLE t(a int)", "INSERT INTO t VALUES (1)"]);
    let mut other = l.open(db);
    run(other.as_mut(), &["BEGIN", "SELECT * FROM t"]);
    let ctl = Arc::new(Control::default());
    let (stop, started) = (ctl.clone(), std::time::Instant::now());
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(1));
        stop.stop();
    });
    // On the target itself, as the app is: a second connection to it would wait for the DROP too.
    let mut c = l.open(db);
    // So that the test ends without the fix too.
    run(c.as_mut(), &["SET SESSION lock_wait_timeout = 15"]);
    let holds = l.holds(db);
    let r = ctl.interruptible(c.canceller(), || prepare_target::execute(c.as_mut(), l.product, db, holds).map_err(|e| e.to_string()));
    assert_eq!(r.unwrap_err(), STOPPED);
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    run(other.as_mut(), &["COMMIT"]);
    assert_eq!(l.holds(db), Holds::Objects(1), "still there");
}

#[test]
fn an_odd_password_reaches_the_server() {
    let password = "a\"b\\c#d'e f$%n=;\u{e9}";
    for (product, db, user, make, unmake) in [
        (Product::Postgres, "datrix_bk_pg_pw", "datrix_bk_pw", format!("CREATE ROLE datrix_bk_pw SUPERUSER LOGIN PASSWORD '{}'", password.replace('\'', "''")), "DROP ROLE IF EXISTS datrix_bk_pw"),
        (Product::MySql, "datrix_bk_my_pw", "datrix_bk_pw", format!("CREATE USER 'datrix_bk_pw'@'%' IDENTIFIED BY '{}'", password.replace('\\', "\\\\").replace('\'', "''")), "DROP USER IF EXISTS 'datrix_bk_pw'@'%'"),
    ] {
        let Some(mut l) = Live::new(product, "pw", &[db]) else { continue };
        let mut server = l.open("");
        run(server.as_mut(), &[unmake, &make]);
        if product == Product::MySql {
            run(server.as_mut(), &["GRANT ALL ON *.* TO 'datrix_bk_pw'@'%'"]);
        }
        l.create(db, &["CREATE TABLE t(a INT)", "INSERT INTO t VALUES (5)"]);
        let admin = l.cfg.clone();
        l.cfg.options.extend([("user".to_string(), user.to_string()), ("password".to_string(), password.to_string())]);
        let file = l.backup(db, "f");
        l.restore(db, &file, &Control::default()).unwrap();
        assert_eq!(l.holds(db), Holds::Objects(1));
        l.cfg = admin;
        l.drop_all();
        run(server.as_mut(), &[unmake]);
    }
}

#[test]
fn mongo_round_trip() {
    let new = "datrix_bk_\u{e9}-(x)'";
    let Some(l) = Live::new(Product::Mongo, "trip", &["datrix_bk_mo", new]) else { return };
    let docs = r#"{"insert": "c.d", "documents": [{"_id": 1, "l": {"$numberLong": "9007199254740993"}, "small": {"$numberLong": "5"}, "d": {"$numberDecimal": "1.10"}, "nan": {"$numberDouble": "NaN"}, "inf": {"$numberDouble": "-Infinity"}, "b": {"$binary": {"base64": "AP8n", "subType": "00"}}, "t": "\ud83d\ude00 $caf\u00e9.", "nul": null, "a": [1, {"x": []}], "at": {"$date": "2026-12-24T10:00:00.123Z"}}, {"_id": {"$oid": "65a1b2c3d4e5f60718293a4b"}}]}"#;
    l.create("datrix_bk_mo", &[
        docs,
        r#"{"createIndexes": "c.d", "indexes": [{"key": {"l": -1, "t": 1}, "name": "u", "unique": true, "partialFilterExpression": {"l": {"$exists": true}}}]}"#,
        r#"{"create": "capped", "capped": true, "size": 4096}"#,
        r#"{"create": "checked", "validator": {"a": {"$type": "int"}}}"#,
        r#"{"create": "v", "viewOn": "c.d", "pipeline": [{"$match": {"_id": 1}}]}"#,
        r#"{"create": "ts", "timeseries": {"timeField": "at"}}"#,
        r#"{"insert": "ts", "documents": [{"at": {"$date": "2026-12-24T10:00:00Z"}, "v": 1}]}"#,
        r#"{"aggregate": "c.d", "pipeline": [{"$limit": 1}, {"$project": {"i": {"$range": [0, 300000]}}}, {"$unwind": "$i"}, {"$project": {"_id": "$i", "t": {"$toString": {"$rand": {}}}}}, {"$out": "big"}], "cursor": {}}"#,
    ]);
    let queries = [
        r#"{"find": "c.d", "sort": {"_id": 1}, "$datrix": "json"}"#,
        r#"{"listIndexes": "c.d"}"#,
        r#"{"find": "v", "$datrix": "json"}"#,
        r#"{"aggregate": "ts", "pipeline": [{"$project": {"_id": 0}}], "cursor": {}}"#,
        r#"{"count": "big"}"#,
        r#"{"aggregate": "big", "pipeline": [{"$group": {"_id": null, "n": {"$sum": {"$toDouble": "$t"}}}}], "cursor": {}}"#,
    ];
    // The options without the id a collection gets when it is made.
    let options = r#"{"listCollections": 1, "filter": {"name": {"$not": {"$regex": "^system"}}}}"#;
    let shape = |db: &str| {
        let rs = l.open(db).execute(options, 100).unwrap();
        let at = |c: &str| rs.columns.iter().position(|x| x == c).unwrap();
        let mut v: Vec<String> = rs.rows.iter().map(|r| format!("{:?} {:?} {:?}", r[at("name")], r[at("type")], r[at("options")])).collect();
        v.sort();
        v
    };
    let (want, collections) = (print(l.open("datrix_bk_mo").as_mut(), &queries), shape("datrix_bk_mo"));
    assert_eq!(collections.len(), 6, "{collections:?}");
    l.stop_a_backup("datrix_bk_mo");
    let file = l.backup("datrix_bk_mo", "a.archive.gz");
    run(l.open("datrix_bk_mo").as_mut(), &[r#"{"dropDatabase": 1}"#]);
    let info = datrix_backup::inspect(&file).unwrap();
    assert_eq!((info.major, info.database.as_deref()), (Some(l.version.major), Some("datrix_bk_mo")), "{info:?}");

    assert_eq!(l.holds(new), Holds::Missing);
    l.restore(new, &file, &Control::default()).unwrap();
    same(&want, &print(l.open(new).as_mut(), &queries));
    same(&collections, &shape(new));
    assert_eq!(l.holds("datrix_bk_mo"), Holds::Missing, "nothing went to the name in the file");
    run(l.open(new).as_mut(), &[r#"{"insert": "only_old", "documents": [{"a": 1}]}"#, r#"{"insert": "c.d", "documents": [{"_id": 99}]}"#]);
    assert_eq!(l.holds(new), Holds::Objects(7));
    let e = backup(&l.server(), l.version, "datrix_bk_mo", &l.dir.join("none"), &Control::default()).unwrap_err();
    assert!(e.contains("no collections") && !l.dir.join("none").exists(), "a database that is not there: {e}");
    l.restore(new, &file, &Control::default()).unwrap();
    same(&want, &print(l.open(new).as_mut(), &queries));
    same(&collections, &shape(new));
    assert_eq!(l.restore(new, &file, &l.stopping()).unwrap_err(), STOPPED);
}
