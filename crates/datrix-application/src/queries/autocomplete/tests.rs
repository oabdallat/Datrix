use super::candidates::quoted;
use super::*;
use datrix_core::{ColumnInfo, DbObject, Dialect, ForeignKey, TableInfo, TableRef};
use std::collections::BTreeMap;

struct Db {
    tables: Vec<TableInfo>,
    columns: BTreeMap<TableRef, Vec<ColumnInfo>>,
    fks: Vec<ForeignKey>,
    objects: Vec<DbObject>,
    dialect: Dialect,
}

fn db(dialect: Dialect) -> Db {
    let mut d = Db { tables: vec![], columns: BTreeMap::new(), fks: vec![], objects: vec![], dialect };
    for (t, cols) in [
        ("users", "id name email Created order"),
        ("orders", "id user_id total created_at"),
        ("order_items", "order_id product_id qty"),
        ("products", "id name price"),
        ("sales.invoices", "id order_id amount"),
        ("pg_catalog.pg_stat_activity", "pid query"),
    ] {
        d.tables.push(TableInfo { name: t.into(), is_view: false });
        let cols = cols.split(' ').map(|c| ColumnInfo { name: c.into(), data_type: "int".into(), nullable: true, primary_key: c == "id" }).collect();
        d.columns.insert(t.into(), cols);
    }
    d.tables.push(TableInfo { name: "active_users".into(), is_view: true });
    let fk = |t: &str, c: &str, r: &str| ForeignKey { table: t.into(), columns: vec![c.into()], ref_table: r.into(), ref_columns: vec!["id".into()] };
    d.fks = vec![fk("orders", "user_id", "users"), fk("order_items", "order_id", "orders"), fk("order_items", "product_id", "products")];
    d.objects = vec![
        DbObject::new("schema", "", "sales", "", ""),
        DbObject::new("function", "", "user_total(integer)", "", ""),
        DbObject::new("procedure", "", "close_month", "", ""),
        DbObject::new("index", "", "idx_orders_user", "", ""),
    ];
    d
}

/// Completion at the `|` in `sql`.
fn at(db: &Db, sql: &str) -> Completion {
    let cursor = sql.find('|').expect("a cursor");
    let tables = db.tables.iter().map(|t| (t, t.name.schema.as_deref() == Some("pg_catalog"))).collect();
    let s = Schema { dialect: db.dialect, tables, columns: &db.columns, fks: &db.fks, objects: &db.objects };
    complete(&sql.replacen('|', "", 1), cursor, &s)
}

fn inserts(sql: &str) -> Vec<String> {
    at(&db(Dialect::Postgres), sql).items.into_iter().map(|i| i.insert).collect()
}

fn top(sql: &str) -> String {
    inserts(sql).into_iter().next().unwrap_or_default()
}

#[track_caller]
fn has(sql: &str, want: &[&str]) {
    let got = inserts(sql);
    for w in want {
        assert!(got.iter().any(|g| g == w), "{sql}\n  wants {w}\n  got {got:?}");
    }
}

#[track_caller]
fn hasnt(sql: &str, no: &[&str]) {
    let got = inserts(sql);
    for w in no {
        assert!(!got.iter().any(|g| g == w), "{sql}\n  must not offer {w}\n  got {got:?}");
    }
}

#[test]
fn statements_start_with_verbs_in_the_users_case() {
    assert_eq!(top("s|"), "select");
    assert_eq!(top("SEL|"), "SELECT");
    assert_eq!(top("select 1; upd|"), "update");
    has("cre|", &["create table", "create index", "create view"]);
    has("SELECT * FROM users WHERE id = 1\n\nDEL|", &["DELETE FROM"]);
    hasnt("sel|", &["users", "id"]);
}

#[test]
fn tables_after_from_join_into_update() {
    for q in ["select * from |", "select * from us|", "insert into |", "update us|", "delete from |", "truncate table |", "drop table |", "select * from orders, us|", "alter table us|", "create index i on us|"] {
        has(q, &["users"]);
        assert!(at(&db(Dialect::Postgres), q).auto, "{q}");
    }
    assert_eq!(top("select * from us|"), "users");
    has("select * from inv|", &["sales.invoices"]);
    has("select * from sales.|", &["invoices"]);
    has("select * from public.us|", &["users"]);
    has("select * from pg_stat|", &["pg_catalog.pg_stat_activity"]);
    hasnt("select * from us|", &["user_id", "user_total("]);
    // Any part or the initials find a table, after the ones that start that way.
    assert_eq!(top("select * from oi|"), "order_items");
    assert_eq!(top("select * from ord|"), "orders");
    has("select * from items|", &["order_items"]);
}

#[test]
fn columns_come_from_the_tables_in_use() {
    has("select | from users", &["id", "name", "email"]);
    hasnt("select | from users", &["total", "price"]);
    assert_eq!(top("select na| from users"), "name");
    assert_eq!(top("select u.em| from users u"), "email");
    assert_eq!(top("select u.em| from users as u"), "email");
    assert_eq!(top("select users.em| from users"), "email");
    has("select users.| ", &["email"]); // before FROM is written
    hasnt("select u.| from users u join orders o on true", &["total"]);
    for q in ["where |", "where id = 1 and |", "group by |", "order by |", "order by id, |", "where lower(|", "where id in (1) or (|"] {
        has(&format!("select * from users {q}na").replace("|na", "na|"), &["name"]);
    }
    has("select * from sales.invoices where am|", &["amount"]);
    has("update users set |", &["name", "email"]);
    has("update users set name = 'x', em|", &["email"]);
    has("delete from users where em|", &["email"]);
}

#[test]
fn a_column_of_two_tables_is_qualified() {
    has("select | from users u join orders o on o.user_id = u.id", &["u.id", "o.id", "total", "name"]);
    hasnt("select | from users u join orders o on o.user_id = u.id", &["id"]);
}

#[test]
fn names_are_quoted_only_where_needed() {
    has("select | from users", &["\"Created\"", "\"order\"", "name"]);
    assert_eq!(top("select \"Cre| from users"), "\"Created\"");
    let c = at(&db(Dialect::Postgres), "select * from users u where u.\"Cre|\" = 1");
    assert_eq!((c.items[0].insert.as_str(), c.end - c.start), ("\"Created\"", 5));
    let my = at(&db(Dialect::MySql), "select `na|` from users");
    assert_eq!(my.items[0].insert, "`name`");
    assert!(at(&db(Dialect::MySql), "select * from users where name = \"us|").items.is_empty(), "a string in MySQL");
    let ms = at(&db(Dialect::SqlServer), "select * from [us|]");
    assert_eq!((ms.items[0].insert.as_str(), ms.end - ms.start), ("[users]", 4));
    let names = |d| at(&db(d), "select cre| from users").items[0].insert.clone();
    assert_eq!((names(Dialect::SqlServer), names(Dialect::MySql)), ("Created".into(), "Created".into()));
    assert_eq!(quoted(Dialect::Fetch, "USERS"), "USERS");
    assert_eq!(quoted(Dialect::Fetch, "users"), "\"users\"");
}

#[test]
fn joins_come_from_the_foreign_keys() {
    has("select * from orders o join |", &["users u on u.id = o.user_id", "order_items oi on oi.order_id = o.id", "products"]);
    assert_eq!(top("SELECT * FROM orders JOIN us|"), "users ON users.id = orders.user_id");
    assert_eq!(top("select * from orders o join users u on |"), "u.id = o.user_id");
    has("select * from orders o join users u on u.|", &["id"]);
    assert_eq!(top("select * from orders o join us| on o.user_id = 1"), "users", "the condition is there already");
    assert!(at(&db(Dialect::Postgres), "select * from orders o join |").wants_fks);
    // No foreign key known: the names tell.
    let mut d = db(Dialect::Postgres);
    d.fks.clear();
    assert_eq!(at(&d, "select * from orders o join users u on |").items[0].insert, "u.id = o.user_id");
    has("select * from orders join order_items using (|", &[]);
}

#[test]
fn ctes_and_subqueries_have_columns() {
    let w = "with big as (select user_id, sum(total) as spent, count(*) n from orders group by 1) select ";
    has(&format!("{w}* from |"), &["big", "users"]);
    assert_eq!(inserts(&format!("{w}b.| from big b")), ["user_id", "spent", "n"]);
    has(&format!("{w}| from big"), &["spent"]);
    has("with r(a, b) as (select 1, 2) select | from r", &["a", "b"]);
    has("select | from (select id, name as label from users) x", &["id", "label"]);
    has("select x.| from (select * from products) x", &["price"]);
    has("with recursive t as (select id from users union all select t.id from t) select t.| from t", &["id"]);
    // Inside a subquery: its own tables and the outer ones.
    has("select * from users u where exists (select 1 from orders o where o.user_id = u.|)", &["id", "email"]);
    has("select * from users u where id in (select | from orders)", &["user_id", "email"]);
    hasnt("select | from users where id in (select user_id from orders)", &["total"]);
    // Each half of a UNION has its own tables.
    has("select id from users union all select | from products", &["price"]);
    hasnt("select id from users union all select | from products", &["email"]);
}

#[test]
fn insert_lists() {
    assert_eq!(top("insert into products |"), "(id, name, price) values (");
    assert_eq!(top("insert into products (|"), "id, name, price");
    has("insert into products (id, |", &["name", "price"]);
    hasnt("insert into products (id, |", &["id"]);
    has("insert into products (id) val|", &["values"]);
}

#[test]
fn keywords_that_fit() {
    assert_eq!(top("select * fr|"), "from");
    assert_eq!(top("select * from users wh|"), "where");
    assert_eq!(top("select * from users u le|"), "left join");
    assert_eq!(top("select * from users order |"), "by");
    assert_eq!(top("select * from users where id = 1 an|"), "and");
    assert_eq!(top("select * from users where name is |"), "null");
    assert_eq!(top("select * from users where id = 1 ord|"), "order by");
    assert_eq!(top("select * from users order by id de|"), "desc");
    assert_eq!(top("select * from users order by id li|"), "limit");
    assert_eq!(top("update users se|"), "set");
    assert_eq!(top("select case wh|"), "when");
    assert_eq!(top("select case when id = 1 th|"), "then");
    has("select * from users where name il|", &["ilike"]);
    assert!(!at(&db(Dialect::SqlServer), "select * from users where id = 1 li|").items.iter().any(|i| i.insert == "limit"));
}

#[test]
fn functions_and_types() {
    assert_eq!(top("select cou| from users"), "count(");
    assert_eq!(top("select cou|(*) from users"), "count", "the parenthesis is there");
    has("select now| ", &["now()"]);
    has("select user_t|", &["user_total("]);
    has("call |", &["close_month("]);
    has("select id::|", &["bigint", "text"]);
    has("select cast(id as te|", &["text"]);
    has("create table t (id in|", &["integer"]);
    has("create table t (id int not null, name |", &["text"]);
    has("create table t (id int pri|", &["primary key"]);
    has("create table t (user_id int references |", &["users"]);
    has("create table t (user_id int references users(|", &["id"]);
    has("alter table users |", &["add column", "drop column"]);
    has("alter table users drop column |", &["email"]);
    has("alter table users add column age |", &["integer"]);
    has("create index i on users (|", &["email"]);
    has("drop index |", &["idx_orders_user"]);
    has("drop view |", &["active_users"]);
}

#[test]
fn the_odd_corners_of_sql() {
    assert_eq!(top("select na|"), "name", "no FROM yet: columns seen so far");
    has("select distinct | from orders", &["total"]);
    has("select * from users where name is not distinct from em|", &["email"]);
    assert_eq!(top("select * from users where email is not |"), "null");
    assert_eq!(top("select * from users where id in (s|"), "select");
    hasnt("select * from users where id in (|", &["insert into", "create table"]);
    assert_eq!(top("select sum(total) over (|) from orders"), "partition by");
    has("select sum(total) over (partition by us|) from orders", &["user_id"]);
    assert_eq!(top("select sum(total) over (partition by user_id or|) from orders"), "order by");
    assert_eq!(top("select extract(year from cr|) from orders"), "created_at");
    // The query of an INSERT reads its own tables only.
    has("insert into orders (id) select | from users", &["id", "email"]);
    hasnt("insert into orders (id) select | from users", &["total", "orders.id"]);
    assert_eq!(top("insert into products (id) values (1) on |"), "conflict");
    has("insert into products (id) values (1) on conflict (|", &["id", "price"]);
    has("insert into products (id) values (1) on conflict (id) do update set price = excluded.|", &["price"]);
    assert_eq!(at(&db(Dialect::MySql), "insert into products values (1) on duplicate key update pr|").items[0].insert, "price");
    assert_eq!(inserts("create table t (a int, b text, primary key (|"), ["a", "b"]);
    has("alter table orders add foreign key (|", &["user_id"]);
    assert_eq!(top("explain |"), "select");
    assert_eq!(top("create |"), "table");
    assert_eq!(top("select * from users for |"), "update");
}

#[test]
fn stays_out_of_the_way() {
    for q in ["select 'us|", "-- us|", "/* us|", "select 1|", "select 12.|", "select :us|", "create table |", "select id as |", "select 'a'|", "select * from users limit |"] {
        assert!(inserts(q).is_empty(), "{q}: {:?}", inserts(q));
    }
    // Enter must not swallow an alias or a finished word.
    let pg = db(Dialect::Postgres);
    assert!(!at(&pg, "select * from orders o|").preselect);
    assert!(!at(&pg, "select sum(total) t|").preselect);
    assert!(at(&pg, "select * fr|").preselect && at(&pg, "select * from orders o wh|").preselect);
    assert!(!at(&pg, "select * from |").preselect, "nothing typed yet");
    assert_eq!(top("select id| from orders"), "id", "a finished name stays first");
    assert_eq!(top("select name| from users"), "", "nothing but what is typed");
    assert_eq!(top("select * from order|"), "orders");
    // Odd input is no reason to fail.
    for q in ["|", ")|", "(|", "select * from (|", "a.b.c.|", ".|", "with |", "with x as (|", "select é|", "$$|", "select ((((|", "from from |", "\"|", "insert into |(", "select * from a join b using (|", ",|", "::|", "union |"] {
        inserts(q);
    }
}

#[test]
fn the_statement_is_the_one_around_the_cursor() {
    has("select * from orders; select | from users; select * from products", &["email"]);
    hasnt("select * from orders; select | from users; select * from products", &["total", "price"]);
    has("select * from products\n\nselect | from users\n\nselect * from orders", &["email"]);
    hasnt("select * from products\n\nselect | from users\n\nselect * from orders", &["total", "price"]);
    has("create function f() returns int as $$ begin select | from users; end $$", &["email"]);
}

#[test]
fn enter_keeps_what_is_complete() {
    let top_of = |d, sql: &str| {
        let c = at(&db(d), sql);
        (c.preselect, c.items.first().map(|i| i.insert.clone()).unwrap_or_default())
    };
    for (d, t) in [(Dialect::Postgres, "json"), (Dialect::Postgres, "timestamp"), (Dialect::Postgres, "time"), (Dialect::Postgres, "int"), (Dialect::Postgres, "varchar"), (Dialect::MySql, "DATE"), (Dialect::SqlServer, "DATE")] {
        let (preselect, first) = top_of(d, &format!("create table t (id int, data {t}|"));
        assert!(!preselect || first.is_empty() || first == t, "{d:?} {t}: {first}");
    }
    assert_eq!(top_of(Dialect::Postgres, "create table t (a js|"), (true, "jsonb".into()));
    for q in ["select * from (select 1) o|", "select * from generate_series(1,10) g|", "select * from users u join (select 1) o|"] {
        assert!(!top_of(Dialect::Postgres, q).0, "{q}");
    }
    for q in ["select * from (select 1) o wh|", "insert into users (id) val|", "select * from users join orders using (id) wh|"] {
        assert!(top_of(Dialect::Postgres, q).0, "{q}");
    }
    let mut d = db(Dialect::Postgres);
    d.columns.get_mut(&"users".into()).unwrap()[0].name = "is_default".into();
    assert_eq!(at(&d, "update users set is_default = default|").items[0].insert, "default");
}

#[test]
fn an_empty_line_ends_a_statement_that_is_complete() {
    for first in ["insert into orders (id) values (1)", "select id from orders where id in (1)"] {
        has(&format!("{first}\n\nupdate users set |"), &["email"]);
        hasnt(&format!("{first}\n\nupdate users set |"), &["total"]);
    }
    assert_eq!(top("select id| from orders where id in (1)\n\nselect * from users"), "id");
    has("with o as (select total from orders)\n\nselect | from o", &["total"]);
    hasnt("insert into sales.invoices (id)\n\nselect | from users", &["amount"]);
}

#[test]
fn ctes_that_share_names_or_read_each_other_often() {
    has("with orders as (select * from orders where total > 5) select | from orders", &["total"]);
    assert_eq!(top("with orders as (select * from orders) select orders.to| from orders"), "total");
    has("with orders as (select | from orders) select 1", &["total"]);
    // The inner one of two with the same name wins.
    has("with a as (select 1 as x) select | from (with a as (select 2 as y) select * from a) s", &["y"]);
    let mut q = "with c0 as (select * from orders)".to_string();
    for i in 1..20 {
        let from: Vec<String> = (0..6).map(|j| format!("c{} t{j}", i - 1)).collect();
        q += &format!(", c{i} as (select * from {})", from.join(" cross join "));
    }
    let t = std::time::Instant::now();
    has(&format!("{q} select | from c19"), &["total"]);
    assert!(t.elapsed().as_secs() < 5, "every query is read once: {:?}", t.elapsed());
}

#[test]
fn mysql_accounts_keep_their_host() {
    let mut d = db(Dialect::MySql);
    d.objects = ["localhost", "%"].map(|h| DbObject::new("user", "", "app", h, "")).into();
    for q in ["drop user ap|", "grant select on orders to ap|"] {
        let got: Vec<_> = at(&d, q).items.into_iter().map(|i| i.insert).collect();
        assert!(got.contains(&"'app'@'localhost'".into()) && got.contains(&"'app'@'%'".into()) && !got.contains(&"app".into()), "{got:?}");
    }
}

#[test]
fn reserved_words_are_quoted_per_dialect() {
    for (d, w) in [(Dialect::MySql, "rows"), (Dialect::MySql, "condition"), (Dialect::Fetch, "LEVEL"), (Dialect::SqlServer, "percent"), (Dialect::Postgres, "window"), (Dialect::DuckDb, "pivot"), (Dialect::Ansi, "order")] {
        assert_ne!(quoted(d, w), w, "{d:?}");
    }
    for (d, w) in [(Dialect::Postgres, "rows"), (Dialect::Postgres, "date"), (Dialect::MySql, "status"), (Dialect::SqlServer, "name")] {
        assert_eq!(quoted(d, w), w, "{d:?}");
    }
}

#[test]
fn one_parenthesis_is_enough() {
    hasnt("select ca|(id as text) from users", &["cast("]);
    assert_eq!(top("create table t (name varc|(50))"), "varchar");
    assert_eq!(top("select * from users where id i|(1)"), "in");
}

#[test]
fn a_partial_index_has_a_condition() {
    assert_eq!(top("create index i on users (id) where em|"), "email");
    has("create index i on users using btree (id) where name is not null and |", &["email"]);
    has("create index i on users (id) where lower(|", &["email"]);
    hasnt("create index i on users (id) where a|", &["as", "after"]);
}

#[test]
fn asks_for_the_columns_it_lacks() {
    let mut d = db(Dialect::Postgres);
    d.columns.clear();
    assert_eq!(at(&d, "select | from users u join orders o on true").missing, ["orders".into(), "users".into()]);
    assert!(at(&d, "select * from nowhere where |").missing.is_empty());
}

#[test]
fn every_prefix_of_real_queries_is_safe() {
    let q = "WITH a AS (SELECT \"x y\", 'it''s' FROM users u LEFT JOIN orders o ON o.user_id = u.id -- c\n WHERE u.id IN (SELECT 1) /* é */ )\nUPDATE t SET a = $1, b = $$ body; $$ WHERE [x] = `y`; INSERT INTO sales.invoices (id) VALUES (1::int) ON CONFLICT (id) DO UPDATE SET id = excluded.id;";
    for d in [Dialect::Ansi, Dialect::Postgres, Dialect::DuckDb, Dialect::MySql, Dialect::SqlServer, Dialect::Fetch, Dialect::ClickHouse] {
        let db = db(d);
        for i in (0..=q.len()).filter(|i| q.is_char_boundary(*i)) {
            for text in [q, &q[..i]] {
                let tables = db.tables.iter().map(|t| (t, false)).collect();
                complete(text, i, &Schema { dialect: d, tables, columns: &db.columns, fks: &db.fks, objects: &db.objects });
            }
        }
    }
}

#[test]
fn a_dot_in_a_table_name_is_not_a_schema() {
    let mut d = db(Dialect::Postgres);
    d.tables.push(TableInfo { name: "qa.Odd.Name \"q\" ü".into(), is_view: false });
    d.objects.push(DbObject::new("schema", "", "qa", "", ""));
    let got = |sql: &str| at(&d, sql).items.into_iter().map(|i| i.insert).collect::<Vec<_>>();
    let name = "\"Odd.Name \"\"q\"\" ü\"";
    assert!(got("SELECT * FROM qa.|").iter().any(|i| i == name), "{:?}", got("SELECT * FROM qa.|"));
    assert!(got("SELECT * FROM odd|").iter().any(|i| *i == format!("qa.{name}")), "{:?}", got("SELECT * FROM odd|"));
    assert!(!got("SELECT * FROM |").iter().any(|i| i.contains("\"qa.Odd\"")));
}

#[test]
fn a_schema_called_public_is_named_on_duckdb() {
    for (d, want) in [(Dialect::DuckDb, "public.only_here"), (Dialect::Postgres, "only_here")] {
        let mut db = db(d);
        db.objects.push(DbObject::new("sequence", "public", "only_here", "", ""));
        let got: Vec<_> = at(&db, "DROP SEQUENCE only|").items.into_iter().map(|i| i.insert).collect();
        assert!(got.iter().any(|i| i == want), "{d:?}: {got:?}");
    }
}

#[test]
fn a_dotted_name_without_a_schema_is_one_name() {
    let mut d = db(Dialect::Postgres);
    let t = TableRef::new("", "v1.0_data");
    d.tables.push(TableInfo { name: t.clone(), is_view: false });
    let got = |d: &Db, sql: &str| at(d, sql).items.into_iter().map(|i| i.insert).collect::<Vec<_>>();
    assert!(got(&d, "SELECT * FROM v1|").contains(&"\"v1.0_data\"".to_string()), "{:?}", got(&d, "SELECT * FROM v1|"));
    assert!(got(&d, "SELECT * FROM public.|").contains(&"\"v1.0_data\"".to_string()));
    assert!(!got(&d, "SELECT * FROM |").contains(&"v1.".to_string()), "v1 is not a schema");
    assert_eq!(at(&d, "SELECT | FROM \"v1.0_data\"").missing, std::slice::from_ref(&t));
    d.columns.insert(t, vec![ColumnInfo { name: "reading".into(), data_type: "int".into(), nullable: true, primary_key: false }]);
    assert!(got(&d, "SELECT read| FROM \"v1.0_data\"").contains(&"reading".to_string()));
}

/// A plugin older than DTX-025 sends `v1.0_data` without the leading dot, so it arrives as schema `v1`.
#[test]
fn a_dotted_name_from_an_older_plugin_still_has_columns() {
    let mut d = db(Dialect::MySql);
    let t = TableRef::from("v1.0_data");
    d.tables.push(TableInfo { name: t.clone(), is_view: false });
    assert_eq!(at(&d, "SELECT | FROM `v1.0_data`").missing, [t]);
}
