//! Connecting and disconnecting.

use crate::app::{App, Msg};
use crate::connections::{After, ConnectionsMsg};
use crate::drivers::jdbc_preset;
use crate::menu::MenuMsg;
use crate::sessions::{Conn, ConnBox, Connected, Held, Hold, Session, SessionsMsg, blocking, objects_or_note, wait_free};
use crate::sidebar::tree;
use crate::tabs::model::Tab;
use datrix_application::queries::probe_dialect;
use datrix_application::read_only;
use datrix_plugins as plugins;
use datrix_tunnel as tunnel;
use iced::Task;
use std::sync::{Arc, Mutex};

impl App {
    pub(crate) fn connect(&mut self, name: String) -> Task<Msg> {
        if self.session(&name).is_some() {
            let id = self.active;
            self.bind_session(id, &name);
            return Task::none();
        }
        let Some(mut cfg) = self.saved_of(&name).cloned() else { return Task::none() };
        // `connection / database`: the saved connection, pointed at another database (this session only).
        let other_db = name.strip_prefix(&format!("{} / ", cfg.name)).map(str::to_string);
        if let Some(db) = &other_db {
            cfg.options.insert("database".into(), db.clone());
        }
        if self.driver_missing(&cfg.driver, &cfg.options) {
            let t = self.update(Msg::Connections(ConnectionsMsg::EditConn(name)));
            if let Some(f) = &mut self.form {
                f.after = Some(After::Connect);
            }
            return t;
        }
        let fields = self.fields_for(&cfg.driver, &cfg.options);
        let full = match self.store.as_ref().map(|s| s.resolve(&cfg, &fields)) {
            Some(Ok(c)) => c,
            Some(Err(e)) => {
                self.status = format!("Cannot read saved password: {e}");
                return Task::none();
            }
            None => cfg,
        };
        if !self.connecting.insert(name.clone()) {
            return Task::none();
        }
        self.connect_tab.insert(name.clone(), self.active);
        self.status = format!("Connecting to {name}...");
        let reg = self.registry.clone();
        let lock = full.read_only().then(|| (self.lang(Some(&name)), self.caps(&name), self.dialect(&name)));
        Task::perform(
            blocking(move || {
                let mut full = full;
                let t = tunnel::apply(&mut full.options)?;
                plugins::jdbc::prepare(&mut full.options)?; // after the tunnel: it may have moved host/port
                let mut c = reg.connect(&full).map_err(|e| e.to_string())?;
                let cancel = c.canceller();
                let tables = c.tables().map_err(|e| e.to_string())?;
                let objects = objects_or_note(c.as_mut());
                let generic = full.driver == "odbc" || (full.driver == "jdbc" && jdbc_preset("jdbc", &full.options).is_none());
                let dialect = if generic { probe_dialect::execute(c.as_mut()) } else { None };
                if let Some((lang, caps, d)) = lock {
                    c = read_only::wrap(c, lang, caps, dialect.unwrap_or(d));
                }
                Ok((ConnBox(Arc::new(Mutex::new(Held::new(c))), cancel), tables, objects, Hold(t.map(Arc::new)), dialect))
            }),
            move |r| Msg::Sessions(SessionsMsg::Connected(name.clone(), r)),
        )
    }

    pub(super) fn connected(&mut self, name: String, r: Result<Connected, String>) -> Task<Msg> {
        self.connecting.remove(&name);
        let asker = self.connect_tab.remove(&name);
        match r {
            Ok((c, tables, (objects, objects_note), tunnel, dialect)) => {
                let (n, what) = tree::summary(&tables, &objects, self.sidebar.show_system);
                let what = if n == 1 { what.strip_suffix("ices").map_or_else(|| what.trim_end_matches('s').to_string(), |w| format!("{w}ex")) } else { what.to_string() };
                self.status = format!("Connected to {name} · {n} {what}");
                if let Some(n) = objects_note {
                    self.status.push_str(&format!(" · {n}"));
                }
                self.sidebar.shut_conns.remove(&name);
                if let Some(p) = objects.iter().find(|o| o.kind == "product").map(|o| o.name.clone())
                    && self.products.get(&name) != Some(&p)
                {
                    self.products.insert(name.clone(), p);
                    if let Some(st) = &self.store {
                        let _ = st.save_products(&self.products);
                    }
                }
                self.sessions.push(Session {
                    name: name.clone(),
                    dialect,
                    conn: c.0,
                    cancel: c.1,
                    _tunnel: tunnel,
                    nodes: tree::default_open(&tables, &objects),
                    tables,
                    objects,
                    open: Default::default(),
                    cols: Default::default(),
                    cols_asked: Default::default(),
                    fks: None,
                    fks_failed: None,
                    manual: false,
                    pending: false,
                });
                if let Some(id) = asker {
                    self.bind_session(id, &name);
                }
            }
            Err(e) => self.status = format!("Connection to {name} failed: {e}"),
        }
        Task::none()
    }

    pub(super) fn disconnect(&mut self, name: String) -> Task<Msg> {
        let mut text = vec![];
        if let Some(running) = self.queries_on(&name) {
            text.push(format!("Still running on {name}, and stopped when you disconnect: {running}."));
        }
        let pending = !self.pending_sessions(&name).is_empty();
        if pending {
            text.push(format!("{name} has uncommitted changes. Disconnecting rolls them back. Cancel, then use Commit in the toolbar to keep them."));
        }
        let now = Msg::Sessions(SessionsMsg::DisconnectNow(name));
        if text.is_empty() {
            return self.update(now);
        }
        let ok = if pending { "Roll back and disconnect" } else { "Stop and disconnect" };
        self.update(Msg::Menu(MenuMsg::Ask(text.join("\n\n"), ok, Box::new(now))))
    }

    /// Names the tabs whose statement still runs on connection `name` or one of its databases.
    pub(crate) fn queries_on(&self, name: &str) -> Option<String> {
        let titles: Vec<String> = self.running_on(name).into_iter().filter(|t| t.table.is_none()).map(|t| format!("'{}'", t.title)).collect();
        (!titles.is_empty()).then(|| titles.join(", "))
    }

    /// Tabs with a run on connection `name` or one of its databases.
    fn running_on(&self, name: &str) -> Vec<&Tab> {
        let nested = format!("{name} / ");
        let conns: Vec<_> = self.sessions.iter().filter(|s| s.name == name || s.name.starts_with(&nested)).map(|s| Arc::as_ptr(&s.conn)).collect();
        self.tabs.iter().filter(|t| t.running && conns.contains(&t.ran_on.as_ptr())).collect()
    }

    /// Disconnect without asking (the caller already did, or there is nothing pending).
    pub(super) fn disconnect_now(&mut self, name: String) -> Task<Msg> {
        let nested = format!("{name} / ");
        let gone: Vec<String> = self.sessions.iter().filter(|s| s.name == name || s.name.starts_with(&nested)).map(|s| s.name.clone()).collect();
        let running: Vec<u64> = self.running_on(&name).iter().map(|t| t.id).collect();
        let stopped: Vec<Conn> = running.into_iter().filter_map(|id| self.stop_tab(id)).collect();
        let (closed, open) = std::mem::take(&mut self.sessions).into_iter().partition::<Vec<_>, _>(|s| gone.contains(&s.name));
        self.sessions = open;
        if !stopped.is_empty() {
            // The cancel may go through the session's SSH tunnel.
            std::thread::spawn(move || {
                wait_free(&stopped);
                drop(closed);
            });
        }
        self.status = format!("Disconnected from {name}");
        // The tabs stay with their connection and work again once it is open.
        for t in self.tabs.iter_mut().filter(|t| t.session.as_ref().is_some_and(|x| gone.contains(x))) {
            t.running &= !t.awaits_columns(); // the column list will not come any more
            if t.script.is_some() {
                t.end_script(); // its other statements must not run on a connection opened later
                self.status = format!("Disconnected from {name} \u{b7} the script in '{}' was stopped", t.title);
            }
        }
        self.sidebar.shut_conns.remove(&name);
        Task::none()
    }
}
