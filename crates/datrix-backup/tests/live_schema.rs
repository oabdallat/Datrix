//! Round trips of Oracle and Db2 schemas against real servers, over JDBC: `DATRIX_TEST_ORACLE` and `DATRIX_TEST_DB2`
//! (`host:port`), each with the driver's jar in `<name>_JAR`. The database is FREEPDB1 or `DATRIX`, another one can be named
//! in `<name>_DB`; `<name>_STAGING` names a second one to restore into, else it is the same. Uses schemas `DATRIX_BK_*`.

use datrix_application::commands::prepare_target;
use datrix_application::queries::backup_target::{self, Holds, Product};
use datrix_backup::{Control, STOPPED, oracle};
use datrix_core::{Connection, ConnectionConfig, Driver};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

type Conn = Box<dyn Connection>;

fn run(c: &mut dyn Connection, statements: &[&str]) {
    for s in statements {
        c.execute(s, 1).unwrap_or_else(|e| panic!("{e}\n{s}"));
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
    let path = rows(c.as_mut(), "SELECT directory_path FROM all_directories WHERE directory_name = 'DATA_PUMP_DIR'").remove(0);
    let path = path.split("/dpdump/").next().unwrap().trim_end_matches("/dpdump").to_string() + "/dpdump"; // one both databases reach
    // (Two tests may do this at once.)
    let _ = c.execute(&format!("CREATE OR REPLACE DIRECTORY {FOLDER} AS '{path}'"), 1);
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
    let file = d.0.join("a.zip");
    let limits = oracle_backup(from.as_mut(), "DATRIX_BK_A", &file, &Control::default()).unwrap();
    assert!(limits.len() == 2 && limits[0].contains("NIGHTLY") && limits[1].contains("LK"), "{limits:?}");
    let (data, view) = (rows(from.as_mut(), ORACLE_DATA), rows(from.as_mut(), "SELECT pk.f(1), sq.NEXTVAL FROM dual"));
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
    run(to.as_mut(), &["INSERT INTO cust(name) VALUES ('next')"]);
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

#[test]
fn oracle_stops() {
    let Some(mut sys) = oracle_system(false) else { return };
    let d = Dir::new("ora-stop");
    oracle_user(false, "DATRIX_BK_D", "d");
    run(sys.as_mut(), &["CREATE TABLE DATRIX_BK_D.t(i INT)"]);
    let ctl = Arc::new(Control::default());
    let stop = ctl.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(12));
        stop.stop();
    });
    let to = d.0.join("d.zip");
    assert_eq!(oracle_backup(sys.as_mut(), "DATRIX_BK_D", &to, &ctl), Err(STOPPED.into()));
    t.join().unwrap();
    assert!(!to.exists() && !d.0.join("d.zip.part").exists());
    assert_eq!(rows(sys.as_mut(), "SELECT COUNT(*) FROM user_tables WHERE table_name LIKE 'DTX\\_%' ESCAPE '\\' AND table_name IN (SELECT job_name FROM user_datapump_jobs WHERE state = 'NOT RUNNING')"), ["0"]);
    assert!(backup_target::folders(sys.as_mut()).unwrap().contains(&FOLDER.to_string()));
    assert_eq!(backup_target::holds(sys.as_mut(), Product::Oracle, "DATRIX_BK_D").unwrap(), Holds::Objects(1));
    run(sys.as_mut(), &["DROP USER DATRIX_BK_D CASCADE"]);
}
