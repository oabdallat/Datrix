//! Open database connections, and running work on them off the UI thread.

pub(crate) mod connect;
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
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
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
    /// Connect, then do what the user asked of this tab.
    ConnectThen(String, u64, Box<Msg>),
    /// The connection is open: do it, if the user still looks at that tab, [as it was](Tab::input).
    Resume(Asked),
    /// Connect again after a loss, whatever tab is in front.
    Reconnect(String),
    Connected(String, Result<Connected, String>),
    Disconnect(String),
    Refreshed(String, Result<Listing, String>),
    ColumnsLoaded(String, TableRef, Result<Vec<ColumnInfo>, String>),
    FksLoaded(String, Result<Vec<ForeignKey>, String>),
}

/// What the user asked of a tab whose connection was not open.
#[derive(Debug, Clone)]
pub(crate) struct Asked {
    tab: u64,
    input: String,
    then: Box<Msg>,
}

pub(crate) type Conn = Arc<Mutex<Held>>;

/// An open connection and whether the user's (manual commit) transaction is really open on it. The app's own idea of that,
/// `Session::pending`, runs behind, and a statement sent without a BEGIN that was needed is committed at once.
pub(crate) struct Held {
    pub(crate) db: Box<dyn Connection>,
    pub(crate) tx: bool,
}

impl Held {
    pub(crate) fn new(db: Box<dyn Connection>) -> Self {
        Self { db, tx: false }
    }

    /// After a statement of the user's succeeded. Some drivers cannot say that it ended the transaction; those that take
    /// COMMIT and ROLLBACK as calls do that for the bare word.
    pub(crate) fn ran(&mut self, sql: &str) {
        let word = sql.trim();
        self.tx &= self.db.in_transaction().is_some() || !(word.eq_ignore_ascii_case("COMMIT") || word.eq_ignore_ascii_case("ROLLBACK"));
    }

    /// Notices a transaction that went without a COMMIT or ROLLBACK from the app.
    pub(crate) fn still_in_tx(&mut self) -> bool {
        self.tx &= !self.db.closed() && self.db.in_transaction() != Some(false);
        self.tx
    }
}

impl std::ops::Deref for Held {
    type Target = Box<dyn Connection>;
    fn deref(&self) -> &Self::Target {
        &self.db
    }
}

impl std::ops::DerefMut for Held {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.db
    }
}

#[derive(Default, PartialEq)]
enum Phase {
    /// Something else has the connection.
    #[default]
    Waiting,
    Running,
    Done,
}

/// Stops one run: what the Stop button and the thread doing the work share.
#[derive(Default)]
pub(crate) struct Stop {
    pressed: AtomicBool,
    /// [`cancel`](Self::cancel) was called: a thread repeats it.
    cancelling: AtomicBool,
    phase: Mutex<Phase>,
    /// The run it replaced on the same connection, which may still have to end before this one starts.
    replaced: Option<Arc<Stop>>,
}

impl Stop {
    pub(crate) fn after(replaced: Option<Arc<Stop>>) -> Self {
        Self { replaced, ..Self::default() }
    }

    /// The run ends at its next batch of rows.
    pub(crate) fn press(&self) {
        self.pressed.store(true, Ordering::Relaxed);
    }

    pub(crate) fn pressed(&self) -> bool {
        self.pressed.load(Ordering::Relaxed)
    }

    fn enter(&self, p: Phase) {
        *self.phase.lock().unwrap_or_else(|e| e.into_inner()) = p;
    }

    /// The run is about to give the connection back: a cancel from now on would hit someone else's statement.
    pub(crate) fn done(&self) {
        self.enter(Phase::Done);
    }

    /// Interrupts the run if it has the connection; false once it is over.
    fn hit(&self, cancel: &Canceller) -> bool {
        let phase = self.phase.lock().unwrap_or_else(|e| e.into_inner());
        if *phase == Phase::Running {
            cancel();
        }
        *phase != Phase::Done
    }

    /// [`press`](Self::press), and interrupts the statement on the server until the run is over: it is several requests
    /// (BEGIN, the statement...), and a cancel that comes between two of them has no effect.
    pub(crate) fn cancel(self: &Arc<Self>, cancel: &Canceller) {
        if let Some(old) = &self.replaced {
            old.cancel(cancel);
        }
        self.press();
        let again = self.cancelling.swap(true, Ordering::Relaxed);
        if !self.hit(cancel) || again {
            return;
        }
        let (stop, cancel) = (self.clone(), cancel.clone());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            while stop.hit(&cancel) {
                std::thread::sleep(Duration::from_secs(1));
            }
        });
    }
}

/// Waits until nothing runs on `conns`, so that the server is told to stop before the way to it (an SSH tunnel, this
/// process) is gone. Not for ever: a plugin whose statement cannot be stopped is ended after about 5 seconds.
pub(crate) fn wait_free(conns: &[Conn]) {
    let until = Instant::now() + Duration::from_secs(7);
    while Instant::now() < until && conns.iter().any(|c| matches!(c.try_lock(), Err(TryLockError::WouldBlock))) {
        std::thread::sleep(Duration::from_millis(30));
    }
}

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
pub(crate) fn take(c: &Conn) -> Result<MutexGuard<'_, Held>, String> {
    take_in_tx(c, None, false, &Stop::default())
}

const TX_GONE: &str = "Not run: the transaction it belongs to is gone (rolled back by Stop, an error or a lost connection). Press Rollback if the toolbar still offers it, then run it again";

/// Like [`take`] for a statement the user asked for: opens the manual transaction with `begin`. `in_tx` without `begin`:
/// it relies on one that is open, so it must not go on when that was lost. Nor when the user pressed `stop` while it
/// waited for its turn.
pub(crate) fn take_in_tx<'a>(c: &'a Conn, begin: Option<Dialect>, in_tx: bool, stop: &Stop) -> Result<MutexGuard<'a, Held>, String> {
    // A driver panic poisons the mutex; the connection is still usable (or errors normally), so recover.
    let mut g = c.lock().unwrap_or_else(|e| e.into_inner());
    stop.enter(Phase::Running);
    let r = prepare(&mut g, begin, in_tx, stop);
    if r.is_err() {
        stop.done();
    }
    r.map(|()| g)
}

fn prepare(g: &mut Held, begin: Option<Dialect>, in_tx: bool, stop: &Stop) -> Result<(), String> {
    let go_on = || if stop.pressed() { Err("Cancelled".to_string()) } else { Ok(()) };
    go_on()?;
    if !g.still_in_tx() && in_tx && begin.is_none() {
        return Err(TX_GONE.into());
    }
    g.reopen().map_err(|e| e.to_string())?;
    go_on()?; // pressed while it connected
    if let Some(d) = begin {
        transaction::begin(g.as_mut(), d).map_err(|e| e.to_string())?;
        g.tx = true;
        go_on()?;
    }
    Ok(())
}

pub(crate) fn with_conn<T>(c: &Conn, f: impl FnOnce(&mut dyn Connection) -> datrix_core::Result<T>) -> Result<T, String> {
    with_conn_until(c, &Stop::default(), f)
}

/// [`with_conn`] that `stop` can interrupt.
pub(crate) fn with_conn_until<T>(c: &Conn, stop: &Stop, f: impl FnOnce(&mut dyn Connection) -> datrix_core::Result<T>) -> Result<T, String> {
    let mut g = take_in_tx(c, None, false, stop)?;
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(g.as_mut())));
    stop.done(); // after a panic too, or a cancel would go on for ever
    r.unwrap_or_else(|_| Err(datrix_core::Error::Query("driver crashed".into()))).map_err(|e| e.to_string())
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

impl App {
    /// Why nothing ran in a tab of connection `sess`.
    pub(crate) fn not_connected(&self, sess: Option<&str>) -> String {
        sess.map_or_else(|| "Not connected. Click a connection in the sidebar first.".into(), |s| format!("Not connected to {}. Click it in the sidebar first.", self.conn_title(s)))
    }

    pub(crate) fn update_sessions(&mut self, msg: SessionsMsg) -> Task<Msg> {
        match msg {
            SessionsMsg::RefreshConn(name) => self.refresh(&name),
            SessionsMsg::TxMode(sess, manual) => self.tx_mode(sess, manual),
            SessionsMsg::TxDone(sess, what, r) => self.tx_done(sess, what, r),
            SessionsMsg::Connect(name) => self.connect(name),
            SessionsMsg::ConnectThen(name, tab, then) => self.connect_then(name, tab, *then),
            SessionsMsg::Resume(a) => {
                if self.active == a.tab && self.active_tab().input() == a.input {
                    return self.update(*a.then);
                }
                self.status.push_str(" \u{b7} Not run: you went on working while it connected");
                Task::none()
            }
            SessionsMsg::Reconnect(name) => self.reconnect(name),
            SessionsMsg::Connected(name, r) => self.connected(name, r),
            SessionsMsg::Disconnect(name) => self.disconnect(name),
            SessionsMsg::DisconnectNow(name) => self.disconnect_now(name),
            SessionsMsg::Refreshed(name, Err(e)) => {
                self.status = format!("Could not refresh {}: {e}", self.conn_title(&name));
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
        use crate::backup::BackupMsg::{Go, Restore, RestoreFrom};
        use crate::objects::ObjectsMsg::{CountKeys, KeyRun};
        use crate::results::{edits::EditsMsg::*, transfer::TransferMsg::{DoImport, ImportTable, StartImport}};
        match msg {
            Msg::Edits(EditKey | StartEdit | SaveEdits | Apply(true) | StartInsert | DoInsert | DeleteRow | NullSel | Paste | PasteText(_) | DuplicateRow | NewDocument | EditDocument) | Msg::Transfer(StartImport | DoImport) => {
                self.read_only(self.active_tab().session.as_deref())
            }
            Msg::Backup(Restore(s, _) | RestoreFrom(s, _, _)) => self.read_only(Some(s)),
            Msg::Backup(Go) => self.read_only(self.restore_target()),
            Msg::Transfer(ImportTable(s, _)) | Msg::Objects(KeyRun(s, _) | CountKeys(s, _)) => self.read_only(Some(s)),
            Msg::Menu(crate::menu::MenuMsg::Ask(_, _, then)) => self.locked(then),
            _ => false,
        }
    }

    /// The connection of the active tab, when `msg` needs it and it is not open (but could be).
    pub(crate) fn closed_connection_of(&self, msg: &Msg) -> Option<String> {
        use crate::editor::EditorMsg::{Explain, FetchMore, Run, RunScript, RunScriptConfirmed};
        use crate::results::{ResultsMsg::*, edits::EditsMsg::*, transfer::TransferMsg::{DoImport, ExportAll, StartImport}};
        let needs = matches!(
            msg,
            Msg::Editor(Run | RunScript | RunScriptConfirmed | Explain | FetchMore)
                | Msg::Results(ApplyFilter | Refresh | OrderBy(..) | SortCycle(_) | FilterBy(..) | CountRows)
                | Msg::Edits(SaveEdits | PreviewEdits | StartInsert | DoInsert | DeleteRow | DuplicateRow)
                | Msg::Transfer(StartImport | DoImport | ExportAll(_))
        );
        let s = self.active_tab().session.as_deref().filter(|_| needs && !self.home)?;
        (self.session(s).is_none() && self.saved_of(s).is_some()).then(|| s.to_string())
    }

    /// `msg` brings the result of work on a connection, so this is when one can turn out to be [lost](Connection::lost).
    /// True for work the user did not ask for: no dialog while they type.
    pub(crate) fn background_work(msg: &Msg) -> Option<bool> {
        use crate::editor::{EditorMsg::{HintCols, Stream}, stream::StreamEvent};
        use crate::objects::ObjectsMsg::*;
        use crate::results::{ResultsMsg::Counted, edits::EditsMsg::Applied, transfer::TransferMsg::{Exported, ImportDone, ImportParsed}};
        match msg {
            Msg::Editor(HintCols(..)) | Msg::Sessions(SessionsMsg::ColumnsLoaded(..) | SessionsMsg::FksLoaded(..)) => Some(true),
            Msg::Editor(Stream(_, _, StreamEvent::End(..)))
            | Msg::Sessions(SessionsMsg::Refreshed(..) | SessionsMsg::TxDone(..))
            | Msg::Results(Counted(..))
            | Msg::Edits(Applied(..))
            | Msg::Transfer(ImportParsed(..) | ImportDone(..) | Exported(_))
            | Msg::Objects(DdlReady(..) | SqlReady(..) | KeyDone(..) | KeysCounted(..))
            | Msg::Er(crate::er::ErMsg::Loaded(..)) => Some(false),
            _ => None,
        }
    }

    /// The saved connection behind a session. A database opened from a connection's list is a
    /// session named `connection / database`.
    pub(crate) fn saved_of(&self, sess: &str) -> Option<&ConnectionConfig> {
        self.saved.iter().find(|c| c.name == sess).or_else(|| sess.split_once(" / ").and_then(|(b, _)| self.saved.iter().find(|c| c.name == b)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use datrix_core::ResultSet;

    /// A driver that cannot say whether a transaction is open.
    struct Silent;
    impl Connection for Silent {
        fn execute(&mut self, _: &str, _: usize) -> datrix_core::Result<ResultSet> {
            Ok(ResultSet::default())
        }
        fn tables(&mut self) -> datrix_core::Result<Vec<TableInfo>> {
            Ok(vec![])
        }
        fn columns(&mut self, _: &TableRef) -> datrix_core::Result<Vec<ColumnInfo>> {
            Ok(vec![])
        }
    }

    #[test]
    fn a_typed_commit_ends_the_transaction() {
        for (sql, open) in [(" commit ", false), ("ROLLBACK", false), ("ROLLBACK TO SAVEPOINT a", true), ("DELETE FROM t", true), ("-- commit", true)] {
            let mut held = Held { db: Box::new(Silent), tx: true };
            held.ran(sql);
            assert_eq!(held.still_in_tx(), open, "{sql}");
        }
    }
}
