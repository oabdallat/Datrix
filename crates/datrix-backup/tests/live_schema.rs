//! Round trips of Oracle and Db2 schemas against real servers, over JDBC: `DATRIX_TEST_ORACLE` and `DATRIX_TEST_DB2`
//! (`host:port`), each with the driver's jar in `<name>_JAR`. The database is FREEPDB1 or `DATRIX`, another one can be named
//! in `<name>_DB`; `<name>_STAGING` names a second one to restore into, else it is the same. Uses schemas `DATRIX_BK_*`.

use datrix_application::commands::prepare_target;
use datrix_application::queries::backup_target::{self, Holds, Product};
use datrix_backup::{Control, STOPPED, db2, oracle};
use datrix_core::{Connection, ConnectionConfig, Driver};
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

type Conn = Box<dyn Connection>;

fn run(c: &mut dyn Connection, statements: &[&str]) {
    for s in statements {
        // Tests that create things at the same time can deadlock in Db2's catalog.
        let r = (0..5).map(|_| c.execute(s, 1)).find(|r| !matches!(r, Err(e) if e.to_string().contains("SQLCODE=-911")));
        r.expect("one deadlock after the other").unwrap_or_else(|e| panic!("{e}\n{s}"));
    }
}

fn rows(c: &mut dyn Connection, sql: &str) -> Vec<String> {
    let rs = c.execute(sql, 100_000).unwrap_or_else(|e| panic!("{e}\n{sql}"));
    rs.rows.into_iter().map(|r| r.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("|")).collect()
}

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Self {
        let d = std::env::temp_dir().join(format!("datrix-live-schema-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        Self(d)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `var` is DATRIX_TEST_ORACLE or DATRIX_TEST_DB2; None when it is not set.
fn connect(var: &str, staging: bool, user: &str, password: &str) -> Option<Result<Conn, String>> {
    let hp = std::env::var(var).ok()?;
    let more = |k: &str| std::env::var(format!("{var}_{k}")).ok();
    let db2 = var.ends_with("DB2");
    let db = more("DB").unwrap_or_else(|| if db2 { "DATRIX" } else { "FREEPDB1" }.into());
    let db = if staging { more("STAGING").unwrap_or(db) } else { db };
    let (url, class) = if db2 { (format!("jdbc:db2://{hp}/{db}"), "com.ibm.db2.jcc.DB2Driver") } else { (format!("jdbc:oracle:thin:@//{hp}/{db}"), "oracle.jdbc.OracleDriver") };
    let options = [("url", url.as_str()), ("user", user), ("password", password), ("jars", &more("JAR").expect("the driver's jar")), ("driver_class", class), ("java", "java")].map(|(k, v)| (k.to_string(), v.to_string()));
    Some(datrix_jdbc::JdbcDriver.connect(&ConnectionConfig { name: "t".into(), driver: "jdbc".into(), options: options.into() }).map_err(|e| e.to_string()))
}

// ---- Oracle

const ORACLE: &str = "DATRIX_TEST_ORACLE";
const FOLDER: &str = "DATRIX_BK_DIR";

fn oracle_system(staging: bool) -> Option<Conn> {
    let mut c = connect(ORACLE, staging, "system", "datrix")?.unwrap();
    // (Both databases reach it. Two tests may do this at once.)
    let _ = c.execute(&format!("CREATE OR REPLACE DIRECTORY {FOLDER} AS '/tmp'"), 1);
    Some(c)
}

fn oracle_user(staging: bool, name: &str, password: &str) {
    let mut c = oracle_system(staging).unwrap();
    let _ = c.execute(&format!("DROP USER {name} CASCADE"), 1);
    run(
        c.as_mut(),
        &[
            &format!("CREATE USER {name} IDENTIFIED BY {password} QUOTA UNLIMITED ON users"),
            &format!("GRANT CREATE SESSION, CREATE TABLE, CREATE VIEW, CREATE SEQUENCE, CREATE PROCEDURE, CREATE TYPE, CREATE SYNONYM, CREATE TRIGGER, CREATE MATERIALIZED VIEW, CREATE DATABASE LINK, CREATE JOB TO {name}"),
            &format!("GRANT READ, WRITE ON DIRECTORY {FOLDER} TO {name}"),
        ],
    );
}

fn oracle_restore(c: &mut dyn Connection, schema: &str, from: &Path, ctl: &Control) -> Result<Vec<String>, String> {
    let major = backup_target::version(c, Product::Oracle).unwrap().0;
    oracle::restore(c, major, schema, FOLDER, from, ctl, &mut |c| {
        let holds = backup_target::holds(c, Product::Oracle, schema).map_err(|e| e.to_string())?;
        prepare_target::execute(c, Product::Oracle, schema, holds).map_err(|e| e.to_string())
    })
}

fn oracle_backup(c: &mut dyn Connection, schema: &str, to: &Path, ctl: &Control) -> Result<Vec<String>, String> {
    let major = backup_target::version(c, Product::Oracle).unwrap().0;
    oracle::backup(c, major, schema, FOLDER, to, ctl)
}

fn no_job_left(c: &mut dyn Connection) {
    assert!(rows(c, "SELECT job_name FROM user_datapump_jobs WHERE job_name LIKE 'DTX\\_%' ESCAPE '\\' AND state = 'NOT RUNNING'").is_empty());
}

const ORACLE_DATA: &str = "SELECT COUNT(*), SUM(ORA_HASH(t.name || t.a.street || t.ts || TO_CHAR(t.bf) || TO_CHAR(t.bd) || t.n || RAWTOHEX(t.r) || t.iv)), SUM(ORA_HASH(DBMS_LOB.SUBSTR(t.c, 2000, 1))), \
     SUM(ORA_HASH(DBMS_LOB.SUBSTR(t.c, 2100, 2001))), SUM(DBMS_LOB.GETLENGTH(t.b)), SUM(ORA_HASH(RAWTOHEX(DBMS_LOB.SUBSTR(t.b, 1000, 1)))) FROM cust t";

fn oracle_schema(c: &mut dyn Connection, tablespace: &str) {
    run(
        c,
        &[
            "CREATE TYPE addr AS OBJECT (street VARCHAR2(50), no NUMBER)",
            &format!(
                "CREATE TABLE cust(id NUMBER GENERATED ALWAYS AS IDENTITY PRIMARY KEY, name NVARCHAR2(50), a addr, ts TIMESTAMP(9) WITH TIME ZONE, bf BINARY_FLOAT, bd BINARY_DOUBLE, n NUMBER, c CLOB, b BLOB, r RAW(20), \
                 iv INTERVAL DAY TO SECOND, dbl AS (n * 2)) TABLESPACE {tablespace}"
            ),
            "INSERT INTO cust(name, a, ts, bf, bd, n, c, b, r, iv) SELECT N'naïve 客 ' || level, addr('st ' || level, level), TIMESTAMP '2026-12-24 10:00:00.123456789 +03:00', 16777217/3, 1/3, 12345678901234567890123456789012345678, \
             TO_CLOB(RPAD('x', 4000, 'y')) || level, HEXTORAW('00FF0A'), HEXTORAW('00FF'), INTERVAL '1 2:3:4.5' DAY TO SECOND FROM dual CONNECT BY level <= 500",
            "CREATE TABLE \"Mixed Case\"(\"a b\" NUMBER REFERENCES cust, CONSTRAINT ck CHECK (\"a b\" > 0))",
            "INSERT INTO \"Mixed Case\" SELECT MIN(id) FROM cust",
            "CREATE TABLE part(i INT, t VARCHAR2(9)) PARTITION BY RANGE (i) (PARTITION p1 VALUES LESS THAN (10), PARTITION p2 VALUES LESS THAN (100))",
            "INSERT INTO part SELECT level, 'x' FROM dual CONNECT BY level <= 50",
            "CREATE INDEX fx ON cust(UPPER(name))",
            "CREATE SEQUENCE sq START WITH 100",
            "CREATE VIEW v AS SELECT id, name FROM cust",
            "CREATE PACKAGE pk AS FUNCTION f(a INT) RETURN INT; END;",
            "CREATE PACKAGE BODY pk AS FUNCTION f(a INT) RETURN INT IS n INT; BEGIN SELECT COUNT(*) INTO n FROM v; RETURN a + n; END; END;",
            "CREATE TRIGGER tr BEFORE INSERT ON part FOR EACH ROW BEGIN :NEW.t := 'fired'; END;",
            "CREATE MATERIALIZED VIEW mv AS SELECT COUNT(*) n FROM cust",
            "CREATE SYNONYM syn FOR cust",
            "CREATE DATABASE LINK lk CONNECT TO x IDENTIFIED BY y USING 'nowhere'",
            "COMMENT ON TABLE cust IS 'it''s'",
            "CREATE TABLE lng(i INT, l LONG)",
            "INSERT INTO lng VALUES (1, RPAD('long ', 4000, 'z'))",
            "CREATE TABLE people OF addr",
            "INSERT INTO people VALUES ('first', 1)",
            "CREATE TYPE names AS TABLE OF VARCHAR2(20)",
            "CREATE TABLE nested(i INT, n names) NESTED TABLE n STORE AS nested_n",
            "INSERT INTO nested VALUES (1, names('a', 'b'))",
            "CREATE TABLE iot(i INT PRIMARY KEY, x XMLTYPE) ORGANIZATION INDEX OVERFLOW",
            "INSERT INTO iot VALUES (1, XMLTYPE('<a>1</a>'))",
            "CREATE GLOBAL TEMPORARY TABLE tmp(i INT) ON COMMIT PRESERVE ROWS",
            "BEGIN DBMS_SCHEDULER.CREATE_JOB(job_name => 'NIGHTLY', job_type => 'PLSQL_BLOCK', job_action => 'BEGIN NULL; END;', repeat_interval => 'FREQ=DAILY', enabled => TRUE); END;",
        ],
    );
}

#[test]
fn oracle_production_replaces_staging() {
    let Some(mut sys) = oracle_system(false) else { return };
    let d = Dir::new("ora-replace");
    // The target does not know the tablespace.
    let _ = sys.execute("CREATE TABLESPACE datrix_bk_ts DATAFILE 'datrix_bk_ts.dbf' SIZE 20M REUSE AUTOEXTEND ON", 1);
    oracle_user(false, "DATRIX_BK_A", "prod");
    run(sys.as_mut(), &["ALTER USER DATRIX_BK_A QUOTA UNLIMITED ON datrix_bk_ts"]);
    let mut from = connect(ORACLE, false, "DATRIX_BK_A", "prod").unwrap().unwrap();
    oracle_schema(from.as_mut(), "datrix_bk_ts");
    run(
        from.as_mut(),
        &[
            "BEGIN DBMS_SCHEDULER.CREATE_PROGRAM('PROG', 'PLSQL_BLOCK', 'BEGIN NULL; END;'); END;",
            "BEGIN DBMS_SCHEDULER.CREATE_SCHEDULE('SCHED', repeat_interval => 'FREQ=DAILY'); END;",
        ],
    );
    let file = d.0.join("a.zip");
    let limits = oracle_backup(from.as_mut(), "DATRIX_BK_A", &file, &Control::default()).unwrap();
    assert!(limits.len() == 2 && ["NIGHTLY", "PROGRAM PROG", "SCHEDULE SCHED"].iter().all(|n| limits[0].contains(n)) && limits[1].contains("LK"), "{limits:?}");
    let (data, view) = (rows(from.as_mut(), ORACLE_DATA), rows(from.as_mut(), "SELECT pk.f(1), sq.NEXTVAL FROM dual"));
    const ODD: &str = "SELECT p.street, n.column_value, i.x.getStringVal() FROM people p, nested t, TABLE(t.n) n, iot i ORDER BY 2";
    let odd = rows(from.as_mut(), ODD);
    assert_eq!(odd.len(), 2);
    drop(from);

    oracle_user(true, "DATRIX_BK_A", "stag");
    let mut to = connect(ORACLE, true, "DATRIX_BK_A", "stag").unwrap().unwrap();
    run(to.as_mut(), &["CREATE TABLE only_here(i INT)", "CREATE TABLE cust(i INT PRIMARY KEY)", "CREATE TABLE child(i INT REFERENCES cust)", "CREATE TYPE addr AS OBJECT (x INT)", "CREATE TABLE typed OF addr"]);
    assert_eq!(oracle_restore(to.as_mut(), "DATRIX_BK_A", &file, &Control::default()), Ok(vec![]));
    assert_eq!(rows(to.as_mut(), ORACLE_DATA), data);
    assert_eq!(rows(to.as_mut(), "SELECT pk.f(1), sq.NEXTVAL FROM dual"), view);
    assert_eq!(rows(to.as_mut(), "SELECT t, COUNT(*) FROM part GROUP BY t"), ["x|50"], "triggers did not run");
    assert_eq!(rows(to.as_mut(), "SELECT table_name FROM user_tables WHERE table_name IN ('ONLY_HERE', 'CHILD', 'TYPED')"), Vec::<String>::new());
    assert_eq!(rows(to.as_mut(), "SELECT COUNT(*) FROM user_scheduler_jobs"), ["0"], "production's jobs do not run on staging");
    assert_eq!(rows(to.as_mut(), "SELECT object_name FROM user_objects WHERE status <> 'VALID' AND object_type <> 'MATERIALIZED VIEW'"), Vec::<String>::new());
    assert_eq!(rows(to.as_mut(), "SELECT comments FROM user_tab_comments WHERE table_name = 'CUST'"), ["it's"]);
    assert_eq!(rows(to.as_mut(), ODD), odd);
    assert_eq!(rows(to.as_mut(), "SELECT l FROM lng")[0].len(), 4000);
    run(to.as_mut(), &["INSERT INTO cust(name) VALUES ('next')", "INSERT INTO tmp VALUES (1)"]);
    no_job_left(to.as_mut());
    assert!(connect(ORACLE, true, "DATRIX_BK_A", "stag").unwrap().is_ok(), "the target's own password");
    drop(to);
    run(oracle_system(true).unwrap().as_mut(), &["DROP USER DATRIX_BK_A CASCADE"]);
    let _ = sys.execute("DROP USER DATRIX_BK_A CASCADE", 1);
    run(sys.as_mut(), &["DROP TABLESPACE datrix_bk_ts INCLUDING CONTENTS AND DATAFILES"]);
}

#[test]
fn oracle_another_name_by_an_administrator() {
    let Some(mut sys) = oracle_system(false) else { return };
    let d = Dir::new("ora-name");
    oracle_user(false, "DATRIX_BK_B", "b");
    oracle_user(false, "DATRIX_BK_C", "c");
    let mut own = connect(ORACLE, false, "DATRIX_BK_B", "b").unwrap().unwrap();
    run(
        own.as_mut(),
        &["CREATE TYPE addr AS OBJECT (x INT)", "CREATE TABLE t(i INT PRIMARY KEY, a addr)", "INSERT INTO t SELECT level, addr(level) FROM dual CONNECT BY level <= 1000", "CREATE VIEW v AS SELECT i FROM t", "GRANT SELECT ON t TO DATRIX_BK_C"],
    );
    let file = d.0.join("b.zip");
    // Written to all the time: the backup is of one moment.
    // (What was there when the backup began is in it.)
    let done = Arc::new(Control::default());
    let writer = {
        let done = done.clone();
        std::thread::spawn(move || {
            let mut i = 1000;
            while !done.stopped() {
                i += 1;
                run(own.as_mut(), &[&format!("INSERT INTO t VALUES ({i}, NULL)")]);
                std::thread::sleep(Duration::from_millis(100));
            }
            i
        })
    };
    let r = oracle_backup(sys.as_mut(), "DATRIX_BK_B", &file, &Control::default());
    done.stop();
    let written = writer.join().unwrap();
    assert_eq!(r, Ok(vec![]));
    let limits = oracle_restore(sys.as_mut(), "DATRIX_BK_C", &file, &Control::default()).unwrap();
    assert_eq!(limits, Vec::<String>::new());
    let mut c = connect(ORACLE, false, "DATRIX_BK_C", "c").unwrap().unwrap();
    let got: i64 = rows(c.as_mut(), "SELECT COUNT(*) FROM v")[0].parse().unwrap();
    assert!((1000..written).contains(&got), "{got} of {written}");
    assert_eq!(rows(c.as_mut(), "SELECT MAX(i) FROM t"), [got.to_string()], "no gaps");
    no_job_left(sys.as_mut());
    drop(c);
    run(sys.as_mut(), &["DROP USER DATRIX_BK_B CASCADE", "DROP USER DATRIX_BK_C CASCADE"]);
}

/// The target holds what a plain DROP does not remove, and other schemas depend on it.
#[test]
fn oracle_replaces_queues_and_says_what_others_lose() {
    let Some(mut conn) = oracle_system(false) else { return };
    let sys = conn.as_mut();
    let d = Dir::new("ora-queue");
    for name in ["DATRIX_BK_E", "DATRIX_BK_F", "DATRIX_BK_G", "DATRIX_BK_H"] {
        oracle_user(false, name, "x");
    }
    run(
        sys,
        &[
            // An identity column does not tie the backup to its schema.
            "CREATE TABLE DATRIX_BK_E.cust(id INT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, n INT)",
            "INSERT INTO DATRIX_BK_E.cust(n) VALUES (5)",
            "GRANT SELECT ON DATRIX_BK_E.cust TO DATRIX_BK_G, DATRIX_BK_H",
            "CREATE TABLE DATRIX_BK_F.cust(id INT PRIMARY KEY)",
            "GRANT SELECT, INSERT, REFERENCES ON DATRIX_BK_F.cust TO DATRIX_BK_G",
            "GRANT SELECT ON DATRIX_BK_F.cust TO DATRIX_BK_H",
            "CREATE TABLE DATRIX_BK_G.orders(id INT, CONSTRAINT fk_cust FOREIGN KEY (id) REFERENCES DATRIX_BK_F.cust)",
            "CREATE TRIGGER DATRIX_BK_G.watch BEFORE INSERT ON DATRIX_BK_F.cust BEGIN NULL; END;",
            "BEGIN DBMS_AQADM.CREATE_QUEUE_TABLE('DATRIX_BK_F.QT', 'RAW', multiple_consumers => TRUE); DBMS_AQADM.CREATE_QUEUE('DATRIX_BK_F.Q1', 'DATRIX_BK_F.QT'); DBMS_AQADM.START_QUEUE('DATRIX_BK_F.Q1'); END;",
            "BEGIN DBMS_RULE_ADM.CREATE_EVALUATION_CONTEXT('DATRIX_BK_F.EC'); DBMS_RULE_ADM.CREATE_RULE_SET('DATRIX_BK_F.RS', 'DATRIX_BK_F.EC'); DBMS_RULE_ADM.CREATE_RULE('DATRIX_BK_F.R1', '1=1'); \
             DBMS_RULE_ADM.ADD_RULE('DATRIX_BK_F.R1', 'DATRIX_BK_F.RS'); END;",
            "BEGIN DBMS_SCHEDULER.CREATE_GROUP('DATRIX_BK_F.GR', 'DB_DEST', 'LOCAL'); END;",
        ],
    );
    // This account may not drop a queue: that is found before anything else is gone.
    let mut own = connect(ORACLE, false, "DATRIX_BK_F", "x").unwrap().unwrap();
    let holds = backup_target::holds(own.as_mut(), Product::Oracle, "DATRIX_BK_F").unwrap();
    let e = prepare_target::execute(own.as_mut(), Product::Oracle, "DATRIX_BK_F", holds).unwrap_err().to_string();
    assert!(e.contains("DBMS_AQADM"), "{e}");
    assert_eq!(backup_target::holds(own.as_mut(), Product::Oracle, "DATRIX_BK_F").unwrap(), holds);
    // Nor may it read the catalog: what it sees is enough to go on.
    backup_target::outside(own.as_mut(), Product::Oracle, "DATRIX_BK_F").unwrap();
    drop(own);

    let others = backup_target::outside(sys, Product::Oracle, "DATRIX_BK_F").unwrap();
    assert_eq!(others, ["foreign key DATRIX_BK_G.ORDERS.FK_CUST", "trigger DATRIX_BK_G.WATCH"]);
    let file = d.0.join("e.zip");
    assert_eq!(oracle_backup(sys, "DATRIX_BK_E", &file, &Control::default()), Ok(vec![]));
    let limits = oracle_restore(sys, "DATRIX_BK_F", &file, &Control::default()).unwrap();
    assert!(limits.len() == 1 && limits[0].contains("DATRIX_BK_G") && !limits[0].contains("DATRIX_BK_H"), "H has its right again: {limits:?}");
    assert_eq!(backup_target::lost(sys, Product::Oracle, "DATRIX_BK_F", others.clone()), others);
    run(sys, &["INSERT INTO DATRIX_BK_F.cust(n) VALUES (6)"]);
    assert_eq!(rows(sys, "SELECT id, n FROM DATRIX_BK_F.cust ORDER BY id"), ["1|5", "2|6"]);
    assert_eq!(backup_target::objects(sys, Product::Oracle, "DATRIX_BK_F").unwrap(), 1);
    no_job_left(sys);
    run(sys, &["DROP USER DATRIX_BK_G CASCADE", "DROP USER DATRIX_BK_H CASCADE", "DROP USER DATRIX_BK_F CASCADE", "DROP USER DATRIX_BK_E CASCADE"]);
}

#[test]
fn oracle_stops() {
    let Some(mut sys) = oracle_system(false) else { return };
    let d = Dir::new("ora-stop");
    oracle_user(false, "DATRIX_BK_D", "d");
    let to = d.0.join("d.zip");
    run(sys.as_mut(), &["CREATE TYPE DATRIX_BK_D.ty AS OBJECT (i INT)", "CREATE TABLE DATRIX_BK_D.points(r REF DATRIX_BK_D.ty)"]);
    let e = oracle_backup(sys.as_mut(), "DATRIX_BK_D", &to, &Control::default()).unwrap_err();
    assert!(e.contains("POINTS.R"), "{e}");
    run(sys.as_mut(), &["DROP TABLE DATRIX_BK_D.points PURGE", "DROP TYPE DATRIX_BK_D.ty", "CREATE TABLE DATRIX_BK_D.t(i INT)"]);
    let ctl = Arc::new(Control::default());
    let stop = ctl.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(12));
        stop.stop();
    });
    assert_eq!(oracle_backup(sys.as_mut(), "DATRIX_BK_D", &to, &ctl), Err(STOPPED.into()));
    t.join().unwrap();
    assert!(!to.exists() && !d.0.join("d.zip.part").exists());
    assert_eq!(rows(sys.as_mut(), "SELECT COUNT(*) FROM user_tables WHERE table_name LIKE 'DTX\\_%' ESCAPE '\\' AND table_name IN (SELECT job_name FROM user_datapump_jobs WHERE state = 'NOT RUNNING')"), ["0"]);
    assert!(backup_target::folders(sys.as_mut()).unwrap().contains(&FOLDER.to_string()));
    assert_eq!(backup_target::holds(sys.as_mut(), Product::Oracle, "DATRIX_BK_D").unwrap(), Holds::Objects(1));
    run(sys.as_mut(), &["DROP USER DATRIX_BK_D CASCADE"]);
}

// ---- Db2

const DB2: &str = "DATRIX_TEST_DB2";
/// Db2 puts new tables into any table space, also the one a test drops at its end, and them with it.
static SPACES: RwLock<()> = RwLock::new(());

fn db2_connect(staging: bool) -> Option<Conn> {
    Some(connect(DB2, staging, "db2inst1", "datrix")?.unwrap())
}

/// An empty schema of this name.
fn db2_empty(c: &mut dyn Connection, schema: &str) {
    if !backup_target::exists(c, Product::Db2, schema).unwrap() {
        return run(c, &[&format!("CREATE SCHEMA {schema}")]);
    }
    let holds = backup_target::holds(c, Product::Db2, schema).unwrap();
    prepare_target::execute(c, Product::Db2, schema, holds).unwrap();
}

/// Over a new connection, as a session's own schema cannot go.
fn db2_drop(old: Conn, staging: bool, schema: &str) {
    drop(old);
    let mut c = db2_connect(staging).unwrap();
    if backup_target::exists(c.as_mut(), Product::Db2, schema).unwrap() {
        db2_empty(c.as_mut(), schema);
        // Db2 11 keeps a package for each block of statements for a while.
        for p in rows(c.as_mut(), &format!("SELECT pkgname FROM SYSCAT.PACKAGES WHERE pkgschema = '{schema}'")) {
            let _ = c.execute(&format!("DROP PACKAGE {schema}.{}", p.trim_end()), 1);
        }
        run(c.as_mut(), &[&format!("DROP SCHEMA {schema} RESTRICT")]);
    }
}

fn db2_backup(c: &mut dyn Connection, schema: &str, block: bool, to: &Path, ctl: &Control) -> Result<Vec<String>, String> {
    let major = backup_target::version(c, Product::Db2).unwrap().0;
    db2::backup(c, major, schema, block, to, ctl)
}

fn db2_restore(c: &mut dyn Connection, schema: &str, from: &Path, ctl: &Control) -> Result<Vec<String>, String> {
    let major = backup_target::version(c, Product::Db2).unwrap().0;
    db2::restore(c, major, schema, from, ctl, &mut |c| {
        let holds = backup_target::holds(c, Product::Db2, schema).map_err(|e| e.to_string())?;
        prepare_target::execute(c, Product::Db2, schema, holds).map_err(|e| e.to_string())
    })
}

fn db2_schema(c: &mut dyn Connection) {
    run(
        c,
        &[
            "SET CURRENT SCHEMA = DATRIX_BK_A",
            "SET CURRENT PATH = SYSTEM PATH, DATRIX_BK_A",
            "CREATE TABLE kinds(id INT NOT NULL PRIMARY KEY, si SMALLINT, bi BIGINT, de DECIMAL(31,10), r REAL, d DOUBLE, df DECFLOAT(34), df16 DECFLOAT(16), bo BOOLEAN, c CHAR(5), v VARCHAR(200), vb VARCHAR(20) FOR BIT DATA, \
             cb CHAR(4) FOR BIT DATA, bn BINARY(4), vn VARBINARY(20), g VARGRAPHIC(20), dt DATE, ti TIME, ts TIMESTAMP(12), t0 TIMESTAMP(0), x XML)",
            "INSERT INTO kinds VALUES (1, -32768, 9223372036854775807, 123456789012345678901.0123456789, 1.1E0, 1E0/3, DECFLOAT('1.00'), DECFLOAT('-Infinity'), TRUE, 'a', 'it''s' || CHR(10) || 'naïve 客 😀 ', X'00FF', X'00010203', BX'00FF00FF', BX'', \
             '客', '9999-12-31', '24.00.00', '2026-12-24-10.00.00.123456789012', '2026-12-24-10.00.00', XMLPARSE(DOCUMENT '<a>  <b c=\"é\">&lt;</b> </a>' PRESERVE WHITESPACE))",
            "INSERT INTO kinds(id, v, df, d, r) VALUES (2, '', DECFLOAT('NaN'), 1.7976931348623157E308, 1.1754944E-38)",
            "INSERT INTO kinds(id) VALUES (3)",
            "CREATE TABLE cust(id INT NOT NULL GENERATED ALWAYS AS IDENTITY, name VARCHAR(50) NOT NULL, n INT, dbl INT GENERATED ALWAYS AS (n * 2), CONSTRAINT pk PRIMARY KEY (id), CONSTRAINT ck CHECK (n >= 0))",
            "INSERT INTO cust(name, n) WITH t(i) AS (VALUES 1 UNION ALL SELECT i + 1 FROM t WHERE i < 5000) SELECT 'name ' || i, i FROM t",
            "DELETE FROM cust WHERE id = 7",
            "CREATE TABLE \"Mixed Case\"(\"a b\" INT, CONSTRAINT fk FOREIGN KEY (\"a b\") REFERENCES cust(id))",
            "INSERT INTO \"Mixed Case\" VALUES (5), (NULL)",
            "CREATE TABLE lobs(id INT, c CLOB(10M), b BLOB(10M), x XML, vb VARCHAR(20000) FOR BIT DATA, v VARCHAR(30000))",
            "INSERT INTO lobs VALUES (1, NULL, EMPTY_BLOB(), NULL, NULL, NULL), (2, EMPTY_CLOB(), NULL, NULL, X'00', 'short')",
            // Longer than a piece, and not a multiple of one; characters of more than one byte.
            "BEGIN DECLARE c CLOB(10M); DECLARE i INT DEFAULT 0; SET c = EMPTY_CLOB(); WHILE i < 21 DO SET c = c || REPEAT(CLOB('é😀x' || CHR(10)), 1000) || i; SET i = i + 1; END WHILE; \
             INSERT INTO lobs VALUES (3, c, BLOB(c), XMLPARSE(DOCUMENT '<r>' || REPEAT(CLOB('<i> é</i>'), 3000) || '</r>' PRESERVE WHITESPACE), CAST(REPEAT(X'00FF', 9000) AS VARCHAR(20000) FOR BIT DATA), REPEAT('ab ', 9999)); END",
            "CREATE TABLE part(i INT, t VARCHAR(9)) PARTITION BY RANGE (i) (STARTING 0 ENDING 9, STARTING 10 ENDING 99)",
            "INSERT INTO part VALUES (1, 'x'), (50, 'x')",
            "CREATE INDEX ix ON cust(name DESC)",
            "CREATE SEQUENCE sq START WITH 100",
            "CREATE FUNCTION f(a INT) RETURNS INT RETURN a * 2",
            "CREATE VIEW a_view AS SELECT f(id) n FROM cust",
            "CREATE VIEW above AS SELECT COUNT(*) n FROM a_view",
            "CREATE TRIGGER tr BEFORE INSERT ON part REFERENCING NEW AS n FOR EACH ROW SET n.t = 'fired'",
            "CREATE PROCEDURE p(OUT o INT) BEGIN SELECT COUNT(*) INTO o FROM cust; END",
            "CREATE ALIAS al FOR cust",
            "CREATE VARIABLE gv INT DEFAULT 5",
            "CREATE TABLE mq AS (SELECT COUNT(*) n FROM cust) DATA INITIALLY DEFERRED REFRESH DEFERRED",
            "REFRESH TABLE mq",
            // As most tools write it, and it needs a view.
            "CREATE VIEW plain AS SELECT id FROM cust",
            "CREATE TABLE \"DATRIX_BK_A\".\"MQV\" AS (SELECT COUNT(*) n FROM plain) DATA INITIALLY DEFERRED REFRESH DEFERRED",
            "COMMENT ON TABLE cust IS 'it''s'",
        ],
    );
}

/// What both sides have to agree on, value by value.
fn db2_data(c: &mut dyn Connection) -> Vec<Vec<String>> {
    run(c, &["SET CURRENT SCHEMA = DATRIX_BK_A", "SET CURRENT PATH = SYSTEM PATH, DATRIX_BK_A"]);
    [
        "SELECT id, si, bi, de, HEX(r), HEX(d), HEX(df), HEX(df16), bo, HEX(c), HEX(v), HEX(vb), HEX(cb), HEX(bn), HEX(vn), LENGTH(vn), HEX(g), HEX(dt), HEX(ti), HEX(ts), HEX(t0), XMLSERIALIZE(x AS CLOB(1M)) FROM kinds ORDER BY id",
        "SELECT COUNT(*), SUM(BIGINT(id) * n), SUM(dbl), MIN(id), MAX(name) FROM cust",
        "SELECT * FROM \"Mixed Case\" ORDER BY 1",
        "SELECT id, LENGTH(c), LENGTH(b), c, XMLSERIALIZE(x AS CLOB(10M)), LENGTH(vb), HEX(CAST(SUBSTR(vb, 1, 1) AS VARCHAR(1) FOR BIT DATA)), v FROM lobs ORDER BY id",
        "WITH k(k) AS (VALUES 0 UNION ALL SELECT k + 1 FROM k WHERE k < 20) SELECT k, HEX(VARBINARY(SUBSTR(b, k * 8000 + 1, 8000), 8000)) FROM lobs, k WHERE id = 3 ORDER BY k",
        "WITH k(k) AS (VALUES 0 UNION ALL SELECT k + 1 FROM k WHERE k < 8) SELECT k, HEX(CAST(SUBSTR(vb, k * 2000 + 1, 2000) AS VARCHAR(2000) FOR BIT DATA)), HEX(SUBSTR(b, 168001, 32)) FROM lobs, k WHERE id = 3 ORDER BY k",
        "SELECT i, t FROM part ORDER BY i",
        "SELECT a.n, m.n, gv FROM above a, mq m",
        "SELECT remarks FROM SYSCAT.TABLES WHERE tabschema = 'DATRIX_BK_A' AND tabname = 'CUST'",
        "SELECT generated, identity FROM SYSCAT.COLUMNS WHERE tabschema = 'DATRIX_BK_A' AND colname IN ('ID', 'DBL') ORDER BY tabname, colno",
    ]
    .iter()
    .map(|sql| rows(c, sql))
    .collect()
}

#[test]
fn db2_production_replaces_staging() {
    let _shared = SPACES.read().unwrap_or_else(PoisonError::into_inner);
    let Some(mut from) = db2_connect(false) else { return };
    let d = Dir::new("db2-replace");
    db2_empty(from.as_mut(), "DATRIX_BK_A");
    db2_schema(from.as_mut());
    let file = d.0.join("a.zip");
    let limits = db2_backup(from.as_mut(), "DATRIX_BK_A", true, &file, &Control::default()).unwrap();
    assert_eq!(limits, Vec::<String>::new());
    let data = db2_data(from.as_mut());
    assert_eq!(rows(from.as_mut(), "SELECT COUNT(*) FROM SYSTOOLS.DB2LOOK_INFO WHERE obj_schema = 'DATRIX_BK_A'"), ["0"], "Db2's own notes are cleaned up");

    let mut to = db2_connect(true).unwrap();
    db2_empty(to.as_mut(), "DATRIX_BK_A");
    run(to.as_mut(), &["CREATE TABLE DATRIX_BK_A.only_here(i INT)", "CREATE TABLE DATRIX_BK_A.cust(i INT)", "CREATE VIEW DATRIX_BK_A.old AS SELECT * FROM DATRIX_BK_A.cust", "SET CURRENT SCHEMA = DATRIX_BK_A"]);
    // The schema's rights stay, and those that go with the old tables are named.
    run(to.as_mut(), &["GRANT CREATEIN, SELECTIN ON SCHEMA DATRIX_BK_A TO USER appuser WITH GRANT OPTION", "GRANT LOAD ON SCHEMA DATRIX_BK_A TO USER appuser", "GRANT DROPIN ON SCHEMA DATRIX_BK_A TO PUBLIC", "GRANT SELECT ON DATRIX_BK_A.cust TO USER appuser"]);
    let rights = "SELECT TRIM(grantee), createinauth, selectinauth, loadauth, dropinauth FROM SYSCAT.SCHEMAAUTH WHERE schemaname = 'DATRIX_BK_A' AND grantortype <> 'S' ORDER BY 1";
    let limits = db2_restore(to.as_mut(), "DATRIX_BK_A", &file, &Control::default()).unwrap();
    assert!(limits.len() == 1 && limits[0].contains("APPUSER"), "{limits:?}");
    assert_eq!(rows(to.as_mut(), rights), ["APPUSER|G|G|Y|N", "PUBLIC|N|N|N|Y"]);
    let got = db2_data(to.as_mut());
    for (got, want) in got.iter().zip(&data) {
        assert_eq!(got, want);
    }
    assert_eq!(rows(to.as_mut(), "SELECT tabname FROM SYSCAT.TABLES WHERE tabschema = 'DATRIX_BK_A' AND (tabname IN ('ONLY_HERE', 'OLD') OR tabname LIKE 'DATRIX_PART%')"), Vec::<String>::new());
    run(to.as_mut(), &["INSERT INTO cust(name, n) VALUES ('next', 1)", "INSERT INTO part VALUES (2, 'y')"]);
    assert_eq!(rows(to.as_mut(), "SELECT id FROM cust WHERE name = 'next'"), ["5001"], "numbers go on");
    assert_eq!(rows(to.as_mut(), "SELECT t FROM part WHERE i = 2"), ["fired"]);
    assert!(to.execute("INSERT INTO cust(name, n) VALUES ('bad', -1)", 1).is_err(), "checks are back");
    db2_drop(to, true, "DATRIX_BK_A");
    db2_drop(from, false, "DATRIX_BK_A");
}

#[test]
fn db2_refuses_what_it_would_lose() {
    let _shared = SPACES.read().unwrap_or_else(PoisonError::into_inner);
    let Some(mut conn) = db2_connect(false) else { return };
    let c = conn.as_mut();
    let d = Dir::new("db2-refuse");
    let to = d.0.join("b.zip");
    db2_empty(c, "DATRIX_BK_B");
    let cases: [(&[&str], &str); 6] = [
        (&["CREATE TABLE DATRIX_BK_B.t(i INT)", "CREATE TABLE \"DATRIX_BK_B\".\"MU\" AS (SELECT i FROM DATRIX_BK_B.t) DATA INITIALLY DEFERRED REFRESH DEFERRED MAINTAINED BY USER"], "MU"),
        (&["CREATE MODULE DATRIX_BK_B.m"], "modules"),
        (&["CREATE TYPE DATRIX_BK_B.dt AS INTEGER WITH COMPARISONS", "CREATE TABLE DATRIX_BK_B.t(i DATRIX_BK_B.dt)"], "type DT"),
        (&["CREATE TABLE DATRIX_BK_B.t(i INT)", "ALTER TABLE DATRIX_BK_B.t ACTIVATE ROW ACCESS CONTROL"], "rules hide"),
        (&["CREATE TABLE DATRIX_BK_B.t(v VARCHAR(9))", "INSERT INTO DATRIX_BK_B.t VALUES (CAST(X'00' AS VARCHAR(1)))"], "NUL"),
        (&["CREATE TABLE DATRIX_BK_B.\"a\"\"b\"(i INT)"], "quote mark"),
    ];
    for (make, why) in cases {
        run(c, make);
        let e = db2_backup(c, "DATRIX_BK_B", false, &to, &Control::default()).unwrap_err();
        assert!(e.contains(why), "{e}");
        assert!(!to.exists() && !d.0.join("b.zip.part").exists());
        db2_empty(c, "DATRIX_BK_B");
    }
    run(c, &["BEGIN DECLARE s, n VARCHAR(128); SET s = 'DATRIX_BK_B'; SET n = 'XS'; CALL SYSPROC.XSR_REGISTER(s, n, 'http://x/y.xsd', BLOB('<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:element name=\"a\"/></xs:schema>'), NULL); END"]);
    let e = db2_backup(c, "DATRIX_BK_B", false, &to, &Control::default()).unwrap_err();
    run(c, &["DROP XSROBJECT DATRIX_BK_B.XS"]);
    assert!(e.contains("XML schemas"), "{e}");
    // Another name.
    run(c, &["CREATE TABLE DATRIX_BK_B.t(i INT)"]);
    db2_backup(c, "DATRIX_BK_B", false, &to, &Control::default()).unwrap();
    assert!(db2_restore(c, "DATRIX_BK_X", &to, &Control::default()).unwrap_err().contains("only be restored as DATRIX_BK_B"));
    db2_drop(conn, false, "DATRIX_BK_B");
}

#[test]
fn db2_blocks_changes_and_stops() {
    let _shared = SPACES.read().unwrap_or_else(PoisonError::into_inner);
    let Some(mut conn) = db2_connect(false) else { return };
    let c = conn.as_mut();
    let d = Dir::new("db2-block");
    let to = d.0.join("c.zip");
    db2_empty(c, "DATRIX_BK_C");
    run(c, &["CREATE TABLE DATRIX_BK_C.t(i INT, v VARCHAR(200))", "INSERT INTO DATRIX_BK_C.t WITH t(i) AS (VALUES 1 UNION ALL SELECT i + 1 FROM t WHERE i < 100000) SELECT i, REPEAT('x', 200) FROM t"]);
    // Someone writes to it: changes cannot be blocked, and that is said.
    let mut other = db2_connect(false).unwrap();
    run(other.as_mut(), &["BEGIN", "INSERT INTO DATRIX_BK_C.t VALUES (0, '')"]);
    let e = db2_backup(c, "DATRIX_BK_C", true, &to, &Control::default()).unwrap_err();
    assert!(e.contains("T is being written to"), "{e}");
    run(other.as_mut(), &["ROLLBACK"]);
    // Blocked while it is copied, free afterwards.
    let ctl = Arc::new(Control::default());
    let writer = {
        let ctl = ctl.clone();
        std::thread::spawn(move || {
            while ctl.bytes() == 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
            run(other.as_mut(), &["SET CURRENT LOCK TIMEOUT 0"]);
            let refused = other.execute("INSERT INTO DATRIX_BK_C.t VALUES (0, '')", 1).is_err();
            ctl.stop();
            (refused, other)
        })
    };
    assert_eq!(db2_backup(c, "DATRIX_BK_C", true, &to, &ctl), Err(STOPPED.into()));
    let (refused, mut other) = writer.join().unwrap();
    assert!(refused && !to.exists() && !d.0.join("c.zip.part").exists());
    run(other.as_mut(), &["INSERT INTO DATRIX_BK_C.t VALUES (0, '')"]);
    // A stopped restore says so.
    db2_backup(c, "DATRIX_BK_C", true, &to, &Control::default()).unwrap();
    let ctl = Arc::new(Control::default());
    let stop = ctl.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(3));
        stop.stop();
    });
    assert_eq!(db2_restore(c, "DATRIX_BK_C", &to, &ctl), Err(STOPPED.into()));
    t.join().unwrap();
    db2_drop(conn, false, "DATRIX_BK_C");
}

#[test]
fn db2_functions_in_tables_and_what_others_lose() {
    let _shared = SPACES.read().unwrap_or_else(PoisonError::into_inner);
    let Some(mut conn) = db2_connect(false) else { return };
    let c = conn.as_mut();
    let d = Dir::new("db2-function");
    let file = d.0.join("g.zip");
    for s in ["DATRIX_BK_H", "DATRIX_BK_G"] {
        db2_empty(c, s);
    }
    run(
        c,
        &[
            "CREATE FUNCTION DATRIX_BK_G.twice(a INT) RETURNS INT DETERMINISTIC NO EXTERNAL ACTION CONTAINS SQL RETURN a * 2",
            "CREATE TABLE DATRIX_BK_G.t(i INT NOT NULL PRIMARY KEY, name VARCHAR(20), g INT GENERATED ALWAYS AS (DATRIX_BK_G.twice(i)))",
            "INSERT INTO DATRIX_BK_G.t(i, name) VALUES (4, 'a')",
            // Db2 keeps a view of its own for it.
            "CREATE INDEX DATRIX_BK_G.up ON DATRIX_BK_G.t(UPPER(name))",
            // This one can only be made after the rows.
            "CREATE VIEW DATRIX_BK_G.v AS SELECT g FROM DATRIX_BK_G.t",
            "CREATE FUNCTION DATRIX_BK_G.total() RETURNS INT READS SQL DATA RETURN SELECT SUM(g) FROM DATRIX_BK_G.v",
            "GRANT SELECT ON DATRIX_BK_G.t TO USER appuser",
            "CREATE TABLE DATRIX_BK_H.child(i INT, CONSTRAINT fk_t FOREIGN KEY (i) REFERENCES DATRIX_BK_G.t)",
            "CREATE TABLE DATRIX_BK_H.sums AS (SELECT COUNT(*) n FROM DATRIX_BK_G.t) DATA INITIALLY DEFERRED REFRESH DEFERRED",
        ],
    );
    db2_backup(c, "DATRIX_BK_G", false, &file, &Control::default()).unwrap();
    let others = backup_target::outside(c, Product::Db2, "DATRIX_BK_G").unwrap();
    assert_eq!(others, ["foreign key DATRIX_BK_H.CHILD.FK_T", "query table DATRIX_BK_H.SUMS"]);
    // Stopped when the old objects are gone: this is the only time that anybody can say whose rights went with them.
    let ctl = Control::default();
    let major = backup_target::version(c, Product::Db2).unwrap().0;
    let e = db2::restore(c, major, "DATRIX_BK_G", &file, &ctl, &mut |c| {
        let holds = backup_target::holds(c, Product::Db2, "DATRIX_BK_G").map_err(|e| e.to_string())?;
        ctl.stop();
        prepare_target::execute(c, Product::Db2, "DATRIX_BK_G", holds).map_err(|e| e.to_string())
    })
    .unwrap_err();
    assert!(e.starts_with(STOPPED) && e.contains("\n\n") && e.contains("APPUSER"), "{e}");
    assert_eq!(backup_target::lost(c, Product::Db2, "DATRIX_BK_G", others.clone()), others);
    assert_eq!(db2_restore(c, "DATRIX_BK_G", &file, &Control::default()), Ok(vec![]));
    assert_eq!(rows(c, "SELECT i, name, g, DATRIX_BK_G.total() FROM DATRIX_BK_G.t"), ["4|a|8|8"]);
    assert_eq!(rows(c, "SELECT COUNT(*) FROM SYSCAT.INDEXES WHERE tabschema = 'DATRIX_BK_G' AND indname = 'UP' AND viewname IS NOT NULL"), ["1"]);
    db2_drop(conn, false, "DATRIX_BK_H");
    db2_drop(db2_connect(false).unwrap(), false, "DATRIX_BK_G");
}

#[test]
fn db2_a_schema_db2_made_itself() {
    let _shared = SPACES.read().unwrap_or_else(PoisonError::into_inner);
    let Some(mut conn) = db2_connect(false) else { return };
    let c = conn.as_mut();
    let d = Dir::new("db2-implicit");
    let file = d.0.join("f.zip");
    // Without CREATE SCHEMA it belongs to SYSIBM.
    let make = ["CREATE TABLE DATRIX_BK_F.t(i INT)", "INSERT INTO DATRIX_BK_F.t VALUES (1)"];
    run(c, &make);
    assert_eq!(db2_backup(c, "DATRIX_BK_F", false, &file, &Control::default()), Ok(vec![]));
    assert_eq!(db2_restore(c, "DATRIX_BK_F", &file, &Control::default()), Ok(vec![]));
    assert_eq!(rows(c, "SELECT i FROM DATRIX_BK_F.t"), ["1"]);
    assert_eq!(rows(c, "SELECT createinauth FROM SYSCAT.SCHEMAAUTH WHERE schemaname = 'DATRIX_BK_F' AND grantee = 'PUBLIC'"), ["Y"], "anyone could create in it");
    db2_drop(conn, false, "DATRIX_BK_F");
}

#[test]
fn db2_odd_tables() {
    let _alone = SPACES.write().unwrap_or_else(PoisonError::into_inner);
    let Some(mut from) = db2_connect(false) else { return };
    let d = Dir::new("db2-odd");
    db2_empty(from.as_mut(), "DATRIX_BK_E");
    // Only production has this table space.
    let _ = from.execute("CREATE TABLESPACE datrix_bk_ts", 1);
    run(
        from.as_mut(),
        &[
            "SET CURRENT SCHEMA = DATRIX_BK_E",
            "CREATE TABLE spaced(i INT NOT NULL PRIMARY KEY) IN datrix_bk_ts INDEX IN datrix_bk_ts",
            "INSERT INTO spaced VALUES (1), (2)",
            "CREATE TABLE parts(i INT) PARTITION BY RANGE (i) (STARTING 0 ENDING 9 IN datrix_bk_ts, STARTING 10 ENDING 99 IN datrix_bk_ts)",
            "INSERT INTO parts VALUES (1), (20)",
            "CREATE TABLE changed(i INT, at TIMESTAMP NOT NULL GENERATED ALWAYS FOR EACH ROW ON UPDATE AS ROW CHANGE TIMESTAMP)",
            "INSERT INTO changed(i) VALUES (1)",
            "CREATE TABLE hidden(i INT, h INT NOT NULL IMPLICITLY HIDDEN DEFAULT 7, d INT NOT NULL GENERATED BY DEFAULT AS IDENTITY (START WITH 50))",
            "INSERT INTO hidden(i, h) VALUES (1, 8)",
            "CREATE TABLE period(i INT NOT NULL, a DATE NOT NULL, b DATE NOT NULL, PERIOD BUSINESS_TIME (a, b), PRIMARY KEY (i, BUSINESS_TIME WITHOUT OVERLAPS))",
            "INSERT INTO period VALUES (1, '2026-01-01', '2026-06-01'), (1, '2026-06-01', '2026-12-01')",
            "CREATE TABLE mdc(i INT, g INT) ORGANIZE BY DIMENSIONS (g) COMPRESS YES",
            "INSERT INTO mdc VALUES (1, 1), (2, 2)",
            // Each needs the other.
            "CREATE TABLE a(i INT NOT NULL PRIMARY KEY, b INT)",
            "CREATE TABLE b(i INT NOT NULL PRIMARY KEY, a INT REFERENCES a)",
            "ALTER TABLE a ADD FOREIGN KEY (b) REFERENCES b",
            "INSERT INTO a VALUES (1, NULL)",
            "INSERT INTO b VALUES (1, 1)",
            "UPDATE a SET b = 1",
            "CREATE TABLE xi(x XML)",
            "INSERT INTO xi VALUES ('<a><b>1</b></a>')",
            "CREATE INDEX xb ON xi(x) GENERATE KEY USING XMLPATTERN '/a/b' AS SQL DOUBLE",
            "CREATE TABLE void(i INT)",
            "CREATE TABLE stamped(i INT NOT NULL, s TIMESTAMP(12) NOT NULL GENERATED ALWAYS AS ROW BEGIN, e TIMESTAMP(12) NOT NULL GENERATED ALWAYS AS ROW END, t TIMESTAMP(12) GENERATED ALWAYS AS TRANSACTION START ID, PERIOD SYSTEM_TIME (s, e))",
            "INSERT INTO stamped(i) VALUES (1)",
        ],
    );
    let file = d.0.join("e.zip");
    let limits = db2_backup(from.as_mut(), "DATRIX_BK_E", false, &file, &Control::default()).unwrap();
    assert!(limits.len() == 1 && ["CHANGED.AT", "STAMPED.S", "STAMPED.E", "STAMPED.T"].iter().all(|c| limits[0].contains(c)), "{limits:?}");
    let mut to = db2_connect(true).unwrap();
    db2_empty(to.as_mut(), "DATRIX_BK_E");
    assert_eq!(db2_restore(to.as_mut(), "DATRIX_BK_E", &file, &Control::default()), Ok(vec![]));
    run(to.as_mut(), &["SET CURRENT SCHEMA = DATRIX_BK_E", "INSERT INTO hidden(i) VALUES (2)"]);
    assert_eq!(rows(to.as_mut(), "SELECT i, h, CASE WHEN d > 50 THEN 'after' ELSE CHAR(d) END FROM hidden ORDER BY i").iter().map(|r| r.trim()).collect::<Vec<_>>(), ["1|8|50", "2|7|after"]);
    assert_eq!(rows(to.as_mut(), "SELECT a.b, b.a, (SELECT COUNT(*) FROM period), (SELECT COUNT(*) FROM mdc) FROM a, b"), ["1|1|2|2"]);
    // Rows over time, which could not be copied as they are.
    run(
        from.as_mut(),
        &[
            "CREATE TABLE hist(i INT NOT NULL, s TIMESTAMP(12) NOT NULL GENERATED ALWAYS AS ROW BEGIN, e TIMESTAMP(12) NOT NULL GENERATED ALWAYS AS ROW END, t TIMESTAMP(12) GENERATED ALWAYS AS TRANSACTION START ID, PERIOD SYSTEM_TIME (s, e))",
            "CREATE TABLE hist_old LIKE hist",
            "ALTER TABLE hist ADD VERSIONING USE HISTORY TABLE hist_old",
        ],
    );
    assert!(db2_backup(from.as_mut(), "DATRIX_BK_E", false, &file, &Control::default()).unwrap_err().contains("history of these tables"));
    run(from.as_mut(), &["ALTER TABLE hist DROP VERSIONING"]);
    db2_drop(to, true, "DATRIX_BK_E");
    db2_drop(from, false, "DATRIX_BK_E");
    run(db2_connect(false).unwrap().as_mut(), &["DROP TABLESPACE datrix_bk_ts"]);
}
