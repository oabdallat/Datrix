//! Makes the database a restore writes into ready: creates a missing one, empties one that is to be replaced.

use crate::Result;
use crate::queries::backup_target::{self, Holds, ORACLE_OBJECTS, Product, command};
use datrix_core::{Connection, Dialect, ResultSet, Value};

/// Drops everything in an Oracle schema but the account itself, over and over until nothing more goes: an object may need
/// another one gone first. A link can only be dropped by its owner; for others it stays.
/// Queues and rules come first, and an error with them ends it: Oracle drops them only through packages, which not every
/// account may use (so they are called by name: else the whole block would not even compile), and nothing else is gone yet.
fn empty_oracle(schema: &str) -> String {
    format!(
        r#"DECLARE
  s VARCHAR2(128) := {};
  TYPE names IS TABLE OF VARCHAR2(400);
  kinds names; objs names; o VARCHAR2(400); n PLS_INTEGER; before PLS_INTEGER := -1;
BEGIN
  FOR t IN (SELECT queue_table FROM all_queue_tables WHERE owner = s) LOOP
    EXECUTE IMMEDIATE 'BEGIN DBMS_AQADM.DROP_QUEUE_TABLE(:1, TRUE); END;' USING '"' || s || '"."' || t.queue_table || '"';
  END LOOP;
  FOR r IN (SELECT object_type, object_name FROM all_objects WHERE owner = s AND object_type IN ('RULE SET', 'RULE', 'EVALUATION CONTEXT')
      ORDER BY CASE object_type WHEN 'RULE SET' THEN 1 WHEN 'RULE' THEN 2 ELSE 3 END) LOOP
    EXECUTE IMMEDIATE 'BEGIN DBMS_RULE_ADM.DROP_' || REPLACE(r.object_type, ' ', '_') || '(:1, ' || CASE r.object_type WHEN 'RULE SET' THEN 'FALSE' ELSE 'TRUE' END || '); END;'
      USING '"' || s || '"."' || r.object_name || '"';
  END LOOP;
  LOOP
    SELECT object_type, object_name BULK COLLECT INTO kinds, objs FROM all_objects
      WHERE owner = s AND {ORACLE_OBJECTS} AND (object_type <> 'DATABASE LINK' OR s = USER)
      ORDER BY CASE object_type WHEN 'JOB' THEN 1 WHEN 'MATERIALIZED VIEW' THEN 2 WHEN 'TABLE' THEN 3 ELSE 4 END;
    n := kinds.COUNT;
    EXIT WHEN n = 0 OR n = before;
    before := n;
    FOR i IN 1 .. n LOOP
      o := '"' || s || '"."' || objs(i) || '"';
      BEGIN
        CASE kinds(i)
          WHEN 'JOB' THEN DBMS_SCHEDULER.DROP_JOB(o, TRUE);
          WHEN 'PROGRAM' THEN DBMS_SCHEDULER.DROP_PROGRAM(o, TRUE);
          WHEN 'SCHEDULE' THEN DBMS_SCHEDULER.DROP_SCHEDULE(o, TRUE);
          WHEN 'CHAIN' THEN DBMS_SCHEDULER.DROP_CHAIN(o, TRUE);
          WHEN 'SCHEDULER GROUP' THEN DBMS_SCHEDULER.DROP_GROUP(o, TRUE);
          WHEN 'FILE WATCHER' THEN DBMS_SCHEDULER.DROP_FILE_WATCHER(o, TRUE);
          WHEN 'MINING MODEL' THEN EXECUTE IMMEDIATE 'BEGIN DBMS_DATA_MINING.DROP_MODEL(:1, TRUE); END;' USING o;
          WHEN 'TABLE' THEN EXECUTE IMMEDIATE 'DROP TABLE ' || o || ' CASCADE CONSTRAINTS PURGE';
          WHEN 'TYPE' THEN EXECUTE IMMEDIATE 'DROP TYPE ' || o || ' FORCE';
          WHEN 'DATABASE LINK' THEN EXECUTE IMMEDIATE 'DROP DATABASE LINK "' || objs(i) || '"';
          ELSE EXECUTE IMMEDIATE 'DROP ' || kinds(i) || ' ' || o;
        END CASE;
      EXCEPTION WHEN OTHERS THEN NULL; -- gone with another one, or tried again: what stays is counted afterwards
      END;
    END LOOP;
  END LOOP;
END;"#,
        Dialect::Fetch.quote_str(schema)
    )
}

/// Statements that give the rights in `rows` of Db2's `SYSCAT.SCHEMAAUTH` again. Older versions know fewer of them.
fn schema_grants(rows: &ResultSet, schema: &str) -> Vec<String> {
    const RIGHTS: [&str; 12] = ["ALTERIN", "CREATEIN", "DROPIN", "SELECTIN", "INSERTIN", "UPDATEIN", "DELETEIN", "EXECUTEIN", "SCHEMAADM", "ACCESSCTRL", "DATAACCESS", "LOAD"];
    let mut out = vec![];
    for row in &rows.rows {
        let get = |name: &str| rows.columns.iter().position(|c| c.eq_ignore_ascii_case(name)).and_then(|i| row.get(i)).map(|v| v.to_string().trim_end().to_string()).unwrap_or_default();
        let kind = match get("GRANTEETYPE").as_str() {
            "U" => "USER ",
            "R" => "ROLE ",
            _ => "GROUP ",
        };
        let who = if get("GRANTEE") == "PUBLIC" { "PUBLIC".to_string() } else { format!("{kind}{}", Dialect::Fetch.quote_ident(&get("GRANTEE"))) };
        for right in RIGHTS {
            let held = get(&format!("{right}AUTH"));
            if held == "Y" || held == "G" {
                out.push(format!("GRANT {right} ON SCHEMA {} TO {who}{}", Dialect::Fetch.quote_ident(schema), if held == "G" { " WITH GRANT OPTION" } else { "" }));
            }
        }
    }
    out
}

/// Oracle and Db2: takes everything out of a schema.
fn empty_schema(c: &mut dyn Connection, p: Product, db: &str) -> Result<()> {
    if p == Product::Oracle {
        c.execute(&empty_oracle(db), 1)?;
    } else {
        let name = Dialect::Fetch.quote_str(db);
        let rs = c.execute(&format!("SELECT owner FROM SYSCAT.SCHEMATA WHERE schemaname = {name}"), 1)?;
        let owner = rs.rows.first().and_then(|r| r.first()).ok_or("the server did not say whose schema it is")?.to_string();
        // Db2 gives the owner's again by itself, and nobody can give rights to themself.
        let rights = c.execute(
            &format!("SELECT * FROM SYSCAT.SCHEMAAUTH WHERE schemaname = {name} AND NOT (grantortype = 'S' AND grantee = {}) AND NOT (granteetype = 'U' AND grantee = SESSION_USER)", Dialect::Fetch.quote_str(owner.trim_end())),
            100_000,
        )?;
        let rights = schema_grants(&rights, db);
        // The procedure needs this one, which a new database does not have. (As in IBM's manual.)
        if backup_target::count(c, "SELECT COUNT(*) FROM SYSCAT.TABLESPACES WHERE tbspace = 'SYSTOOLSPACE'")? == 0 {
            c.execute("CREATE TABLESPACE SYSTOOLSPACE IN IBMCATGROUP MANAGED BY AUTOMATIC STORAGE EXTENTSIZE 4", 1)?;
        }
        // It also wants a table that does not exist, for its errors. What could not be dropped is found below.
        c.execute(
            &format!(
                "BEGIN DECLARE s, t VARCHAR(128); SET s = 'SYSTOOLS'; SET t = 'DATRIX_DROP_' || HEX(GENERATE_UNIQUE()); CALL SYSPROC.ADMIN_DROP_SCHEMA({name}, NULL, s, t); \
                 IF EXISTS (SELECT 1 FROM SYSCAT.TABLES WHERE tabschema = s AND tabname = t) THEN EXECUTE IMMEDIATE 'DROP TABLE SYSTOOLS.' || t; END IF; END"
            ),
            1,
        )
        .map_err(|e| format!("Db2 did not empty the schema. That takes an administrator's rights (DBADM).\n{e}"))?;
        // It stays, empty, if it is the session's own: the block above is then an object in it.
        if !backup_target::exists(c, p, db)? {
            // Db2 owns one that it made by itself, for a CREATE TABLE. Nobody can make that again.
            let whose = if owner.trim_end() == "SYSIBM" { String::new() } else { format!(" AUTHORIZATION {}", Dialect::Fetch.quote_ident(owner.trim_end())) };
            c.execute(&format!("CREATE SCHEMA {}{whose}", Dialect::Fetch.quote_ident(db)), 1)?;
            for grant in rights {
                c.execute(&grant, 1).map_err(|e| format!("The schema is empty now, and a right on it could not be given again ({grant}): {e}"))?;
            }
        }
    }
    let left = backup_target::objects(c, p, db)?;
    // (An Oracle database link of another account.)
    let links = if p == Product::Oracle && left > 0 { backup_target::links(c, db)? } else { 0 };
    match left - links.min(left) {
        0 => Ok(()),
        1 => Err(format!("1 object in {db} could not be dropped").into()),
        n => Err(format!("{n} objects in {db} could not be dropped").into()),
    }
}

/// What to do about a schema that does not exist: Datrix does not create one.
pub fn missing(p: Product, schema: &str) -> String {
    let create = if p == Product::Oracle { ("USER", " IDENTIFIED BY ...") } else { ("SCHEMA", "") };
    format!("There is no schema {schema} here. Create it first: CREATE {} {}{}", create.0, Dialect::Fetch.quote_ident(schema), create.1)
}

/// `holds` is what the user was shown and agreed to replace.
pub fn execute(c: &mut dyn Connection, p: Product, db: &str, holds: Holds) -> Result<()> {
    tracing::info!(?p, %db, ?holds, "preparing a restore target");
    match (p, holds) {
        (_, Holds::Empty) | (Product::Mongo, Holds::Missing) => {}
        // The restore empties it, in the transaction that fills it again.
        (Product::Postgres, Holds::Objects(_)) => {}
        // Not from template1, which may hold objects that the backup has too.
        (Product::Postgres, Holds::Missing) => {
            c.execute(&format!("CREATE DATABASE {} TEMPLATE template0", Dialect::Postgres.quote_ident(db)), 1)?;
        }
        (Product::MySql, Holds::Missing) => {
            c.execute(&format!("CREATE DATABASE {}", Dialect::MySql.quote_ident(db)), 1)?;
        }
        (Product::MySql, Holds::Objects(_)) => {
            let name = Dialect::MySql.quote_ident(db);
            let rs = c.execute(&format!("SHOW CREATE DATABASE {name}"), 1)?;
            let Some(Value::Text(create)) = rs.rows.first().and_then(|r| r.get(1)) else { return Err("the server did not say how the database was created".into()) };
            c.execute(&format!("DROP DATABASE {name}"), 1)?;
            c.execute(create, 1)?;
        }
        (Product::Mongo, Holds::Objects(_)) => {
            c.execute(&command("dropDatabase", db, ""), 1)?;
        }
        // The account or schema belongs to the target's administrator: its password and rights are not in a backup.
        (Product::Oracle | Product::Db2, Holds::Missing) => return Err(missing(p, db).into()),
        (Product::Oracle | Product::Db2, Holds::Objects(_)) => empty_schema(c, p, db)?,
    }
    Ok(())
}

/// A MySQL session that was in `db` is in no database since that was dropped.
pub fn enter_again(c: &mut dyn Connection, p: Product, db: &str) -> Result<()> {
    if p == Product::MySql {
        c.execute(&format!("USE {}", Dialect::MySql.quote_ident(db)), 1)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queries::backup_target::tests::{Fake, text};

    fn asked(p: Product, holds: Holds, answers: Vec<Vec<Vec<datrix_core::Value>>>) -> Vec<String> {
        let mut f = Fake::new(answers);
        execute(&mut f, p, "a`b\"c", holds).unwrap();
        f.asked
    }

    #[test]
    fn a_missing_database_is_created() {
        assert_eq!(asked(Product::Postgres, Holds::Missing, vec![]), ["CREATE DATABASE \"a`b\"\"c\" TEMPLATE template0"]);
        assert_eq!(asked(Product::MySql, Holds::Missing, vec![]), ["CREATE DATABASE `a``b\"c`"]);
        assert!(asked(Product::Mongo, Holds::Missing, vec![]).is_empty(), "it appears with its first collection");
    }

    #[test]
    fn a_replaced_database_keeps_its_character_set() {
        let created = "CREATE DATABASE `a``b\"c` /*!40100 DEFAULT CHARACTER SET latin1 */";
        let got = asked(Product::MySql, Holds::Objects(3), vec![vec![vec![text("a`b\"c"), text(created)]]]);
        assert_eq!(got, ["SHOW CREATE DATABASE `a``b\"c`", "DROP DATABASE `a``b\"c`", created]);
        let mut f = Fake::new(vec![vec![]]);
        assert!(execute(&mut f, Product::MySql, "d", Holds::Objects(3)).is_err() && f.asked.len() == 1, "not dropped before it can be made again");
        assert_eq!(asked(Product::Mongo, Holds::Objects(3), vec![]), [r#"{"dropDatabase":1,"$db":"a`b\"c"}"#]);
    }

    #[test]
    fn a_mysql_session_goes_back_into_its_database() {
        for (p, want) in [(Product::MySql, &["USE `a``b`"][..]), (Product::Postgres, &[]), (Product::Mongo, &[])] {
            let mut f = Fake::new(vec![]);
            enter_again(&mut f, p, "a`b").unwrap();
            assert_eq!(f.asked, want);
        }
    }

    #[test]
    fn postgres_is_emptied_by_the_restore_itself() {
        assert!(asked(Product::Postgres, Holds::Objects(3), vec![]).is_empty());
    }

    #[test]
    fn a_schema_has_to_be_there() {
        for (p, statement) in [(Product::Oracle, "CREATE USER \"a`b\"\"c\""), (Product::Db2, "CREATE SCHEMA \"a`b\"\"c\"")] {
            let mut f = Fake::new(vec![]);
            let e = execute(&mut f, p, "a`b\"c", Holds::Missing).unwrap_err().to_string();
            assert!(e.contains(statement) && f.asked.is_empty(), "{e}");
        }
    }

    #[test]
    fn a_db2_schema_is_made_again_with_its_owner() {
        let one = |t: &str| vec![vec![text(t)]];
        let mut f = Fake::new(vec![one("BOB  "), vec![], one("0"), vec![], vec![], one("0"), vec![], one("0")]);
        execute(&mut f, Product::Db2, "S", Holds::Objects(3)).unwrap();
        assert!(f.asked[0].contains("SELECT owner") && f.asked[3].contains("TABLESPACE SYSTOOLSPACE") && f.asked[4].contains("ADMIN_DROP_SCHEMA('S'"), "{:?}", f.asked);
        assert_eq!(f.asked[6], "CREATE SCHEMA \"S\" AUTHORIZATION \"BOB\"");
        let mut f = Fake::new(vec![vec![]]);
        assert!(execute(&mut f, Product::Db2, "S", Holds::Objects(3)).is_err() && f.asked.len() == 1, "not dropped before it can be made again");
        let mut f = Fake::new(vec![one("BOB"), vec![], one("1"), vec![], one("1"), one("0")]);
        execute(&mut f, Product::Db2, "S", Holds::Objects(3)).unwrap();
        assert!(!f.asked.iter().any(|s| s.starts_with("CREATE")), "it is the session's own schema and stayed");
        let mut f = Fake::new(vec![one("BOB"), vec![], one("1"), vec![], one("1"), one("2")]);
        assert!(execute(&mut f, Product::Db2, "S", Holds::Objects(3)).unwrap_err().to_string().contains("2 objects"), "something is left");
    }

    #[test]
    fn rights_on_a_db2_schema_are_given_again() {
        let row = |cells: [&str; 5]| cells.map(text).to_vec();
        let rs = ResultSet {
            columns: ["GRANTEE", "GRANTEETYPE", "CREATEINAUTH", "LOADAUTH", "SCHEMARCACAUTH"].map(String::from).to_vec(),
            rows: vec![row(["BOB  ", "U", "G", "Y", "N"]), row(["PUBLIC", "G", "Y", "N", "N"]), row(["a\"b", "R", "N", "Y", "N"])],
            ..Default::default()
        };
        assert_eq!(
            schema_grants(&rs, "S"),
            [
                "GRANT CREATEIN ON SCHEMA \"S\" TO USER \"BOB\" WITH GRANT OPTION",
                "GRANT LOAD ON SCHEMA \"S\" TO USER \"BOB\"",
                "GRANT CREATEIN ON SCHEMA \"S\" TO PUBLIC",
                "GRANT LOAD ON SCHEMA \"S\" TO ROLE \"a\"\"b\"",
            ]
        );
    }

    #[test]
    fn an_oracle_schema_is_emptied_and_the_account_stays() {
        let mut f = Fake::new(vec![vec![], vec![vec![text("0")]]]);
        execute(&mut f, Product::Oracle, "a'b\"c", Holds::Objects(3)).unwrap();
        assert!(f.asked[0].contains("'a''b\"c'") && !f.asked[0].contains("DROP USER"));
        let mut f = Fake::new(vec![vec![], vec![vec![text("1")]], vec![vec![text("0")]]]);
        assert!(execute(&mut f, Product::Oracle, "S", Holds::Objects(3)).unwrap_err().to_string().contains("1 object"));
    }

    #[test]
    fn an_empty_database_is_left_alone() {
        for p in [Product::Postgres, Product::MySql, Product::Mongo, Product::Oracle, Product::Db2] {
            assert!(asked(p, Holds::Empty, vec![]).is_empty());
        }
    }
}
