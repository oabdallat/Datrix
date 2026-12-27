//! Connecting and disconnecting.

use crate::app::{App, Msg};
use crate::connections::{After, ConnectionsMsg};
use crate::drivers::jdbc_preset;
use crate::icons::{Ico, Tone};
use crate::menu::{Confirm, MenuMsg};
use crate::sessions::{Asked, Conn, ConnBox, Connected, Held, Hold, Session, SessionsMsg, blocking, objects_or_note, wait_free};
use crate::sidebar::tree;
use crate::tabs::model::Tab;
use datrix_application::queries::probe_dialect;
use datrix_application::read_only;
use datrix_core::{Connection, ConnectionConfig, Registry};
use datrix_plugins as plugins;
use datrix_tunnel as tunnel;
use iced::Task;
use std::sync::{Arc, Mutex};

/// Opens a connection and its SSH tunnel. Also returns `full` with the host and port that lead there.
pub(crate) fn open_fresh(reg: &Registry, mut full: ConnectionConfig) -> Result<(Box<dyn Connection>, ConnectionConfig, Hold), String> {
    let t = tunnel::apply(&mut full.options)?;
    let mut ready = full.clone();
    plugins::jdbc::prepare(&mut ready.options)?; // after the tunnel: it may have moved host/port
    let c = reg.connect(&ready).map_err(|e| e.to_string())?;
    Ok((c, full, Hold(t.map(Arc::new))))
}

impl App {
    /// `cfg` with its passwords from the keyring.
    pub(crate) fn resolved(&self, cfg: &ConnectionConfig) -> Result<ConnectionConfig, String> {
        let Some(store) = &self.store else { return Ok(cfg.clone()) };
        store.resolve(cfg, &self.fields_for(&cfg.driver, &cfg.options)).map_err(|e| format!("Cannot read saved password: {e}"))
    }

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
        let full = match self.resolved(&cfg) {
            Ok(c) => c,
            Err(e) => {
                self.status = e;
                return Task::none();
            }
        };
        if !self.connecting.insert(name.clone()) {
            return Task::none();
        }
        self.connect_tab.insert(name.clone(), self.active);
        self.status = format!("Connecting to {}...", self.conn_title(&name));
        let reg = self.registry.clone();
        let lock = full.read_only().then(|| (self.caps(&name), self.dialect(&name)));
        Task::perform(
            blocking(move || {
                let (mut c, full, hold) = open_fresh(&reg, full)?;
                let cancel = c.canceller();
                let tables = c.tables().map_err(|e| e.to_string())?;
                let objects = objects_or_note(c.as_mut());
                let generic = full.driver == "odbc" || (full.driver == "jdbc" && jdbc_preset("jdbc", &full.options).is_none());
                let dialect = if generic { probe_dialect::execute(c.as_mut()) } else { None };
                if let Some((caps, d)) = lock {
                    c = read_only::wrap(c, caps, dialect.unwrap_or(d));
                }
                Ok((ConnBox(Arc::new(Mutex::new(Held::new(c))), cancel), tables, objects, hold, dialect))
            }),
            move |r| Msg::Sessions(SessionsMsg::Connected(name.clone(), r)),
        )
    }

    /// `msg` needs the closed connection `name`: offers to open it and go on.
    pub(crate) fn ask_connect(&mut self, name: String, msg: Msg) -> Task<Msg> {
        let tab = self.active;
        if self.connecting.contains(&name) {
            self.status = format!("Connecting to {}; this goes on when it is open", self.conn_title(&name));
            self.resume.insert(name, Asked { tab, input: self.active_tab().input(), then: Box::new(msg) });
            return Task::none();
        }
        self.open_confirm(Confirm {
            title: "Not connected".into(),
            icon: (Ico::Unplug, Tone::Accent),
            text: format!("This tab uses '{}', which is not connected. Connect now and continue?", self.conn_title(&name)),
            ok: "Connect",
            danger: false,
            then: Msg::Sessions(SessionsMsg::ConnectThen(name, tab, Box::new(msg))),
            refocus: false,
        })
    }

    pub(super) fn connect_then(&mut self, name: String, tab: u64, then: Msg) -> Task<Msg> {
        let t = self.connect(name.clone());
        // (Not when a driver has to be installed first, or the password cannot be read.)
        if self.connecting.contains(&name) {
            let input = self.tab(tab).map(|t| t.input()).unwrap_or_default();
            self.resume.insert(name, Asked { tab, input, then: Box::new(then) });
        }
        t
    }

    pub(super) fn reconnect(&mut self, name: String) -> Task<Msg> {
        if self.session(&name).is_some() || self.connecting.contains(&name) {
            return Task::none();
        }
        let t = self.connect(name.clone());
        self.connect_tab.remove(&name);
        t
    }

    pub(super) fn connected(&mut self, name: String, r: Result<Connected, String>) -> Task<Msg> {
        self.connecting.remove(&name);
        let asker = self.connect_tab.remove(&name);
        let resume = self.resume.remove(&name);
        match r {
            Ok((c, tables, (objects, objects_note), tunnel, dialect)) => {
                let (n, what) = tree::summary(&tables, &objects, self.sidebar.show_system, self.caps(&name));
                let what = if n == 1 { what.strip_suffix("ices").map_or_else(|| what.trim_end_matches('s').to_string(), |w| format!("{w}ex")) } else { what.to_string() };
                self.status = format!("Connected to {} · {n} {what}", self.conn_title(&name));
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
                    manual: self.lost_manual.remove(&name),
                    pending: false,
                });
                if let Some(id) = asker {
                    self.bind_session(id, &name);
                }
                // Its table tabs from before need their keys again to save edits.
                let cols = self.read_open_columns(&name);
                match resume {
                    Some(asked) => cols.chain(Task::done(Msg::Sessions(SessionsMsg::Resume(asked)))),
                    None => cols,
                }
            }
            Err(e) => {
                self.status = format!("Connection to {} failed", self.conn_title(&name));
                // Not over a dialog the user has opened meanwhile.
                if self.dialog_open() {
                    self.status.push_str(&format!(": {e}"));
                    return Task::none();
                }
                let edit = self.saved_of(&name).map_or_else(|| name.clone(), |c| c.name.clone());
                self.open_confirm(Confirm {
                    title: "Could not connect".into(),
                    icon: (Ico::Alert, Tone::Danger),
                    text: format!("{}: {e}", self.conn_title(&name)),
                    ok: "Edit connection",
                    danger: false,
                    then: Msg::Connections(ConnectionsMsg::EditConn(edit)),
                    refocus: false,
                })
            }
        }
    }

    pub(super) fn disconnect(&mut self, name: String) -> Task<Msg> {
        let (mut text, title) = (vec![], self.conn_title(&name));
        if let Some(running) = self.queries_on(&name) {
            text.push(format!("Still running on {title}, and stopped when you disconnect: {running}."));
        }
        let pending = !self.pending_sessions(&name).is_empty();
        if pending {
            text.push(format!("{title} has uncommitted changes. Disconnecting rolls them back. Cancel, then use Commit in the toolbar to keep them."));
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
        let gone = self.sessions.iter().filter(|s| s.name == name || s.name.starts_with(&nested)).map(|s| s.name.clone()).collect();
        let running = self.running_on(&name).iter().map(|t| t.id).collect();
        self.status = format!("Disconnected from {}", self.conn_title(&name));
        self.close_sessions(gone, running);
        self.sidebar.shut_conns.remove(&name);
        Task::none()
    }

    /// After `msg`, the result of some work: closes the connection if that found it lost, and offers to open it again.
    /// What ran is not run again: the server may have done it.
    pub(crate) fn drop_lost(&mut self, quiet: bool) -> Task<Msg> {
        let lost = |s: &&Session| s.conn.try_lock().is_ok_and(|c| c.lost());
        // With a statement still waiting for the connection: that opens it again, or ends here too.
        let Some(name) = self.sessions.iter().filter(lost).find(|s| !self.tabs.iter().any(|t| t.running && std::ptr::addr_eq(t.ran_on.as_ptr(), Arc::as_ptr(&s.conn)))).map(|s| s.name.clone()) else {
            return Task::none();
        };
        let (manual, pending) = self.session(&name).map_or((false, false), |s| (s.manual, s.pending));
        let title = self.conn_title(&name);
        if manual {
            self.lost_manual.insert(name.clone());
        }
        let ask = (!quiet || pending) && !self.dialog_open();
        if !ask {
            let gone = if pending { " \u{b7} uncommitted changes were rolled back" } else { "" };
            self.status = format!("The connection to {title} was lost{gone}");
        }
        // Not its other databases: each has a connection of its own.
        self.close_sessions(vec![name.clone()], vec![]);
        if !ask {
            return Task::none();
        }
        self.open_confirm(Confirm {
            title: "Connection lost".into(),
            icon: (Ico::Unplug, Tone::Danger),
            text: format!("The connection to '{title}' was closed by the server or the network. Uncommitted changes were rolled back.\n\nThe last statement may or may not have taken effect: check that before you run it again."),
            ok: "Reconnect",
            danger: false,
            then: Msg::Sessions(SessionsMsg::Reconnect(name)),
            refocus: false,
        })
    }

    /// Closes the sessions `gone`, whose statements run in the tabs `running`.
    fn close_sessions(&mut self, gone: Vec<String>, running: Vec<u64>) {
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
        // The tabs stay with their connection and work again once it is open.
        for t in self.tabs.iter_mut().filter(|t| t.session.as_ref().is_some_and(|x| gone.contains(x))) {
            t.running &= !t.awaits_columns(); // the column list will not come any more
            if t.script.is_some() {
                t.end_script(); // its other statements must not run on a connection opened later
                self.status.push_str(&format!(" \u{b7} the script in '{}' was stopped", t.title));
            }
        }
    }
}
