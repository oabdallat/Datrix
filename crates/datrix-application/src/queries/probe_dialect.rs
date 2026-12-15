//! Which database answers behind a generic (ODBC / custom JDBC) connection.

use datrix_core::{Connection, Dialect, Value};

/// Asks the server what it is, so quoting matches the real database: a MySQL behind ODBC needs backslash escaping,
/// SQL Server needs `N''`. None = unknown (ANSI).
pub fn execute(c: &mut dyn Connection) -> Option<Dialect> {
    // A stock MySQL answers VERSION() with just "8.0.36", so the last probe asks for the server's comment
    // ("MySQL Community Server - GPL", "mariadb.org binary distribution"), which names the product.
    for q in ["SELECT VERSION()", "SELECT @@VERSION", "SELECT @@version_comment"] {
        if let Ok(rs) = c.execute(q, 1)
            && let Some(Value::Text(t)) = rs.rows.first().and_then(|r| r.first())
            && let Some(d) = Dialect::from_server(t)
        {
            return Some(d);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use datrix_core::{ColumnInfo, Error, Result, ResultSet, TableInfo, TableRef};

    /// Answers the listed queries and refuses every other one.
    struct Server(&'static [(&'static str, &'static str)]);
    impl Connection for Server {
        fn execute(&mut self, sql: &str, _: usize) -> Result<ResultSet> {
            let (_, v) = self.0.iter().find(|(q, _)| *q == sql).ok_or_else(|| Error::Query("syntax error".into()))?;
            Ok(ResultSet { rows: vec![vec![Value::Text(v.to_string())]], ..Default::default() })
        }
        fn tables(&mut self) -> Result<Vec<TableInfo>> {
            Ok(vec![])
        }
        fn columns(&mut self, _: &TableRef) -> Result<Vec<ColumnInfo>> {
            Ok(vec![])
        }
    }

    #[test]
    fn asks_until_an_answer_names_the_product() {
        assert_eq!(execute(&mut Server(&[("SELECT VERSION()", "PostgreSQL 19.1 on x86_64")])), Some(Dialect::Postgres));
        assert_eq!(execute(&mut Server(&[("SELECT @@VERSION", "Microsoft SQL Server 2025")])), Some(Dialect::SqlServer));
        assert_eq!(execute(&mut Server(&[("SELECT VERSION()", "8.0.36"), ("SELECT @@version_comment", "MySQL Community Server - GPL")])), Some(Dialect::MySql));
        assert_eq!(execute(&mut Server(&[])), None);
    }
}
