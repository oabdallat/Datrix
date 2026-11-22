//! Runs a plugin executable as a child process and exposes it through the `Driver` traits.

use datrix_core::*;
use datrix_plugin_api::{read_frame, write_frame, Request, Response, WireField, MIN_PROTOCOL, PROTOCOL};
use std::io::{BufReader, BufWriter};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

/// Only these environment variables reach a plugin; everything else (tokens, cloud creds…) is dropped.
const ENV_ALLOW: &[&str] = &[
    "SystemRoot", "windir", "PATH", "TEMP", "TMP", "TMPDIR", "HOME", "LOCALAPPDATA", "XDG_DATA_HOME",
    "JAVA_HOME", "LANG", "ODBCINI", "ODBCSYSINI", "LD_LIBRARY_PATH",
];

pub struct ProcessDriver {
    id: &'static str,
    name: &'static str,
    fields: Vec<FieldSpec>,
    exe: PathBuf,
}

/// `Driver` wants `'static` strings; plugin metadata is loaded once per plugin per run, so leaking is bounded.
fn leak(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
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

fn spawn(exe: &std::path::Path) -> std::io::Result<Child> {
    let mut cmd = Command::new(exe);
    cmd.env_clear();
    for k in ENV_ALLOW {
        if let Some(v) = std::env::var_os(k) {
            cmd.env(k, v);
        }
    }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd.spawn()
}

struct Proc {
    /// Shared so `probe` can kill a plugin that never answers while its helper thread is stuck reading.
    child: Arc<Mutex<Child>>,
    tx: BufWriter<ChildStdin>,
    rx: BufReader<ChildStdout>,
}

impl Proc {
    fn start(exe: &std::path::Path) -> std::io::Result<Self> {
        let mut child = spawn(exe)?;
        let tx = BufWriter::new(child.stdin.take().unwrap());
        let rx = BufReader::new(child.stdout.take().unwrap());
        Ok(Self { child: Arc::new(Mutex::new(child)), tx, rx })
    }

    fn call(&mut self, req: &Request) -> std::result::Result<Response, String> {
        write_frame(&mut self.tx, req).map_err(|e| format!("plugin crashed or unreachable: {e}"))?;
        read_frame(&mut self.rx).map_err(|e| format!("plugin crashed or sent bad data: {e}"))
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = write_frame(&mut self.tx, &Request::Close);
        let mut c = self.child.lock().unwrap_or_else(|e| e.into_inner());
        let _ = c.kill();
        let _ = c.wait();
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
        let r = (|| match p.call(&Request::Hello)? {
            Response::Hello { protocol, id, name, fields } if (MIN_PROTOCOL..=PROTOCOL).contains(&protocol) => Ok((id, name, fields)),
            Response::Hello { protocol, .. } => Err(format!("plugin speaks protocol {protocol}, host needs {MIN_PROTOCOL}..={PROTOCOL}")),
            _ => Err("unexpected reply to Hello".into()),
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
        let mut p = Proc::start(&self.exe).map_err(|e| Error::Connect(format!("cannot start plugin {}: {e}", self.id)))?;
        let protocol = match p.call(&Request::Hello) {
            Ok(Response::Hello { protocol, .. }) => protocol,
            _ => 0,
        };
        let (streams, browses) = (protocol >= 3, protocol >= 4);
        match p.call(&Request::Connect(cfg.clone())).map_err(Error::Connect)? {
            Response::Ok => Ok(Box::new(PluginConn { proc: p, streams, browses })),
            Response::Err(e) => Err(Error::Connect(e)),
            _ => Err(Error::Connect("unexpected reply from plugin".into())),
        }
    }
}

struct PluginConn {
    proc: Proc,
    streams: bool,
    browses: bool,
}

impl PluginConn {
    fn call(&mut self, r: Request) -> Result<Response> {
        match self.proc.call(&r).map_err(Error::Query)? {
            Response::Err(e) => Err(Error::Query(e)),
            ok => Ok(ok),
        }
    }
}

fn unexpected<T>() -> Result<T> {
    Err(Error::Query("unexpected reply from plugin".into()))
}

impl Connection for PluginConn {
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
        let io = |e: String| Error::Query(e);
        write_frame(&mut self.proc.tx, &Request::Stream { sql: sql.into(), limit: limit as u64 })
            .map_err(|e| io(format!("plugin crashed or unreachable: {e}")))?;
        loop {
            let resp: Response = read_frame(&mut self.proc.rx).map_err(|e| io(format!("plugin crashed or sent bad data: {e}")))?;
            match resp {
                Response::Batch(b) => {
                    let go = sink(b).is_continue();
                    write_frame(&mut self.proc.tx, &Request::Continue(go)).map_err(|e| io(format!("plugin unreachable: {e}")))?;
                }
                Response::End(e) => return Ok(e),
                Response::Err(e) => return Err(Error::Query(e)),
                _ => return unexpected(),
            }
        }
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
    fn columns(&mut self, table: &str) -> Result<Vec<ColumnInfo>> {
        match self.call(Request::Columns(table.into()))? {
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
