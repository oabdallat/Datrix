//! The words SQL autocomplete offers besides the schema's own names: keywords, types and functions per dialect.

use datrix_core::Dialect::{self, *};

/// Names that need quoting to be used as an identifier in most databases. [`reserved`] adds each one's own.
pub const RESERVED: &[&str] = &[
    "ALL", "ALTER", "ANALYZE", "AND", "ANY", "AS", "ASC", "BETWEEN", "BY", "CASE", "CAST", "CHECK", "COLLATE", "COLUMN", "CONSTRAINT", "CREATE", "CROSS", "CURRENT_DATE",
    "CURRENT_TIME", "CURRENT_TIMESTAMP", "CURRENT_USER", "DEFAULT", "DELETE", "DESC", "DISTINCT", "DROP", "ELSE", "END", "EXCEPT", "EXISTS", "FALSE", "FETCH", "FOR",
    "FOREIGN", "FROM", "FULL", "GRANT", "GROUP", "HAVING", "IN", "INDEX", "INNER", "INSERT", "INTERSECT", "INTO", "IS", "JOIN", "KEY", "KEYS", "LEFT", "LIKE", "LIMIT", "NATURAL",
    "NOT", "NULL", "OFFSET", "ON", "OR", "ORDER", "OUTER", "PRIMARY", "RANK", "REFERENCES", "RETURNING", "RIGHT", "SELECT", "SESSION_USER", "SET", "TABLE", "THEN", "TO",
    "TRIGGER", "TRUE", "UNION", "UNIQUE", "UPDATE", "USER", "USING", "VALUES", "VIEW", "WHEN", "WHERE", "WITH",
];

/// `name` has to be quoted in this database.
pub fn reserved(d: Dialect, name: &str) -> bool {
    let own = match d {
        Postgres => "ANALYSE ARRAY ASYMMETRIC AUTHORIZATION BINARY CONCURRENTLY CURRENT_CATALOG CURRENT_ROLE CURRENT_SCHEMA DEFERRABLE DO FREEZE ILIKE INITIALLY ISNULL LATERAL LEADING LOCALTIME \
            LOCALTIMESTAMP NOTNULL ONLY OVERLAPS PLACING SIMILAR SOME SYMMETRIC SYSTEM_USER TABLESAMPLE TRAILING VARIADIC VERBOSE WINDOW",
        DuckDb => "ANALYSE ANTI ARRAY ASOF ASYMMETRIC AT AUTHORIZATION BINARY BOTH COLLATION COLUMNS CONCURRENTLY DEFERRABLE DESCRIBE DO FREEZE GENERATED GLOB ILIKE INITIALLY ISNULL LAMBDA LATERAL LEADING MAP NOTNULL ONLY \
            OVERLAPS PIVOT PIVOT_LONGER PIVOT_WIDER PLACING POSITIONAL QUALIFY SEMI SHOW SIMILAR SOME STRUCT SUMMARIZE SYMMETRIC TABLESAMPLE TRAILING TRY_CAST TUPLE UNPACK UNPIVOT VARIADIC VERBOSE WINDOW",
        MySql => "ACCESSIBLE ADD ASENSITIVE BEFORE BIGINT BINARY BLOB BOTH CALL CASCADE CHANGE CHAR CHARACTER CONDITION CONTINUE CONVERT CUBE CUME_DIST CURSOR DATABASE DATABASES DAY_HOUR \
            DAY_MICROSECOND DAY_MINUTE DAY_SECOND DEC DECIMAL DECLARE DELAYED DENSE_RANK DESCRIBE DETERMINISTIC DISTINCTROW DIV DOUBLE DUAL EACH ELSEIF EMPTY ENCLOSED ESCAPED EXIT EXPLAIN FIRST_VALUE \
            FLOAT FLOAT4 FLOAT8 FORCE FULLTEXT FUNCTION GENERATED GET GROUPING GROUPS HIGH_PRIORITY HOUR_MICROSECOND HOUR_MINUTE HOUR_SECOND IF IGNORE INFILE INOUT INSENSITIVE INT INT1 INT2 INT3 INT4 \
            INT8 INTEGER INTERVAL IO_AFTER_GTIDS IO_BEFORE_GTIDS ITERATE JSON_TABLE KILL LAG LAST_VALUE LATERAL LEAD LEADING LEAVE LINEAR LINES LOAD LOCALTIME LOCALTIMESTAMP LOCK LONG LONGBLOB LONGTEXT \
            LOOP LOW_PRIORITY MANUAL MASTER_BIND MASTER_SSL_VERIFY_SERVER_CERT MATCH MAXVALUE MEDIUMBLOB MEDIUMINT MEDIUMTEXT MIDDLEINT MINUTE_MICROSECOND MINUTE_SECOND MOD MODIFIES \
            NO_WRITE_TO_BINLOG NTH_VALUE NTILE NUMERIC OF OPTIMIZE OPTIMIZER_COSTS OPTION OPTIONALLY OUT OUTFILE OVER PARALLEL PARTITION PERCENT_RANK PRECISION PROCEDURE PURGE QUALIFY RANGE READ READS \
            READ_WRITE REAL RECURSIVE REGEXP RELEASE RENAME REPEAT REPLACE REQUIRE RESIGNAL RESTRICT RETURN REVOKE RLIKE ROW ROWS ROW_NUMBER SCHEMA SCHEMAS SECOND_MICROSECOND SENSITIVE SEPARATOR SHOW \
            SIGNAL SMALLINT SPATIAL SPECIFIC SQL SQLEXCEPTION SQLSTATE SQLWARNING SQL_BIG_RESULT SQL_CALC_FOUND_ROWS SQL_SMALL_RESULT SSL STARTING STORED STRAIGHT_JOIN SYSTEM TABLESAMPLE TERMINATED \
            TINYBLOB TINYINT TINYTEXT TRAILING UNDO UNLOCK UNSIGNED USAGE USE UTC_DATE UTC_TIME UTC_TIMESTAMP VARBINARY VARCHAR VARCHARACTER VARYING VIRTUAL WHILE WINDOW WRITE XOR YEAR_MONTH ZEROFILL",
        SqlServer => "ADD AUTHORIZATION BACKUP BEGIN BREAK BROWSE BULK CASCADE CHECKPOINT CLOSE CLUSTERED COALESCE COMMIT COMPUTE CONTAINS CONTAINSTABLE CONTINUE CONVERT CURRENT CURSOR DATABASE DBCC \
            DEALLOCATE DECLARE DENY DISK DISTRIBUTED DOUBLE DUMP ERRLVL ESCAPE EXEC EXECUTE EXIT EXTERNAL FILE FILLFACTOR FREETEXT FREETEXTTABLE FUNCTION GOTO HOLDLOCK IDENTITY IDENTITY_INSERT \
            IDENTITYCOL IF KILL LINENO LOAD MERGE NATIONAL NOCHECK NONCLUSTERED NULLIF OF OFF OFFSETS OPEN OPENDATASOURCE OPENQUERY OPENROWSET OPENXML OPTION OVER PERCENT PIVOT PLAN PRECISION PRINT \
            PROC PROCEDURE PUBLIC RAISERROR READ READTEXT RECONFIGURE REPLICATION RESTORE RESTRICT RETURN REVERT REVOKE ROLLBACK ROWCOUNT ROWGUIDCOL RULE SAVE SCHEMA SECURITYAUDIT SETUSER SHUTDOWN \
            SOME STATISTICS SYSTEM_USER TABLESAMPLE TEXTSIZE TOP TRAN TRANSACTION TRUNCATE TRY_CONVERT TSEQUAL UNPIVOT UPDATETEXT USE VARYING WAITFOR WHILE WITHIN WRITETEXT",
        Fetch => "ACCESS ADD AUDIT CHAR CLUSTER COMMENT COMPRESS CONNECT CURRENT DATE DECIMAL EXCLUSIVE FILE FLOAT IDENTIFIED IMMEDIATE INCREMENT INITIAL INTEGER LEVEL LOCK LONG MAXEXTENTS MINUS \
            MLSLABEL MODE MODIFY NOAUDIT NOCOMPRESS NOWAIT NUMBER OF OFFLINE ONLINE OPTION PCTFREE PRIOR PUBLIC RAW RENAME RESOURCE REVOKE ROW ROWID ROWNUM ROWS SESSION SHARE SIZE SMALLINT START \
            SUCCESSFUL SYNONYM SYSDATE UID VALIDATE VARCHAR VARCHAR2 WHENEVER",
        ClickHouse => "ARRAY FINAL FORMAT GLOBAL INTERVAL PREWHERE QUALIFY SAMPLE SETTINGS WINDOW",
        Ansi => "ADD AUTOINCREMENT COMMIT DEFERRABLE ESCAPE IF ISNULL NOTHING NOTNULL TRANSACTION",
    };
    RESERVED.iter().copied().chain(own.split_whitespace()).any(|w| w.eq_ignore_ascii_case(name))
}

/// `name` is a whole type by itself, listed or not: `varchar` of `varchar(255)`, `int` for `integer`.
pub fn is_type(d: Dialect, name: &str) -> bool {
    const SHORT: &[&str] = &["int", "int2", "int4", "int8", "char", "character", "nchar", "dec", "decimal", "numeric", "float", "real", "double", "bool", "bit", "datetime", "time", "timestamp", "binary", "varbinary"];
    types(d).iter().filter_map(|t| t.split(['(', '[', ' ']).next()).chain(SHORT.iter().copied()).any(|t| t.eq_ignore_ascii_case(name))
}

/// Words that never are a table alias: `FROM users WHERE` has no alias called `WHERE`.
pub const NOT_ALIAS: &[&str] = &[
    "WHERE", "JOIN", "LEFT", "RIGHT", "INNER", "FULL", "CROSS", "NATURAL", "OUTER", "ON", "USING", "GROUP", "ORDER", "HAVING", "LIMIT", "OFFSET", "FETCH", "UNION", "EXCEPT", "INTERSECT",
    "MINUS", "SET", "VALUES", "SELECT", "FROM", "RETURNING", "FOR", "WHEN", "WITH", "AS", "DEFAULT", "INTO", "WINDOW", "QUALIFY", "TABLESAMPLE", "ADD", "DROP", "ALTER", "RENAME", "MODIFY",
    "AND", "OR", "NOT", "CASCADE", "RESTRICT", "STRAIGHT_JOIN", "APPLY", "FINAL", "PREWHERE", "SETTINGS", "UPDATE", "DELETE", "INSERT", "TO", "IS", "EXECUTE", "START", "CONNECT",
];

/// What can follow a keyword no matter where it stands.
pub const FOLLOW: &[(&str, &[&str])] = &[
    ("GROUP", &["BY"]),
    ("ORDER", &["BY"]),
    ("PARTITION", &["BY"]),
    ("INSERT", &["INTO"]),
    ("DELETE", &["FROM"]),
    ("MERGE", &["INTO"]),
    ("IS", &["NULL", "NOT NULL", "TRUE", "FALSE", "DISTINCT FROM", "NOT DISTINCT FROM"]),
    ("LEFT", &["JOIN", "OUTER JOIN"]),
    ("RIGHT", &["JOIN", "OUTER JOIN"]),
    ("FULL", &["JOIN", "OUTER JOIN"]),
    ("INNER", &["JOIN"]),
    ("CROSS", &["JOIN"]),
    ("NATURAL", &["JOIN", "LEFT JOIN"]),
    ("OUTER", &["JOIN"]),
    ("UNION", &["ALL", "SELECT"]),
    ("EXCEPT", &["SELECT", "ALL"]),
    ("INTERSECT", &["SELECT", "ALL"]),
    ("MINUS", &["SELECT"]),
    ("NULLS", &["FIRST", "LAST"]),
    ("PRIMARY", &["KEY"]),
    ("FOREIGN", &["KEY"]),
    ("TRUNCATE", &["TABLE"]),
    ("FOR", &["UPDATE", "SHARE"]),
    ("CONFLICT", &["DO NOTHING", "DO UPDATE SET"]),
    ("DO", &["NOTHING", "UPDATE SET"]),
];

pub const START: &[&str] = &[
    "SELECT", "INSERT INTO", "UPDATE", "DELETE FROM", "WITH", "CREATE TABLE", "CREATE INDEX", "CREATE VIEW", "CREATE", "ALTER TABLE", "ALTER", "DROP TABLE", "DROP VIEW", "DROP INDEX", "DROP",
    "TRUNCATE TABLE", "EXPLAIN", "BEGIN", "COMMIT", "ROLLBACK", "SAVEPOINT", "GRANT", "REVOKE", "SET", "VALUES", "MERGE INTO",
];
pub const CREATE: &[&str] = &[
    "TABLE", "VIEW", "INDEX", "UNIQUE INDEX", "OR REPLACE", "TEMPORARY TABLE", "SCHEMA", "DATABASE", "SEQUENCE", "FUNCTION", "PROCEDURE", "TRIGGER", "USER", "ROLE", "MATERIALIZED VIEW",
];
pub const DROP: &[&str] = &["TABLE", "VIEW", "INDEX", "SCHEMA", "DATABASE", "SEQUENCE", "FUNCTION", "PROCEDURE", "TRIGGER", "USER", "ROLE", "MATERIALIZED VIEW"];
pub const ALTER: &[&str] = &["TABLE", "VIEW", "INDEX", "SCHEMA", "DATABASE", "SEQUENCE", "USER", "ROLE", "FUNCTION", "PROCEDURE"];
pub const ALTER_TABLE: &[&str] = &[
    "ADD COLUMN", "DROP COLUMN", "ALTER COLUMN", "RENAME COLUMN", "RENAME TO", "ADD CONSTRAINT", "DROP CONSTRAINT", "ADD PRIMARY KEY (", "ADD FOREIGN KEY (", "ADD UNIQUE (", "MODIFY COLUMN",
];
/// After a column's type in CREATE TABLE / ALTER TABLE ADD.
pub const COLUMN_RULES: &[&str] = &["NOT NULL", "NULL", "PRIMARY KEY", "DEFAULT", "UNIQUE", "REFERENCES", "CHECK (", "GENERATED ALWAYS AS", "COLLATE"];
/// At the start of a CREATE TABLE entry that is not a column.
pub const TABLE_RULES: &[&str] = &["PRIMARY KEY (", "FOREIGN KEY (", "UNIQUE (", "CHECK (", "CONSTRAINT"];
pub const PRIVILEGES: &[&str] = &["SELECT", "INSERT", "UPDATE", "DELETE", "ALL PRIVILEGES", "EXECUTE", "USAGE", "ON", "TO", "FROM"];
pub const MYSQL_SHOW: &[&str] = &[
    "TABLES", "DATABASES", "COLUMNS FROM", "INDEX FROM", "CREATE TABLE", "CREATE VIEW", "FULL PROCESSLIST", "PROCESSLIST", "VARIABLES LIKE", "GLOBAL STATUS", "STATUS", "GRANTS", "ENGINES", "TABLE STATUS", "WARNINGS",
    "ERRORS",
];

/// Where an operand may stand.
pub const OPERAND: &[&str] = &["CASE", "NOT", "NULL", "EXISTS (", "TRUE", "FALSE", "CAST("];
/// Behind an operand in a condition.
pub const COMPARE: &[&str] = &["AND", "OR", "IN (", "LIKE", "BETWEEN", "IS NULL", "IS NOT NULL", "IS", "NOT", "NOT IN (", "NOT LIKE", "EXISTS"];
pub const CASE: &[&str] = &["WHEN", "THEN", "ELSE", "END"];
pub const JOINS: &[&str] = &["JOIN", "LEFT JOIN", "INNER JOIN", "RIGHT JOIN", "FULL JOIN", "CROSS JOIN"];

/// How this dialect cuts a result short.
pub fn limit(d: Dialect) -> &'static [&'static str] {
    match d {
        SqlServer => &["OFFSET 0 ROWS FETCH NEXT 100 ROWS ONLY"],
        Fetch => &["FETCH FIRST 100 ROWS ONLY", "OFFSET"],
        _ => &["LIMIT", "OFFSET"],
    }
}

/// Condition operators only some dialects have.
pub fn compare_extra(d: Dialect) -> &'static [&'static str] {
    match d {
        Postgres => &["ILIKE", "NOT ILIKE", "SIMILAR TO", "IS DISTINCT FROM"],
        DuckDb => &["ILIKE", "NOT ILIKE", "SIMILAR TO", "IS DISTINCT FROM", "GLOB"],
        MySql => &["REGEXP", "RLIKE"],
        ClickHouse => &["ILIKE"],
        Ansi => &["GLOB", "ILIKE"],
        _ => &[],
    }
}

/// Extra statement starts.
pub fn start_extra(d: Dialect) -> &'static [&'static str] {
    match d {
        Postgres => &["VACUUM", "ANALYZE", "REINDEX", "COPY", "SHOW", "CALL", "REFRESH MATERIALIZED VIEW"],
        DuckDb => &["FROM", "DESCRIBE", "SUMMARIZE", "SHOW", "PIVOT", "UNPIVOT", "COPY", "ATTACH", "DETACH", "USE", "INSTALL", "LOAD", "PRAGMA", "CALL", "VACUUM", "ANALYZE", "CHECKPOINT"],
        MySql => &["SHOW", "DESCRIBE", "USE", "CALL", "REPLACE INTO", "ANALYZE TABLE", "OPTIMIZE TABLE", "START TRANSACTION"],
        SqlServer => &["EXEC", "USE", "DECLARE", "BEGIN TRANSACTION"],
        Fetch => &["CALL"],
        ClickHouse => &["SHOW", "DESCRIBE", "USE", "OPTIMIZE TABLE", "SYSTEM"],
        Ansi => &["PRAGMA", "VACUUM", "ANALYZE", "REINDEX", "REPLACE INTO"],
    }
}

pub fn types(d: Dialect) -> &'static [&'static str] {
    match d {
        Postgres => &[
            "integer", "bigint", "smallint", "text", "varchar(255)", "boolean", "numeric(12,2)", "timestamptz", "timestamp", "date", "time", "interval", "uuid", "jsonb", "json", "serial", "bigserial",
            "double precision", "real", "bytea", "char(1)", "inet", "int[]", "text[]",
        ],
        DuckDb => &[
            "INTEGER", "BIGINT", "SMALLINT", "TINYINT", "HUGEINT", "UBIGINT", "VARCHAR", "BOOLEAN", "DOUBLE", "FLOAT", "DECIMAL(12,2)", "DATE", "TIME", "TIMESTAMP", "TIMESTAMPTZ", "INTERVAL", "UUID", "BLOB", "JSON",
            "INTEGER[]", "VARCHAR[]", "STRUCT(", "MAP(", "UNION(",
        ],
        MySql => &[
            "INT", "BIGINT", "SMALLINT", "TINYINT", "VARCHAR(255)", "TEXT", "LONGTEXT", "DECIMAL(12,2)", "DATETIME", "TIMESTAMP", "DATE", "TIME", "BOOLEAN", "JSON", "DOUBLE", "FLOAT", "CHAR(1)", "BLOB",
            "ENUM(", "UNSIGNED", "SIGNED",
        ],
        SqlServer => &[
            "INT", "BIGINT", "SMALLINT", "TINYINT", "BIT", "NVARCHAR(255)", "NVARCHAR(MAX)", "VARCHAR(255)", "DECIMAL(12,2)", "DATETIME2", "DATE", "TIME", "DATETIMEOFFSET", "UNIQUEIDENTIFIER", "FLOAT", "MONEY",
            "VARBINARY(MAX)", "CHAR(1)", "XML",
        ],
        Fetch => &["NUMBER", "NUMBER(12,2)", "INTEGER", "BIGINT", "DECIMAL(12,2)", "VARCHAR2(255)", "VARCHAR(255)", "NVARCHAR2(255)", "CHAR(1)", "DATE", "TIMESTAMP", "TIMESTAMP WITH TIME ZONE", "CLOB", "BLOB", "RAW(16)"],
        ClickHouse => &[
            "UInt64", "UInt32", "UInt8", "Int64", "Int32", "Float64", "String", "DateTime", "DateTime64(3)", "Date", "Decimal(12, 2)", "Nullable(", "LowCardinality(String)", "Array(", "UUID", "Bool", "FixedString(16)",
        ],
        Ansi => &["INTEGER", "TEXT", "REAL", "NUMERIC", "BLOB", "VARCHAR(255)", "BIGINT", "DECIMAL(12,2)", "BOOLEAN", "DATE", "TIMESTAMP"],
    }
}

/// (name, arguments, what it does). `-` arguments: written without parentheses.
pub type Func = (&'static str, &'static str, &'static str);

const COMMON: &[Func] = &[
    ("COUNT", "* | expr", "number of rows, or of non-NULL values"),
    ("SUM", "expr", "total"),
    ("AVG", "expr", "average"),
    ("MIN", "expr", "smallest value"),
    ("MAX", "expr", "largest value"),
    ("COALESCE", "a, b, ...", "first value that is not NULL"),
    ("NULLIF", "a, b", "NULL when both are equal, else a"),
    ("UPPER", "text", "to upper case"),
    ("LOWER", "text", "to lower case"),
    ("TRIM", "text", "without surrounding spaces"),
    ("REPLACE", "text, from, to", "replaces every match"),
    ("ABS", "n", "absolute value"),
    ("ROUND", "n, digits", "rounded number"),
    ("ROW_NUMBER", "", "row number; needs OVER (...)"),
    ("RANK", "", "rank with gaps; needs OVER (...)"),
    ("DENSE_RANK", "", "rank without gaps; needs OVER (...)"),
    ("LAG", "expr, n", "value n rows before; needs OVER (...)"),
    ("LEAD", "expr, n", "value n rows after; needs OVER (...)"),
    ("FIRST_VALUE", "expr", "first value of the window; needs OVER (...)"),
    ("LAST_VALUE", "expr", "last value of the window; needs OVER (...)"),
    ("NTILE", "n", "splits rows into n buckets; needs OVER (...)"),
];

const CURRENT: &[Func] = &[("CURRENT_DATE", "-", "today"), ("CURRENT_TIMESTAMP", "-", "date and time now")];

const POSTGRES: &[Func] = &[
    ("NOW", "", "date and time now"),
    ("DATE_TRUNC", "'month', ts", "cut to the hour, day, month..."),
    ("DATE_PART", "'year', ts", "one part of a date"),
    ("EXTRACT", "year FROM ts", "one part of a date"),
    ("AGE", "ts, ts", "time between two dates"),
    ("TO_CHAR", "value, 'YYYY-MM-DD'", "formats a date or number"),
    ("TO_DATE", "text, 'YYYY-MM-DD'", "text to date"),
    ("TO_TIMESTAMP", "text, format", "text to timestamp"),
    ("STRING_AGG", "expr, ', '", "joins the group's values"),
    ("ARRAY_AGG", "expr", "group's values as an array"),
    ("JSON_AGG", "expr", "group's values as JSON"),
    ("JSONB_AGG", "expr", "group's values as JSONB"),
    ("JSONB_BUILD_OBJECT", "key, value, ...", "builds a JSON object"),
    ("CONCAT", "a, b, ...", "joins text, ignoring NULL"),
    ("CONCAT_WS", "separator, a, b, ...", "joins text with a separator"),
    ("SUBSTRING", "text FROM start FOR n", "part of a text"),
    ("SPLIT_PART", "text, separator, n", "n-th piece of a text"),
    ("REGEXP_REPLACE", "text, pattern, to, 'g'", "replaces by pattern"),
    ("REGEXP_MATCHES", "text, pattern, 'g'", "matches of a pattern"),
    ("LENGTH", "text", "number of characters"),
    ("LEFT", "text, n", "first n characters"),
    ("RIGHT", "text, n", "last n characters"),
    ("CEIL", "n", "rounded up"),
    ("FLOOR", "n", "rounded down"),
    ("GREATEST", "a, b, ...", "largest of the values"),
    ("LEAST", "a, b, ...", "smallest of the values"),
    ("GENERATE_SERIES", "from, to, step", "one row per step"),
    ("UNNEST", "array", "one row per element"),
    ("RANDOM", "", "random number from 0 to 1"),
    ("GEN_RANDOM_UUID", "", "new random UUID"),
    ("PG_SIZE_PRETTY", "bytes", "readable size"),
    ("PG_TOTAL_RELATION_SIZE", "'table'", "table size with its indexes, bytes"),
    ("PG_RELATION_SIZE", "'table'", "table size, bytes"),
    ("PG_DATABASE_SIZE", "'database'", "database size, bytes"),
    ("PG_CANCEL_BACKEND", "pid", "cancels a session's query"),
    ("PG_TERMINATE_BACKEND", "pid", "ends a session"),
    ("CURRENT_DATABASE", "", "name of this database"),
    ("VERSION", "", "server version"),
];

const DUCKDB: &[Func] = &[
    ("NOW", "", "date and time now"),
    ("DATE_TRUNC", "'month', ts", "cut to the hour, day, month..."),
    ("DATE_PART", "'year', ts", "one part of a date"),
    ("DATE_DIFF", "'day', from, to", "boundaries between two dates"),
    ("EXTRACT", "year FROM ts", "one part of a date"),
    ("STRFTIME", "ts, '%Y-%m-%d'", "formats a date"),
    ("STRPTIME", "text, '%Y-%m-%d'", "text to timestamp"),
    ("STRING_AGG", "expr, ', '", "joins the group's values"),
    ("LIST", "expr", "group's values as a list"),
    ("LIST_TRANSFORM", "list, lambda x: ...", "changes every element"),
    ("LIST_CONTAINS", "list, value", "whether a list has a value"),
    ("UNNEST", "list", "one row per element"),
    ("ANY_VALUE", "expr", "some value of the group"),
    ("ARG_MAX", "expr, by", "expr of the row with the largest value"),
    ("ARG_MIN", "expr, by", "expr of the row with the smallest value"),
    ("MEDIAN", "expr", "middle value"),
    ("QUANTILE_CONT", "expr, 0.95", "value below which that share lies"),
    ("APPROX_COUNT_DISTINCT", "expr", "fast estimate of distinct values"),
    ("COUNT_IF", "condition", "rows for which it is true"),
    ("CONCAT", "a, b, ...", "joins text, ignoring NULL"),
    ("CONCAT_WS", "separator, a, b, ...", "joins text with a separator"),
    ("SUBSTRING", "text, start, n", "part of a text"),
    ("SPLIT_PART", "text, separator, n", "n-th piece of a text"),
    ("REGEXP_MATCHES", "text, pattern", "whether a pattern is found"),
    ("REGEXP_EXTRACT", "text, pattern, group", "what a pattern finds"),
    ("REGEXP_REPLACE", "text, pattern, to, 'g'", "replaces by pattern"),
    ("LENGTH", "text", "number of characters"),
    ("CEIL", "n", "rounded up"),
    ("FLOOR", "n", "rounded down"),
    ("GREATEST", "a, b, ...", "largest of the values"),
    ("LEAST", "a, b, ...", "smallest of the values"),
    ("RANDOM", "", "random number from 0 to 1"),
    ("UUID", "", "new random UUID"),
    ("TYPEOF", "expr", "type of a value"),
    ("JSON_EXTRACT_STRING", "json, '$.path'", "text inside JSON"),
    ("TO_JSON", "value", "any value as JSON"),
    ("RANGE", "from, to, step", "one row per step, without the end"),
    ("GENERATE_SERIES", "from, to, step", "one row per step"),
    ("READ_CSV", "'file.csv'", "rows of a CSV file"),
    ("READ_PARQUET", "'file.parquet'", "rows of a Parquet file"),
    ("READ_JSON", "'file.json'", "rows of a JSON file"),
    ("NEXTVAL", "'sequence'", "next number of a sequence"),
    ("CURRENT_DATABASE", "", "name of this database"),
    ("VERSION", "", "version of DuckDB"),
];

const MYSQL: &[Func] = &[
    ("NOW", "", "date and time now"),
    ("CURDATE", "", "today"),
    ("DATE_FORMAT", "date, '%Y-%m-%d'", "formats a date"),
    ("STR_TO_DATE", "text, '%Y-%m-%d'", "text to date"),
    ("DATE_ADD", "date, INTERVAL 1 DAY", "moves a date forward"),
    ("DATE_SUB", "date, INTERVAL 1 DAY", "moves a date back"),
    ("DATEDIFF", "end, start", "days between two dates"),
    ("TIMESTAMPDIFF", "HOUR, start, end", "time between two dates"),
    ("YEAR", "date", "year of a date"),
    ("MONTH", "date", "month of a date"),
    ("DATE", "ts", "date without the time"),
    ("UNIX_TIMESTAMP", "date", "seconds since 1970"),
    ("FROM_UNIXTIME", "seconds", "seconds since 1970 to date"),
    ("GROUP_CONCAT", "expr SEPARATOR ', '", "joins the group's values"),
    ("CONCAT", "a, b, ...", "joins text (NULL if any is NULL)"),
    ("CONCAT_WS", "separator, a, b, ...", "joins text with a separator"),
    ("IFNULL", "a, b", "b when a is NULL"),
    ("IF", "condition, a, b", "a when true, else b"),
    ("SUBSTRING", "text, start, n", "part of a text"),
    ("SUBSTRING_INDEX", "text, separator, n", "text up to the n-th separator"),
    ("CHAR_LENGTH", "text", "number of characters"),
    ("LENGTH", "text", "number of bytes"),
    ("LEFT", "text, n", "first n characters"),
    ("RIGHT", "text, n", "last n characters"),
    ("CEIL", "n", "rounded up"),
    ("FLOOR", "n", "rounded down"),
    ("GREATEST", "a, b, ...", "largest of the values"),
    ("LEAST", "a, b, ...", "smallest of the values"),
    ("JSON_EXTRACT", "json, '$.path'", "value inside JSON"),
    ("JSON_UNQUOTE", "json", "JSON text without quotes"),
    ("RAND", "", "random number from 0 to 1"),
    ("UUID", "", "new UUID"),
    ("DATABASE", "", "name of this database"),
    ("LAST_INSERT_ID", "", "last AUTO_INCREMENT value"),
    ("VERSION", "", "server version"),
];

const SQL_SERVER: &[Func] = &[
    ("GETDATE", "", "date and time now"),
    ("SYSDATETIME", "", "date and time now, precise"),
    ("DATEADD", "day, n, date", "moves a date"),
    ("DATEDIFF", "day, start, end", "time between two dates"),
    ("DATEPART", "year, date", "one part of a date"),
    ("FORMAT", "value, 'yyyy-MM-dd'", "formats a date or number"),
    ("CONVERT", "type, value, style", "converts a value"),
    ("TRY_CAST", "value AS type", "CAST, but NULL on failure"),
    ("TRY_CONVERT", "type, value", "CONVERT, but NULL on failure"),
    ("ISNULL", "a, b", "b when a is NULL"),
    ("IIF", "condition, a, b", "a when true, else b"),
    ("STRING_AGG", "expr, ', '", "joins the group's values"),
    ("CONCAT", "a, b, ...", "joins text, ignoring NULL"),
    ("LEN", "text", "number of characters"),
    ("LEFT", "text, n", "first n characters"),
    ("RIGHT", "text, n", "last n characters"),
    ("SUBSTRING", "text, start, n", "part of a text"),
    ("CHARINDEX", "find, text", "position of a text"),
    ("STUFF", "text, start, n, new", "replaces part of a text"),
    ("CEILING", "n", "rounded up"),
    ("FLOOR", "n", "rounded down"),
    ("NEWID", "", "new random GUID"),
    ("SCOPE_IDENTITY", "", "last IDENTITY value"),
    ("OBJECT_ID", "'table'", "id of an object"),
    ("DB_NAME", "", "name of this database"),
];

const FETCH: &[Func] = &[
    ("NVL", "a, b", "b when a is NULL"),
    ("DECODE", "value, if, then, ..., else", "inline lookup"),
    ("TO_CHAR", "value, 'YYYY-MM-DD'", "formats a date or number"),
    ("TO_DATE", "text, 'YYYY-MM-DD'", "text to date"),
    ("TO_NUMBER", "text", "text to number"),
    ("TRUNC", "date | n", "cuts the time or the decimals"),
    ("ADD_MONTHS", "date, n", "moves a date by months"),
    ("MONTHS_BETWEEN", "date, date", "months between two dates"),
    ("LISTAGG", "expr, ', '", "joins the group's values"),
    ("SUBSTR", "text, start, n", "part of a text"),
    ("INSTR", "text, find", "position of a text"),
    ("LENGTH", "text", "number of characters"),
    ("CONCAT", "a, b", "joins two texts"),
    ("CEIL", "n", "rounded up"),
    ("FLOOR", "n", "rounded down"),
    ("GREATEST", "a, b, ...", "largest of the values"),
    ("LEAST", "a, b, ...", "smallest of the values"),
    ("SYSDATE", "-", "date and time now (Oracle)"),
];

const CLICKHOUSE: &[Func] = &[
    ("now", "", "date and time now"),
    ("today", "", "today"),
    ("toDate", "value", "to a date"),
    ("toDateTime", "value", "to a date and time"),
    ("toStartOfDay", "ts", "cut to the day"),
    ("toStartOfHour", "ts", "cut to the hour"),
    ("toStartOfMonth", "ts", "cut to the month"),
    ("toYYYYMM", "ts", "202512 style number"),
    ("formatDateTime", "ts, '%Y-%m-%d'", "formats a date"),
    ("dateDiff", "'day', start, end", "time between two dates"),
    ("uniq", "expr", "approximate number of distinct values"),
    ("uniqExact", "expr", "exact number of distinct values"),
    ("countIf", "condition", "rows that match"),
    ("sumIf", "expr, condition", "total of the rows that match"),
    ("groupArray", "expr", "group's values as an array"),
    ("argMax", "value, by", "value where `by` is largest"),
    ("argMin", "value, by", "value where `by` is smallest"),
    ("quantile", "expr", "median; quantile(0.95)(x) for others"),
    ("arrayJoin", "array", "one row per element"),
    ("if", "condition, a, b", "a when true, else b"),
    ("toString", "value", "to text"),
    ("formatReadableSize", "bytes", "readable size"),
];

const ANSI: &[Func] = &[
    ("DATE", "value, '+1 day'", "a date, optionally moved"),
    ("DATETIME", "value, '+1 day'", "date and time, optionally moved"),
    ("STRFTIME", "'%Y-%m-%d', value", "formats a date"),
    ("JULIANDAY", "value", "day number, for date differences"),
    ("GROUP_CONCAT", "expr, ', '", "joins the group's values"),
    ("IFNULL", "a, b", "b when a is NULL"),
    ("IIF", "condition, a, b", "a when true, else b"),
    ("SUBSTR", "text, start, n", "part of a text"),
    ("INSTR", "text, find", "position of a text"),
    ("LENGTH", "text", "number of characters"),
    ("CONCAT", "a, b, ...", "joins text"),
    ("PRINTF", "format, ...", "formats values"),
    ("JSON_EXTRACT", "json, '$.path'", "value inside JSON"),
    ("TOTAL", "expr", "sum as a decimal, 0 when empty"),
    ("RANDOM", "", "random integer"),
    ("TYPEOF", "expr", "storage type of a value"),
    ("LAST_INSERT_ROWID", "", "last inserted rowid"),
    ("CHANGES", "", "rows changed by the last write"),
];

pub fn functions(d: Dialect) -> impl Iterator<Item = &'static Func> {
    let own = match d {
        Postgres => POSTGRES,
        DuckDb => DUCKDB,
        MySql => MYSQL,
        SqlServer => SQL_SERVER,
        Fetch => FETCH,
        ClickHouse => CLICKHOUSE,
        Ansi => ANSI,
    };
    // SQL Server has no CURRENT_DATE.
    COMMON.iter().chain(own).chain(CURRENT.iter().filter(move |f| d != SqlServer || f.0 != "CURRENT_DATE"))
}
