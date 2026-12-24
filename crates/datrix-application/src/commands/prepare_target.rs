//! Makes the database a restore writes into ready: creates a missing one, empties one that is to be replaced.

use crate::Result;
use crate::queries::backup_target::{Holds, Product, command};
use datrix_core::{Connection, Dialect, Value};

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
    fn an_empty_database_is_left_alone() {
        for p in [Product::Postgres, Product::MySql, Product::Mongo] {
            assert!(asked(p, Holds::Empty, vec![]).is_empty());
        }
    }
}
