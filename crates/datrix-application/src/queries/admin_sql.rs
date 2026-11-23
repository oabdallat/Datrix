//! Starter statements for the sidebar's Create and Tools submenus. Like [`super::generate_sql`] they
//! open in a new editor tab and are never run automatically, so the user reads before anything changes.
//!
//! `flavor` is the database family: `sqlite`, `postgres`, `mysql`, `sqlserver`, `oracle`, `clickhouse`,
//! `db2` (anything else gets generic ANSI text).

use datrix_core::Dialect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admin {
    // Create
    Table,
    View,
    Column,
    Index,
    ForeignKey,
    Trigger,
    Schema,
    Database,
    Sequence,
    User,
    Extension,
    // Tools
    Truncate,
    Drop,
    Analyze,
    Vacuum,
    Optimize,
    Check,
}

impl Admin {
    pub fn label(self) -> &'static str {
        match self {
            Admin::Table => "Table",
            Admin::View => "View",
            Admin::Column => "Column",
            Admin::Index => "Index",
            Admin::ForeignKey => "Foreign key",
            Admin::Trigger => "Trigger",
            Admin::Schema => "Schema",
            Admin::Database => "Database",
            Admin::Sequence => "Sequence",
            Admin::User => "User / role",
            Admin::Extension => "Extension",
            Admin::Truncate => "Truncate",
            Admin::Drop => "Drop table",
            Admin::Analyze => "Analyze (statistics)",
            Admin::Vacuum => "Vacuum",
            Admin::Optimize => "Optimize / rebuild",
            Admin::Check => "Check integrity",
        }
    }
}

/// Create entries on a connection.
pub fn create_on_connection(flavor: &str) -> Vec<Admin> {
    let mut v = vec![Admin::Table, Admin::View];
    match flavor {
        "sqlite" => v.push(Admin::Database), // ATTACH
        "postgres" => v.extend([Admin::Database, Admin::Schema, Admin::Sequence, Admin::User, Admin::Extension]),
        "mysql" | "clickhouse" => v.extend([Admin::Database, Admin::User]),
        "sqlserver" | "db2" => v.extend([Admin::Database, Admin::Schema, Admin::Sequence, Admin::User]),
        "oracle" => v.extend([Admin::Sequence, Admin::User]),
        _ => v.push(Admin::Schema),
    }
    v
}

/// Create entries on a table.
pub fn create_on_table(flavor: &str) -> Vec<Admin> {
    let mut v = vec![Admin::Column, Admin::Index];
    if !matches!(flavor, "sqlite" | "clickhouse") {
        v.push(Admin::ForeignKey);
    }
    if flavor != "clickhouse" {
        v.push(Admin::Trigger);
    }
    v
}

/// Maintenance entries on a table.
pub fn tools_on_table(flavor: &str) -> Vec<Admin> {
    let mut v = vec![Admin::Truncate, Admin::Drop];
    match flavor {
        "postgres" => v.extend([Admin::Analyze, Admin::Vacuum]),
        "sqlite" => v.extend([Admin::Analyze, Admin::Vacuum, Admin::Check]),
        "mysql" => v.extend([Admin::Analyze, Admin::Optimize, Admin::Check]),
        "sqlserver" => v.extend([Admin::Analyze, Admin::Optimize]),
        "oracle" | "db2" => v.push(Admin::Analyze),
        "clickhouse" => v.push(Admin::Optimize),
        _ => {}
    }
    v
}

/// The statement for `kind`. `table` is the table the menu was opened on (empty on a connection).
pub fn sql(kind: Admin, flavor: &str, d: Dialect, table: &str) -> String {
    let t = if table.is_empty() { "<table>".to_string() } else { d.quote_table(table) };
    let base = table.rsplit('.').next().unwrap_or(table);
    let base = if base.is_empty() { "table" } else { base };
    let id = |s: &str| d.quote_ident(s);
    match kind {
        Admin::Table => {
            let (key, text) = match flavor {
                "sqlite" => ("INTEGER PRIMARY KEY", "TEXT NOT NULL"),
                "postgres" | "db2" => ("BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY", "VARCHAR(255) NOT NULL"),
                "mysql" => ("BIGINT AUTO_INCREMENT PRIMARY KEY", "VARCHAR(255) NOT NULL"),
                "sqlserver" => ("BIGINT IDENTITY(1,1) PRIMARY KEY", "NVARCHAR(255) NOT NULL"),
                "oracle" => ("NUMBER GENERATED ALWAYS AS IDENTITY PRIMARY KEY", "VARCHAR2(255) NOT NULL"),
                "clickhouse" => ("UInt64", "String"),
                _ => ("INTEGER PRIMARY KEY", "VARCHAR(255) NOT NULL"),
            };
            let name = if table.is_empty() { id("new_table") } else { t };
            let tail = if flavor == "clickhouse" { "\nENGINE = MergeTree\nORDER BY id" } else { "" };
            let semi = if d == Dialect::Fetch { "" } else { ";" };
            format!("CREATE TABLE {name} (\n  {} {key},\n  {} {text}\n){tail}{semi}\n", id("id"), id("name"))
        }
        Admin::View => format!("CREATE VIEW {} AS\nSELECT *\nFROM {t};\n", id("new_view")),
        Admin::Column => match flavor {
            "sqlserver" => format!("ALTER TABLE {t}\nADD {} NVARCHAR(255) NULL;\n", id("new_column")),
            "oracle" => format!("ALTER TABLE {t}\nADD ({} VARCHAR2(255))\n", id("new_column")),
            _ => format!("ALTER TABLE {t}\nADD COLUMN {} VARCHAR(255);\n", id("new_column")),
        },
        Admin::Index => {
            let name = id(&format!("ix_{base}_column"));
            if flavor == "clickhouse" {
                format!("ALTER TABLE {t}\nADD INDEX {name} (<column>) TYPE minmax GRANULARITY 1;\n")
            } else {
                format!("CREATE INDEX {name}\nON {t} (<column>){}\n", if d == Dialect::Fetch { "" } else { ";" })
            }
        }
        Admin::ForeignKey => format!(
            "ALTER TABLE {t}\nADD CONSTRAINT {}\n  FOREIGN KEY (<column>) REFERENCES <other_table> (<column>){}\n",
            id(&format!("fk_{base}_other")),
            if d == Dialect::Fetch { "" } else { ";" }
        ),
        Admin::Trigger => {
            let n = id(&format!("trg_{base}"));
            match flavor {
                "postgres" => format!(
                    "CREATE OR REPLACE FUNCTION {fnn}() RETURNS trigger AS $$\nBEGIN\n  RETURN NEW;\nEND;\n$$ LANGUAGE plpgsql;\n\nCREATE TRIGGER {n}\nBEFORE INSERT OR UPDATE ON {t}\nFOR EACH ROW EXECUTE FUNCTION {fnn}();\n",
                    fnn = id(&format!("fn_trg_{base}"))
                ),
                "mysql" => format!("CREATE TRIGGER {n}\nBEFORE INSERT ON {t}\nFOR EACH ROW SET @last_insert_trigger = 1;\n"),
                "sqlserver" => format!("CREATE TRIGGER {n}\nON {t}\nAFTER INSERT, UPDATE\nAS\nBEGIN\n  SET NOCOUNT ON;\nEND;\n"),
                "oracle" => format!("CREATE OR REPLACE TRIGGER {n}\nBEFORE INSERT OR UPDATE ON {t}\nFOR EACH ROW\nBEGIN\n  NULL;\nEND;\n"),
                "db2" => format!("CREATE TRIGGER {n}\nAFTER INSERT ON {t}\nREFERENCING NEW AS n\nFOR EACH ROW\nBEGIN ATOMIC\n  VALUES 1;\nEND\n"),
                _ => format!("CREATE TRIGGER {n}\nAFTER INSERT ON {t}\nBEGIN\n  SELECT 1;\nEND;\n"),
            }
        }
        Admin::Schema => format!("CREATE SCHEMA {};\n", id("new_schema")),
        Admin::Database => match flavor {
            "sqlite" => "ATTACH DATABASE 'other.db' AS other;\n".into(),
            "postgres" => format!("CREATE DATABASE {}\n  ENCODING 'UTF8';\n", id("new_database")),
            _ => format!("CREATE DATABASE {};\n", id("new_database")),
        },
        Admin::Sequence => match flavor {
            "sqlserver" => format!("CREATE SEQUENCE {}\n  AS BIGINT START WITH 1 INCREMENT BY 1;\n", id("new_sequence")),
            _ => format!("CREATE SEQUENCE {}\n  START WITH 1 INCREMENT BY 1;\n", id("new_sequence")),
        },
        Admin::User => match flavor {
            "postgres" => "CREATE ROLE new_role LOGIN PASSWORD '<password>';\n".into(),
            "mysql" => "CREATE USER 'new_user'@'%' IDENTIFIED BY '<password>';\n".into(),
            "sqlserver" => "CREATE LOGIN new_login WITH PASSWORD = '<password>';\n".into(),
            "oracle" => "CREATE USER new_user IDENTIFIED BY \"<password>\"\n".into(),
            "clickhouse" => "CREATE USER new_user IDENTIFIED BY '<password>';\n".into(),
            _ => "-- creating users is done outside SQL for this database\n".into(),
        },
        Admin::Extension => "CREATE EXTENSION IF NOT EXISTS <extension>;\n".into(),
        Admin::Truncate => match flavor {
            "sqlite" => format!("-- SQLite has no TRUNCATE: this deletes every row\nDELETE FROM {t};\n"),
            "postgres" => format!("TRUNCATE TABLE {t}\n  RESTART IDENTITY;\n"),
            "oracle" => format!("TRUNCATE TABLE {t}\n"),
            _ => format!("TRUNCATE TABLE {t};\n"),
        },
        Admin::Drop => format!("DROP TABLE {t}{}\n", if d == Dialect::Fetch { "" } else { ";" }),
        Admin::Analyze => match flavor {
            "mysql" => format!("ANALYZE TABLE {t};\n"),
            "sqlserver" => format!("UPDATE STATISTICS {t};\n"),
            "oracle" => format!("ANALYZE TABLE {t} COMPUTE STATISTICS\n"),
            "db2" => format!("CALL SYSPROC.ADMIN_CMD('RUNSTATS ON TABLE {}')\n", table.replace('\'', "''")),
            _ => format!("ANALYZE {t};\n"),
        },
        Admin::Vacuum => match flavor {
            "sqlite" => "VACUUM;\n".into(),
            _ => format!("VACUUM (ANALYZE) {t};\n"),
        },
        Admin::Optimize => match flavor {
            "sqlserver" => format!("ALTER INDEX ALL ON {t} REBUILD;\n"),
            "clickhouse" => format!("OPTIMIZE TABLE {t} FINAL;\n"),
            _ => format!("OPTIMIZE TABLE {t};\n"),
        },
        Admin::Check => match flavor {
            "sqlite" => "PRAGMA integrity_check;\n".into(),
            _ => format!("CHECK TABLE {t};\n"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statements_are_dialect_specific_and_never_empty() {
        for f in ["sqlite", "postgres", "mysql", "sqlserver", "oracle", "clickhouse", "db2", "other"] {
            let d = match f {
                "mysql" | "clickhouse" => Dialect::MySql,
                "sqlserver" => Dialect::SqlServer,
                "oracle" | "db2" => Dialect::Fetch,
                _ => Dialect::Ansi,
            };
            for k in create_on_connection(f) {
                assert!(sql(k, f, d, "").len() > 5, "{f} {k:?}");
            }
            for k in create_on_table(f).into_iter().chain(tools_on_table(f)) {
                assert!(!sql(k, f, d, "s.t").is_empty(), "{f} {k:?}");
            }
        }
    }

    #[test]
    fn examples() {
        assert_eq!(sql(Admin::Truncate, "postgres", Dialect::Ansi, "s.t"), "TRUNCATE TABLE \"s\".\"t\"\n  RESTART IDENTITY;\n");
        assert_eq!(sql(Admin::Optimize, "mysql", Dialect::MySql, "t"), "OPTIMIZE TABLE `t`;\n");
        assert!(sql(Admin::Column, "sqlserver", Dialect::SqlServer, "dbo.t").contains("ADD \"new_column\""));
        assert!(!create_on_table("sqlite").contains(&Admin::ForeignKey));
    }
}
