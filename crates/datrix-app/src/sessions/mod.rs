//! Open database connections, and running work on them off the UI thread.

mod connect;
mod flavor;
mod metadata;
pub(crate) mod transactions;

use crate::app::{App, Msg};
use datrix_application::commands::transaction;
use datrix_core::{Canceller, ColumnInfo, Connection, ConnectionConfig, DbObject, Dialect, ForeignKey, TableInfo, TableRef};
use datrix_tunnel as tunnel;
use iced::Task;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub(crate) enum SessionsMsg {
    RefreshConn(String),
    /// Toolbar: manual (true) or automatic commit for a connection.
    TxMode(String, bool),
    Commit(String),
    /// Disconnect without asking (the caller already did, or there is nothing pending).
    DisconnectNow(String),
    Rollback(String),
    TxDone(String, &'static str, Result<(), String>),
    Connect(String),
    Connected(String, Result<Connected, String>),
    Disconnect(String),
    Refreshed(String, Result<Listing, String>),
    ColumnsLoaded(String, TableRef, Result<Vec<ColumnInfo>, String>),
    FksLoaded(String, Result<Vec<ForeignKey>, String>),
}

pub(crate) type Conn = Arc<Mutex<Box<dyn Connection>>>;

#[derive(Clone)]
pub(crate) struct ConnBox(pub(crate) Conn, pub(crate) Option<Canceller>);

impl std::fmt::Debug for ConnBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Conn")
    }
}

/// Keeps an SSH tunnel alive for as long as its session; dropping the last clone closes it.
#[derive(Clone, Default)]
#[allow(dead_code)] // held only for its Drop
pub(crate) struct Hold(pub(crate) Option<Arc<tunnel::Tunnel>>);

impl std::fmt::Debug for Hold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Tunnel")
    }
}

/// Runs blocking driver code on a worker thread; panics inside drivers become errors.
pub(crate) async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(f).await.unwrap_or_else(|e| Err(format!("driver crashed: {e}")))
}

/// Tables, other objects, and the reason the objects could not be listed (best effort).
pub(crate) type Listing = (Vec<TableInfo>, Vec<DbObject>, Option<String>);

/// What a finished connect hands to the UI thread.
pub(crate) type Connected = (ConnBox, Vec<TableInfo>, (Vec<DbObject>, Option<String>), Hold, Option<Dialect>);

/// Tree objects (schemas, sequences, ...) are best effort: tables still load when they fail, but the
/// reason is returned so the user is told instead of seeing a silently flat tree.
fn objects_or_note(c: &mut dyn Connection) -> (Vec<DbObject>, Option<String>) {
    match c.objects() {
        Ok(o) => (o, None),
        Err(e) => (vec![], Some(format!("Could not list schemas and other objects: {e}"))),
    }
}

/// The connection for one piece of work outside the user's transaction, opened again if Stop closed it.
pub(crate) fn take(c: &Conn) -> Result<MutexGuard<'_, Box<dyn Connection>>, String> {
    take_in_tx(c, None, false, &AtomicBool::new(false))
}

/// Like [`take`] for a statement the user asked for: opens the manual transaction with `begin`. `in_tx` without `begin`:
/// it relies on one that is open, so it must not go on when that was lost. Nor when the user pressed `stop` while it
/// waited for its turn.
pub(crate) fn take_in_tx<'a>(c: &'a Conn, begin: Option<Dialect>, in_tx: bool, stop: &AtomicBool) -> Result<MutexGuard<'a, Box<dyn Connection>>, String> {
    // A driver panic poisons the mutex; the connection is still usable (or errors normally), so recover.
    let mut g = c.lock().unwrap_or_else(|e| e.into_inner());
    if stop.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    if g.reopen().map_err(|e| e.to_string())? && in_tx && begin.is_none() {
        return Err("Stop closed the connection and rolled its transaction back; nothing was run".into());
    }
    if let Some(d) = begin {
        transaction::begin(g.as_mut(), d).map_err(|e| e.to_string())?;
    }
    Ok(g)
}

pub(crate) fn with_conn<T>(c: &Conn, f: impl FnOnce(&mut dyn Connection) -> datrix_core::Result<T>) -> Result<T, String> {
    let mut g = take(c)?;
    f(g.as_mut()).map_err(|e| e.to_string())
}

/// How long a failed read of columns or foreign keys is left alone.
pub(crate) const RETRY: Duration = Duration::from_secs(5);

pub(crate) struct Session {
    pub(crate) name: String,
    pub(crate) conn: Conn,
    /// Dialect found by asking the server, for generic ODBC / custom JDBC connections.
    pub(crate) dialect: Option<Dialect>,
    pub(crate) _tunnel: Hold,
    pub(crate) tables: Vec<TableInfo>,
    /// Schemas, sequences, functions, roles... for the browser tree.
    pub(crate) objects: Vec<DbObject>,
    /// Unfolded tree groups (see `tree::rows`).
    pub(crate) nodes: BTreeSet<String>,
    pub(crate) open: BTreeSet<TableRef>,
    pub(crate) cols: BTreeMap<TableRef, Vec<ColumnInfo>>,
    /// Tables whose columns autocomplete asked for, and when that failed, so one that cannot be read is not asked
    /// for at every letter.
    pub(crate) cols_asked: BTreeMap<TableRef, Option<Instant>>,
    /// Foreign keys of the whole database, loaded the first time a table opens (for "go to referenced row") or a JOIN is typed.
    pub(crate) fks: Option<Vec<ForeignKey>>,
    /// When reading them last failed.
    pub(crate) fks_failed: Option<Instant>,
    /// Interrupts the running statement from another thread, when the driver supports it.
    pub(crate) cancel: Option<Canceller>,
    /// Manual commit mode (toolbar): statements run inside a transaction until Commit or Rollback.
    pub(crate) manual: bool,
    /// A transaction is open (manual mode, something ran since the last Commit / Rollback).
    pub(crate) pending: bool,
}

/// Why nothing ran in a tab of connection `sess`.
pub(crate) fn not_connected(sess: Option<&str>) -> String {
    sess.map_or_else(|| "Not connected. Click a connection in the sidebar first.".into(), |s| format!("Not connected to {s}. Click it in the sidebar first."))
}

impl App {
    pub(crate) fn update_sessions(&mut self, msg: SessionsMsg) -> Task<Msg> {
        match msg {
            SessionsMsg::RefreshConn(name) => self.refresh(&name),
            SessionsMsg::TxMode(sess, manual) => self.tx_mode(sess, manual),
            SessionsMsg::TxDone(sess, what, r) => self.tx_done(sess, what, r),
            SessionsMsg::Connect(name) => self.connect(name),
            SessionsMsg::Connected(name, r) => self.connected(name, r),
            SessionsMsg::Disconnect(name) => self.disconnect(name),
            SessionsMsg::DisconnectNow(name) => self.disconnect_now(name),
            SessionsMsg::Refreshed(name, Err(e)) => {
                self.status = format!("Could not refresh {name}: {e}");
                Task::none()
            }
            SessionsMsg::Refreshed(name, r) => self.refreshed(name, r),
            SessionsMsg::ColumnsLoaded(sess, table, r) => self.columns_loaded(sess, table, r),
            SessionsMsg::FksLoaded(sess, r) => {
                let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess) else { return Task::none() };
                s.fks_failed = r.is_err().then(Instant::now);
                s.fks = r.ok();
                self.hints_loaded(&sess)
            }
            SessionsMsg::Commit(sess) => self.end_transaction(sess, true),
            SessionsMsg::Rollback(sess) => self.end_transaction(sess, false),
        }
    }

    /// Sessions of a connection (itself and its `name / database` ones) holding uncommitted changes.
    pub(crate) fn pending_sessions(&self, name: &str) -> Vec<String> {
        let nested = format!("{name} / ");
        self.sessions.iter().filter(|s| s.pending && (s.name == name || s.name.starts_with(&nested))).map(|s| s.name.clone()).collect()
    }

    pub(crate) fn session(&self, name: &str) -> Option<&Session> {
        self.sessions.iter().find(|s| s.name == name)
    }

    pub(crate) fn read_only(&self, sess: Option<&str>) -> bool {
        sess.and_then(|s| self.saved_of(s)).is_some_and(ConnectionConfig::read_only)
    }

    /// `msg` starts a change of data on a read-only connection: its button is off, its key does nothing.
    pub(crate) fn locked(&self, msg: &Msg) -> bool {
        use crate::objects::ObjectsMsg::{CountKeys, KeyRun};
        use crate::results::{edits::EditsMsg::*, transfer::TransferMsg::{DoImport, ImportTable, StartImport}};
        match msg {
            Msg::Edits(EditKey | StartEdit | SaveEdits | Apply(true) | StartInsert | DoInsert | DeleteRow | NullSel | Paste | PasteText(_) | DuplicateRow) | Msg::Transfer(StartImport | DoImport) => {
                self.read_only(self.active_tab().session.as_deref())
            }
            Msg::Transfer(ImportTable(s, _)) | Msg::Objects(KeyRun(s, _) | CountKeys(s, _)) => self.read_only(Some(s)),
            Msg::Menu(crate::menu::MenuMsg::Ask(_, _, then)) => self.locked(then),
            _ => false,
        }
    }

    /// The saved connection behind a session. A database opened from a connection's list is a
    /// session named `connection / database`.
    pub(crate) fn saved_of(&self, sess: &str) -> Option<&ConnectionConfig> {
        self.saved.iter().find(|c| c.name == sess).or_else(|| sess.split_once(" / ").and_then(|(b, _)| self.saved.iter().find(|c| c.name == b)))
    }
}
