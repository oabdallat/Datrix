//! Runs a plugin executable as a child process and exposes it through the `Driver` traits.

use datrix_core::*;
use datrix_plugin_api::{read_frame, write_frame, Request, Response, WireField, CANCEL_PROTOCOL, MIN_PROTOCOL, OBJECTS_PROTOCOL, PROTOCOL, STREAM_PROTOCOL};
use std::io::{BufReader, BufWriter};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

/// Only these environment variables reach a plugin; everything else (tokens, cloud creds…) is dropped.
const ENV_ALLOW: &[&str] = &[
    "SystemRoot", "windir", "PATH", "TEMP", "TMP", "TMPDIR", "HOME", "LOCALAPPDATA", "XDG_DATA_HOME",
    "JAVA_HOME", "LANG", "ODBCINI", "ODBCSYSINI", "LD_LIBRARY_PATH",
];

/// Extra variables for the JDBC plugin only, which passes them on to its Java sidecar (see datrix-jdbc
/// ENV_ALLOW). Dropping them broke drivers that read user.home (USERPROFILE on Windows: ClickHouse died with a
/// NullPointerException on load), Kerberos, Oracle's TNS_ADMIN and proxies. Native plugins never get them.
const JDBC_ENV: &[&str] = &[
    "USERPROFILE", "APPDATA", "LC_ALL", "JAVA_TOOL_OPTIONS", "JDK_JAVA_OPTIONS", "_JAVA_OPTIONS", "KRB5CCNAME", "KRB5_CONFIG", "KRB5_KTNAME", "KRB5_CLIENT_KTNAME",
    "SSL_CERT_FILE", "SSL_CERT_DIR", "TNS_ADMIN", "HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY", "http_proxy", "https_proxy", "no_proxy",
];

pub struct ProcessDriver {
    id: &'static str,
    name: &'static str,
    fields: Vec<FieldSpec>,
    exe: PathBuf,
}

/// `Driver` wants `'static` strings. Each distinct string is leaked once and reused, so reloading the
/// registry after an install does not grow memory.
fn leak(s: &str) -> &'static str {
    static POOL: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(x) = pool.iter().find(|x| **x == s) {
        return x;
    }
    let x: &'static str = Box::leak(s.to_string().into_boxed_str());
    pool.push(x);
    x
}

impl ProcessDriver {
    pub fn new(id: &str, name: &str, fields: &[WireField], exe: PathBuf) -> Self {
        Self {
            id: leak(id),
            name: leak(name),
            fields: fields.iter().map(|f| FieldSpec::new(leak(&f.key), leak(&f.label), f.kind, leak(&f.default))).collect(),
            exe,
        }
    }
}

/// Largest plugin log kept; a bigger one is started afresh so a chatty plugin cannot fill the disk.
const LOG_CAP: u64 = 256 * 1024;

/// Where a plugin's stderr goes (`plugin.log` beside its executable).
fn log_path(exe: &std::path::Path) -> PathBuf {
    exe.with_file_name("plugin.log")
}

/// A plugin's stderr sink: its log file, or nothing when it cannot be opened.
fn stderr_sink(exe: &std::path::Path) -> Stdio {
    let path = log_path(exe);
    let big = std::fs::metadata(&path).is_ok_and(|m| m.len() > LOG_CAP);
    let mut o = std::fs::OpenOptions::new();
    o.create(true).write(true);
    if big { o.truncate(true) } else { o.append(true) };
    o.open(&path).map(Stdio::from).unwrap_or_else(|_| Stdio::null())
}

fn spawn(exe: &std::path::Path) -> std::io::Result<Child> {
    let mut cmd = Command::new(exe);
    cmd.env_clear();
    let jdbc = exe.file_stem().is_some_and(|s| s.to_string_lossy().ends_with("jdbc"));
    for k in ENV_ALLOW.iter().chain(if jdbc { JDBC_ENV } else { &[] }) {
        if let Some(v) = std::env::var_os(k) {
            cmd.env(k, v);
        }
    }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(stderr_sink(exe));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd.spawn()
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Proc {
    log: PathBuf,
    /// Shared so `probe` can kill a plugin that never answers while its helper thread is stuck reading.
    child: Arc<Mutex<Child>>,
    /// Shared so Cancel can be sent while a worker thread waits for the reply to a statement.
    tx: Arc<Mutex<BufWriter<ChildStdin>>>,
    rx: BufReader<ChildStdout>,
}

impl Proc {
    fn start(exe: &std::path::Path) -> std::io::Result<Self> {
        let mut child = spawn(exe)?;
        let tx = Arc::new(Mutex::new(BufWriter::new(child.stdin.take().unwrap())));
        let rx = BufReader::new(child.stdout.take().unwrap());
        Ok(Self { log: log_path(exe), child: Arc::new(Mutex::new(child)), tx, rx })
    }

    fn send(&self, req: &Request) -> std::result::Result<(), String> {
        write_frame(&mut *lock(&self.tx), req).map_err(|e| format!("plugin crashed or unreachable: {e}{}", self.log_hint()))
    }

    fn call(&mut self, req: &Request) -> std::result::Result<Response, String> {
        self.send(req)?;
        self.recv()
    }

    fn recv(&mut self) -> std::result::Result<Response, String> {
        read_frame(&mut self.rx).map_err(|e| format!("plugin crashed or sent bad data: {e}{}", self.log_hint()))
    }

    fn log_hint(&self) -> String {
        format!(" (plugin log: {})", self.log.display())
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.send(&Request::Close);
        let mut c = self.child.lock().unwrap_or_else(|e| e.into_inner());
        let _ = c.kill();
        let _ = c.wait();
    }
}

/// How long a plugin may take to start, say Hello and accept the connection (a database that cannot be reached
/// otherwise leaves "Connecting" hanging for ever).
const HANDSHAKE: Duration = Duration::from_secs(30);

/// Runs `f`; if it has not finished after `limit`, kills `child`, which unblocks any read `f` is stuck in.
/// The bool says whether the deadline fired.
fn with_deadline<T>(child: &Arc<Mutex<Child>>, limit: Duration, f: impl FnOnce() -> T) -> (T, bool) {
    let (done, rx) = std::sync::mpsc::channel::<()>();
    let (watched, fired) = (child.clone(), Arc::new(AtomicBool::new(false)));
    let flag = fired.clone();
    let dog = std::thread::spawn(move || {
        if rx.recv_timeout(limit).is_err() && !flag.load(Ordering::SeqCst) {
            flag.store(true, Ordering::SeqCst);
            let _ = watched.lock().unwrap_or_else(|e| e.into_inner()).kill();
        }
    });
    let out = f();
    let _ = done.send(());
    let _ = dog.join();
    (out, fired.load(Ordering::SeqCst))
}

/// Accepts a plugin's reply to Hello only when it speaks a protocol this host supports.
/// Returns `(protocol, id, name, fields)`.
fn check_hello(r: Response) -> std::result::Result<(u32, String, String, Vec<WireField>), String> {
    match r {
        Response::Hello { protocol, id, name, fields } if (MIN_PROTOCOL..=PROTOCOL).contains(&protocol) => Ok((protocol, id, name, fields)),
        Response::Hello { protocol, .. } => Err(format!("plugin speaks protocol {protocol}, this host needs {MIN_PROTOCOL}..={PROTOCOL}; update or reinstall the plugin")),
        Response::Err(e) => Err(format!("plugin refused Hello: {e}")),
        _ => Err("unexpected reply to Hello".into()),
    }
}

/// Starts the executable and asks who it is. Used by the installer to validate a download
/// before it is trusted. Returns `(id, display name, fields)`.
pub fn probe(exe: &std::path::Path, timeout: Duration) -> std::result::Result<(String, String, Vec<WireField>), String> {
    let mut p = Proc::start(exe).map_err(|e| format!("cannot start plugin: {e}"))?;
    let child = p.child.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    // `Proc::drop` kills the child when the helper thread finishes; on timeout the thread is stuck in a
    // read, so the child is killed from here (which also unblocks that read).
    let handle = std::thread::spawn(move || {
        let r = (|| {
            let (_, id, name, fields) = check_hello(p.call(&Request::Hello)?)?;
            Ok((id, name, fields))
        })();
        let _ = tx.send(r);
    });
    match rx.recv_timeout(timeout) {
        Ok(r) => {
            let _ = handle.join();
            r
        }
        Err(_) => {
            let _ = child.lock().unwrap_or_else(|e| e.into_inner()).kill();
            let _ = handle.join(); // returns once the killed child's pipe closes
            Err("plugin did not answer in time".into())
        }
    }
}

impl Driver for ProcessDriver {
    fn id(&self) -> &'static str {
        self.id
    }
    fn display_name(&self) -> &'static str {
        self.name
    }
    fn fields(&self) -> Vec<FieldSpec> {
        self.fields.clone()
    }
    fn connect(&self, cfg: &ConnectionConfig) -> Result<Box<dyn Connection>> {
        let at = Address { id: self.id, exe: self.exe.clone(), cfg: cfg.clone() };
        let (proc, protocol) = at.open()?;
        let live = Arc::new(Mutex::new(Live::new(&proc, protocol)));
        Ok(Box::new(PluginConn { proc, at, live, streams: protocol >= STREAM_PROTOCOL, browses: protocol >= OBJECTS_PROTOCOL }))
    }
}

/// What it takes to start a plugin and connect it, kept so a cancelled connection can be opened again.
struct Address {
    id: &'static str,
    exe: PathBuf,
    cfg: ConnectionConfig,
}

impl Address {
    /// A started, connected plugin and the protocol it speaks.
    fn open(&self) -> Result<(Proc, u32)> {
        let mut p = Proc::start(&self.exe).map_err(|e| Error::Connect(format!("cannot start plugin {}: {e}", self.id)))?;
        let child = p.child.clone();
        // One deadline covers Hello and Connect: a plugin that hangs (or a database that never answers) is killed.
        let (r, timed_out) = with_deadline(&child, HANDSHAKE, || -> Result<(u32, Response)> {
            // Re-checked on every connect: the executable may have been replaced since install.
            let (protocol, ..) = p.call(&Request::Hello).and_then(check_hello).map_err(|e| Error::Connect(format!("plugin {}: {e}", self.id)))?;
            let reply = p.call(&Request::Connect(self.cfg.clone())).map_err(Error::Connect)?;
            Ok((protocol, reply))
        });
        if timed_out {
            return Err(Error::Connect(format!("plugin {} did not connect within {}s; is the server reachable?", self.id, HANDSHAKE.as_secs())));
        }
        match r? {
            (protocol, Response::Ok) => Ok((p, protocol)),
            (_, Response::Err(e)) => Err(Error::Connect(bare(e, "connection failed: "))),
            _ => Err(Error::Connect("unexpected reply from plugin".into())),
        }
    }
}

/// How often Cancel is repeated (it can come just before the server starts the statement, which then misses it).
const CANCEL_AGAIN: Duration = Duration::from_secs(1);
/// How many times it is sent before the plugin process is ended instead.
const CANCEL_TRIES: u32 = 5;

/// What a canceller, called from any thread, needs to know about the connection.
struct Live {
    child: Arc<Mutex<Child>>,
    tx: Arc<Mutex<BufWriter<ChildStdin>>>,
    /// The plugin understands `Cancel`.
    cancels: bool,
    /// Number of the request being worked on, and whether one is: a late Cancel must not hit the next statement.
    run: u64,
    running: bool,
    /// Cancel was sent for this request.
    asked: bool,
    /// Cancel ended the process or the connection.
    killed: bool,
    /// They ended without one.
    lost: bool,
}

impl Live {
    fn new(p: &Proc, protocol: u32) -> Self {
        Self { child: p.child.clone(), tx: p.tx.clone(), cancels: protocol >= CANCEL_PROTOCOL, run: 0, running: false, asked: false, killed: false, lost: false }
    }

    /// Sends Cancel if request `run` is still going; false when it is not.
    fn ask(&mut self, run: u64) -> bool {
        if !self.running || self.run != run {
            return false;
        }
        self.asked = true;
        // Not waiting for the pipe: this can be the UI thread, and it is tried again.
        if let Ok(mut tx) = self.tx.try_lock() {
            let _ = write_frame(&mut *tx, &Request::Cancel);
        }
        true
    }

    fn kill(&mut self, run: u64) {
        if self.running && self.run == run {
            self.killed = true;
            let _ = lock(&self.child).kill();
        }
    }
}

struct PluginConn {
    proc: Proc,
    at: Address,
    live: Arc<Mutex<Live>>,
    streams: bool,
    browses: bool,
}

impl PluginConn {
    /// Does one request; only while it runs can it be cancelled.
    fn running<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        {
            let mut l = lock(&self.live);
            (l.run, l.running, l.asked) = (l.run + 1, true, false);
        }
        let r = f(self);
        lock(&self.live).running = false;
        r
    }

    /// The plugin or its connection is gone. After a Cancel that is how a driver without one of its own stops.
    fn gone(&self, e: String) -> Error {
        let mut l = lock(&self.live);
        l.killed |= l.asked;
        l.lost |= !l.killed;
        Error::Query(e)
    }

    /// The plugin answered with an error. Once connected, `Error::Connect` says that the connection was lost.
    fn failed(&self, e: String) -> Error {
        match e.strip_prefix("connection failed: ") {
            Some(why) => self.gone(format!("connection lost: {why}")),
            None => Error::Query(bare(e, "query failed: ")),
        }
    }

    fn call(&mut self, r: Request) -> Result<Response> {
        self.running(|c| match c.proc.call(&r).map_err(|e| c.gone(e))? {
            Response::Err(e) => Err(c.failed(e)),
            ok => Ok(ok),
        })
    }
}

/// The plugin sends its error already formatted ("query failed: ..."); wrapping it in the same kind again
/// would say it twice. Only that kind's prefix goes.
fn bare(e: String, prefix: &str) -> String {
    match e.strip_prefix(prefix) {
        Some(rest) => rest.to_string(),
        None => e,
    }
}

fn unexpected<T>() -> Result<T> {
    Err(Error::Query("unexpected reply from plugin".into()))
}

impl Connection for PluginConn {
    /// Asks the server, through the plugin, to stop the running statement; the connection and its transaction stay. Only
    /// when that does not help (or the plugin is too old to be asked) does it end the plugin process, which a server may
    /// not notice before the statement is done. See `reopen`. Returns at once; does nothing when nothing runs.
    fn canceller(&self) -> Option<Canceller> {
        let live = self.live.clone();
        Some(Arc::new(move || {
            let run = {
                let mut l = lock(&live);
                let run = l.run;
                if !l.cancels {
                    return l.kill(run);
                }
                // Asked before: the thread below is at it.
                if l.asked || !l.ask(run) {
                    return;
                }
                run
            };
            let live = live.clone();
            std::thread::spawn(move || {
                for _ in 1..CANCEL_TRIES {
                    std::thread::sleep(CANCEL_AGAIN);
                    if !lock(&live).ask(run) {
                        return;
                    }
                }
                std::thread::sleep(CANCEL_AGAIN);
                lock(&live).kill(run);
            });
        }))
    }
    fn closed(&self) -> bool {
        let l = lock(&self.live);
        l.killed || l.lost
    }
    fn lost(&self) -> bool {
        lock(&self.live).lost
    }
    fn reopen(&mut self) -> Result<bool> {
        if !self.closed() {
            return Ok(false);
        }
        let (new, protocol) = self.at.open()?;
        {
            let mut l = lock(&self.live);
            *l = Live { run: l.run, ..Live::new(&new, protocol) };
        }
        self.proc = new;
        Ok(true)
    }
    fn execute(&mut self, sql: &str, limit: usize) -> Result<ResultSet> {
        match self.call(Request::Execute { sql: sql.into(), limit: limit as u64 })? {
            Response::Result(r) => Ok(r),
            _ => unexpected(),
        }
    }
    fn stream(&mut self, sql: &str, limit: usize, sink: datrix_core::Sink) -> Result<datrix_core::StreamEnd> {
        if !self.streams {
            return Ok(datrix_core::emit(self.execute(sql, limit)?, sink));
        }
        self.running(|c| {
            c.proc.send(&Request::Stream { sql: sql.into(), limit: limit as u64 }).map_err(|e| c.gone(e))?;
            loop {
                match c.proc.recv().map_err(|e| c.gone(e))? {
                    Response::Batch(b) => {
                        let go = sink(b).is_continue();
                        c.proc.send(&Request::Continue(go)).map_err(|e| c.gone(e))?;
                    }
                    Response::End(e) => return Ok(e),
                    Response::Err(e) => return Err(c.failed(e)),
                    _ => return unexpected(),
                }
            }
        })
    }
    fn tables(&mut self) -> Result<Vec<TableInfo>> {
        match self.call(Request::Tables)? {
            Response::Tables(t) => Ok(t),
            _ => unexpected(),
        }
    }
    fn objects(&mut self) -> Result<Vec<DbObject>> {
        if !self.browses {
            return Ok(vec![]); // an older plugin would not understand the request
        }
        match self.call(Request::Objects)? {
            Response::Objects(o) => Ok(o),
            _ => unexpected(),
        }
    }
    fn columns(&mut self, table: &datrix_core::TableRef) -> Result<Vec<ColumnInfo>> {
        match self.call(Request::Columns(table.clone()))? {
            Response::Columns(c) => Ok(c),
            _ => unexpected(),
        }
    }
    fn foreign_keys(&mut self) -> Result<Vec<datrix_core::ForeignKey>> {
        match self.call(Request::ForeignKeys)? {
            Response::ForeignKeys(k) => Ok(k),
            _ => unexpected(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello(protocol: u32) -> Response {
        Response::Hello { protocol, id: "x".into(), name: "X".into(), fields: vec![] }
    }

    #[test]
    fn bare_strips_only_its_own_kind() {
        assert_eq!(bare("query failed: boom".into(), "query failed: "), "boom");
        assert_eq!(bare("connection failed: reset".into(), "query failed: "), "connection failed: reset");
        assert_eq!(Error::Query(bare("query failed: boom".into(), "query failed: ")).to_string(), "boom");
    }

    #[test]
    fn hello_protocol_range_is_enforced() {
        for v in [MIN_PROTOCOL, STREAM_PROTOCOL, OBJECTS_PROTOCOL, PROTOCOL] {
            assert_eq!(check_hello(hello(v)).unwrap().0, v);
        }
        assert!(check_hello(hello(MIN_PROTOCOL - 1)).is_err());
        assert!(check_hello(hello(99)).unwrap_err().contains("99"));
        assert!(check_hello(Response::Ok).is_err());
        assert!(check_hello(Response::Err("boom".into())).unwrap_err().contains("boom"));
    }

    #[test]
    fn leak_reuses_strings() {
        assert!(std::ptr::eq(leak("same"), leak("same")));
    }
}
