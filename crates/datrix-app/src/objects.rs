//! Actions on what a connection holds: opening objects, generated SQL, stored definitions and Redis keys.

use crate::app::{App, Msg};
use crate::menu::MenuMsg;
use crate::sessions::{SessionsMsg, blocking, with_conn};
use datrix_application::commands::delete_keys;
use datrix_application::queries::{admin_sql, generate_sql};
use datrix_core::{ColumnInfo, Dialect, Value};
use iced::Task;

#[derive(Debug, Clone)]
pub(crate) enum ObjectsMsg {
    GenSql(String, String, generate_sql::Kind),
    /// Opens the stored definition of a table or view in a new tab: (session, name, is a view).
    ShowDdl(String, String, bool),
    DdlReady(String, String, Result<String, String>),
    SqlReady(String, String, generate_sql::Kind, Result<Vec<ColumnInfo>, String>),
    NewScript(String),
    /// Opens a statement or command in a new tab for review, without running it: (session, tab title, text).
    Script(String, String, String),
    /// Runs a key command now, then reloads the key list: (session, command).
    KeyRun(String, String),
    KeyDone(String, Result<String, String>),
    /// Finds every key under a prefix, then asks before deleting them: (session, prefix).
    CountKeys(String, String),
    KeysCounted(String, String, Result<Vec<String>, String>),
    DeleteKeys(String, Vec<String>),
    OpenObject(String, usize),
}

/// Objects whose stored text is a query or command: opening one runs it straight away.
pub(crate) fn runs_on_open(kind: &str) -> bool {
    matches!(kind, "tool" | "job" | "key" | "keypage" | "docindex" | "sys" | "datatype" | "eventtrigger" | "publication" | "subscription" | "tablespace")
}

impl App {
    pub(crate) fn update_objects(&mut self, msg: ObjectsMsg) -> Task<Msg> {
        match msg {
            ObjectsMsg::NewScript(sess) => {
                let n = self.tabs.len() + 1;
                self.add_tab(format!("Query {n}"), "", Some(sess));
                Task::none()
            }
            ObjectsMsg::Script(sess, title, text) => {
                self.add_tab(title, &text, Some(sess));
                self.status = "Nothing has run yet: review the text, then press Ctrl+Enter".into();
                Task::none()
            }
            ObjectsMsg::KeyRun(sess, cmd) => self.key_run(sess, cmd),
            ObjectsMsg::KeyDone(sess, r) => self.key_done(sess, r),
            ObjectsMsg::CountKeys(sess, prefix) => self.count_keys(sess, prefix),
            ObjectsMsg::KeysCounted(sess, prefix, r) => self.keys_counted(sess, prefix, r),
            ObjectsMsg::DeleteKeys(sess, keys) => self.delete_keys(sess, keys),
            ObjectsMsg::GenSql(sess, table, kind) => self.generate_sql(sess, table, kind),
            ObjectsMsg::ShowDdl(sess, table, view) => self.show_ddl(sess, table, view),
            ObjectsMsg::DdlReady(sess, table, r) => self.ddl_ready(sess, table, r),
            ObjectsMsg::SqlReady(sess, table, kind, r) => self.sql_ready(sess, table, kind, r),
            ObjectsMsg::OpenObject(sess, idx) => self.open_object(sess, idx),
        }
    }

    /// Runs a key command now, then reloads the key list: (session, command).
    fn key_run(&mut self, sess: String, cmd: String) -> Task<Msg> {
        let Some(conn) = self.session(&sess).map(|s| s.conn.clone()) else { return Task::none() };
        self.status = format!("Running {cmd}...");
        Task::perform(
            blocking(move || {
                let rs = with_conn(&conn, |c| c.execute(&cmd, 1))?;
                Ok(match rs.affected {
                    Some(n) => format!("{cmd}: {n} key(s) changed"),
                    None => format!("{cmd}: done"),
                })
            }),
            move |r| Msg::Objects(ObjectsMsg::KeyDone(sess.clone(), r)),
        )
    }

    fn key_done(&mut self, sess: String, r: Result<String, String>) -> Task<Msg> {
        match r {
            Ok(m) => {
                self.status = m;
                self.refresh(&sess)
            }
            Err(e) => {
                self.status = e;
                Task::none()
            }
        }
    }

    /// Finds every key under a prefix, then asks before deleting them: (session, prefix).
    fn count_keys(&mut self, sess: String, prefix: String) -> Task<Msg> {
        let Some(conn) = self.session(&sess).map(|s| s.conn.clone()) else { return Task::none() };
        self.menu = None;
        self.status = format!("Counting keys under {prefix}...");
        let p = prefix.clone();
        Task::perform(
            blocking(move || {
                let mut g = conn.lock().unwrap_or_else(|e| e.into_inner());
                delete_keys::matching(g.as_mut(), &p).map_err(|e| e.to_string())
            }),
            move |r| Msg::Objects(ObjectsMsg::KeysCounted(sess.clone(), prefix.clone(), r)),
        )
    }

    fn keys_counted(&mut self, sess: String, prefix: String, r: Result<Vec<String>, String>) -> Task<Msg> {
        match r {
            Ok(keys) if keys.is_empty() => {
                self.status = format!("No keys start with {prefix}");
                Task::none()
            }
            Ok(keys) => {
                self.status.clear();
                let n = keys.len();
                self.update(Msg::Menu(MenuMsg::Ask(
                    format!("Delete all {n} key(s) that start with '{prefix}'? This cannot be undone."),
                    "Delete keys",
                    Box::new(Msg::Objects(ObjectsMsg::DeleteKeys(sess, keys))),
                )))
            }
            Err(e) => {
                self.status = format!("Could not list the keys: {e}");
                Task::none()
            }
        }
    }

    fn delete_keys(&mut self, sess: String, keys: Vec<String>) -> Task<Msg> {
        let Some(conn) = self.session(&sess).map(|s| s.conn.clone()) else { return Task::none() };
        self.status = format!("Deleting {} key(s)...", keys.len());
        Task::perform(
            blocking(move || {
                let mut g = conn.lock().unwrap_or_else(|e| e.into_inner());
                delete_keys::execute(g.as_mut(), &keys).map(|n| format!("Deleted {n} key(s)")).map_err(|e| e.to_string())
            }),
            move |r| Msg::Objects(ObjectsMsg::KeyDone(sess.clone(), r)),
        )
    }

    pub(crate) fn generate_sql(&mut self, sess: String, table: String, kind: generate_sql::Kind) -> Task<Msg> {
        use generate_sql::Kind;
        let Some(s) = self.session(&sess) else { return Task::none() };
        match s.cols.get(&table) {
            Some(c) => {
                let c = c.clone();
                self.update(Msg::Objects(ObjectsMsg::SqlReady(sess, table, kind, Ok(c))))
            }
            None if matches!(kind, Kind::Select | Kind::Count) => self.update(Msg::Objects(ObjectsMsg::SqlReady(sess, table, kind, Ok(vec![])))),
            None => {
                let conn = s.conn.clone();
                let t = table.clone();
                Task::perform(blocking(move || with_conn(&conn, |c| c.columns(&t))), move |r| {
                    Msg::Objects(ObjectsMsg::SqlReady(sess.clone(), table.clone(), kind, r))
                })
            }
        }
    }

    /// Opens the stored definition of a table or view in a new tab: (session, name, is a view).
    fn show_ddl(&mut self, sess: String, table: String, view: bool) -> Task<Msg> {
        let Some(sql) = admin_sql::source_query(self.flavor(&sess), self.dialect(&sess), &admin_sql::relation(&table, view)) else {
            return self.update(Msg::Objects(ObjectsMsg::GenSql(sess, table, generate_sql::Kind::Ddl)));
        };
        let Some(conn) = self.session(&sess).map(|s| s.conn.clone()) else { return Task::none() };
        let name = table.clone();
        let end = if self.dialect(&sess) == Dialect::Fetch { "\n" } else { ";\n" }; // Oracle and Db2 reject a final `;`
        Task::perform(
            blocking(move || {
                let rs = with_conn(&conn, |c| c.execute(&sql, 1000))?;
                // MySQL answers in a "Create Table" / "Create View" column among others.
                let only = rs.columns.iter().position(|c| c.starts_with("Create "));
                let row = |r: &Vec<Value>| -> String {
                    r.iter().enumerate().filter(|(i, _)| only.is_none_or(|o| o == *i)).filter_map(|(_, v)| if let Value::Text(t) = v { Some(t.as_str()) } else { None }).collect()
                };
                let parts: Vec<String> = rs.rows.iter().map(|r| row(r).trim().trim_end_matches(';').to_string()).filter(|t| !t.is_empty()).collect();
                if parts.is_empty() {
                    return Err(format!("the database returned no definition for {name} (a privilege may be missing)"));
                }
                Ok(format!("{}{end}", parts.join(";\n\n")))
            }),
            move |r| Msg::Objects(ObjectsMsg::DdlReady(sess.clone(), table.clone(), r)),
        )
    }

    fn ddl_ready(&mut self, sess: String, table: String, r: Result<String, String>) -> Task<Msg> {
        match r {
            Ok(text) => {
                self.add_tab(format!("DDL {table}"), &text, Some(sess));
            }
            Err(e) => self.status = format!("Could not read the definition: {e}"),
        }
        Task::none()
    }

    fn sql_ready(&mut self, sess: String, table: String, kind: generate_sql::Kind, r: Result<Vec<ColumnInfo>, String>) -> Task<Msg> {
        match r {
            Ok(cols) => {
                let sql = generate_sql::sql(kind, &table, &cols, self.dialect(&sess));
                if let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess)
                    && !cols.is_empty()
                {
                    s.cols.entry(table.clone()).or_insert(cols);
                }
                self.add_tab(table, &sql, Some(sess));
            }
            Err(e) => self.status = format!("Could not read columns: {e}"),
        }
        Task::none()
    }

    fn open_object(&mut self, sess: String, idx: usize) -> Task<Msg> {
        let Some(o) = self.session(&sess).and_then(|s| s.objects.get(idx)).cloned() else { return Task::none() };
        self.sidebar.picked = Some(format!("o:{sess}/{idx}"));
        if o.kind == "database" {
            // The database you are in folds in place; another one opens as its own session
            // (same server, this connection's credentials) and shows under its row.
            let Some(base) = self.saved_of(&sess).map(|c| c.name.clone()) else { return Task::none() };
            let name = format!("{base} / {}", o.name);
            if o.detail.contains("current") {
                if let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess) {
                    let key = format!("d:{}", o.name);
                    if !s.nodes.remove(&key) {
                        s.nodes.insert(key);
                    }
                }
                return Task::none();
            }
            if self.session(&name).is_some() {
                if !self.sidebar.shut_conns.remove(&name) {
                    self.sidebar.shut_conns.insert(name);
                }
                return Task::none();
            }
            self.sidebar.shut_conns.remove(&name);
            return self.update(Msg::Sessions(SessionsMsg::Connect(name)));
        }
        if o.ddl.is_empty() {
            self.status = format!("{} {}: no definition available", o.kind, o.name);
            return Task::none();
        }
        let id = self.add_tab(o.name.clone(), &o.ddl, Some(sess));
        self.active = id;
        // Tools and catalog entries are queries: show their result straight away.
        if runs_on_open(&o.kind) {
            return self.run_in_tab(id, o.ddl.clone());
        }
        Task::none()
    }
}
