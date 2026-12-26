//! Runs the tools. A failure anywhere ends the whole job: nothing half-done is ever reported, or committed, as a success.

use crate::command::{self, Prepared};
use crate::file::{self, Part};
use crate::tools::{self, Tools};
use crate::{Engine, STOPPED, Server, Version};
use datrix_core::Canceller;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::Duration;

/// How much of what a tool says on its error output is kept.
const TAIL: usize = 4096;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a running job shares with the Stop button and the progress display.
#[derive(Default)]
pub struct Control {
    bytes: AtomicU64,
    stop: AtomicBool,
    must_end: AtomicBool,
    children: Mutex<Vec<Arc<Mutex<Child>>>>,
}

impl Control {
    /// Ends the job; it then returns [`STOPPED`].
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        for c in lock(&self.children).iter() {
            let _ = lock(c).kill();
        }
    }
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
    /// Runs `work`, which waits for the server on a connection that `cancel` interrupts. [`stop`](Self::stop) alone only
    /// ends the tools.
    pub fn interruptible<T>(&self, cancel: Option<Canceller>, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let (done, ended) = mpsc::channel::<()>();
        let r = std::thread::scope(|s| {
            if let Some(cancel) = cancel {
                s.spawn(move || {
                    // Again and again: a cancel between two statements has no effect.
                    while let Err(mpsc::RecvTimeoutError::Timeout) = ended.recv_timeout(Duration::from_millis(200)) {
                        if self.stopped() {
                            cancel();
                        }
                    }
                });
            }
            let _done = done; // dropped after a panic too, which ends the thread
            work()
        });
        if r.is_err() && self.stopped() { Err(STOPPED.into()) } else { r }
    }
    /// Runs `work`, which leaves something lost if the program ends in the middle of it: [`must_end`](Self::must_end) says so.
    pub fn to_the_end<T>(&self, work: impl FnOnce() -> T) -> T {
        self.must_end.store(true, Ordering::SeqCst);
        let r = work();
        self.must_end.store(false, Ordering::SeqCst);
        r
    }
    pub fn must_end(&self) -> bool {
        self.must_end.load(Ordering::SeqCst)
    }
    /// Bytes copied so far.
    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }
    pub fn add(&self, n: u64) {
        self.bytes.fetch_add(n, Ordering::Relaxed);
    }
}

/// A started tool. It ends with this: no way out of a job leaves one behind.
struct Running {
    child: Arc<Mutex<Child>>,
    words: mpsc::Receiver<String>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.kill();
    }
}

impl Running {
    fn start(mut cmd: Command, ctl: &Control) -> Result<Self, String> {
        let name = cmd.get_program().to_string_lossy().into_owned();
        let mut child = cmd.stderr(Stdio::piped()).spawn().map_err(|e| format!("cannot run {name}: {e}"))?;
        let (send, words) = mpsc::channel();
        if let Some(mut err) = child.stderr.take() {
            // Read all the time: a tool with a full pipe would wait for ever.
            std::thread::spawn(move || {
                let (mut tail, mut buf) = (Vec::new(), [0; 4096]);
                while let Ok(n @ 1..) = err.read(&mut buf) {
                    tail.extend_from_slice(&buf[..n]);
                    let extra = tail.len().saturating_sub(TAIL);
                    tail.drain(..extra);
                }
                let _ = send.send(String::from_utf8_lossy(&tail).trim().to_string());
            });
        }
        let child = Arc::new(Mutex::new(child));
        lock(&ctl.children).push(child.clone());
        let r = Self { child, words };
        // Stop may have come before the list knew this one.
        if ctl.stopped() {
            return Err(STOPPED.into());
        }
        Ok(r)
    }

    fn kill(&self) {
        let mut c = lock(&self.child);
        let _ = c.kill();
        let _ = c.wait();
    }

    /// (Not a plain `wait`, which would keep Stop from getting at the child.)
    fn wait(&self) -> Result<ExitStatus, String> {
        loop {
            if let Some(s) = lock(&self.child).try_wait().map_err(|e| e.to_string())? {
                return Ok(s);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits for its end; an error with its last words if it failed.
    fn finish(&self) -> Result<(), String> {
        let status = self.wait()?;
        if status.success() {
            return Ok(());
        }
        // (Something it started may still hold the pipe.)
        let words = self.words.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
        Err(if words.is_empty() { format!("the tool failed ({status}) without saying why") } else { words })
    }
}

enum Broken {
    Read(String),
    Write(String),
}

/// The rest of `from` without the line `unknown`, if that is in the header of what pg_restore writes.
fn without_setting(from: impl Read, unknown: &str) -> std::io::Result<impl Read> {
    let mut from = BufReader::new(from);
    let mut header = vec![];
    for _ in 0..100 {
        let start = header.len();
        let n = from.read_until(b'\n', &mut header)?;
        if header[start..].trim_ascii_end() == unknown.as_bytes() {
            header.truncate(start);
            break;
        }
        if n == 0 || header[start..].starts_with(b"SELECT pg_catalog.set_config") {
            break;
        }
    }
    Ok(std::io::Cursor::new(header).chain(from))
}

/// Copies to the end, counting. With `definers`, line by line without the accounts in definitions.
fn copy(from: &mut dyn Read, to: &mut dyn Write, definers: bool, ctl: &Control) -> Result<(), Broken> {
    let mut from = BufReader::with_capacity(256 * 1024, from);
    let mut to = std::io::BufWriter::with_capacity(256 * 1024, to);
    let (mut line, mut definers) = (vec![], definers.then(file::Definers::default));
    loop {
        line.clear();
        let n = if let Some(d) = &mut definers {
            from.read_until(b'\n', &mut line).map_err(|e| Broken::Read(e.to_string()))?;
            to.write_all(&d.line(&line)).map_err(|e| Broken::Write(e.to_string()))?;
            line.len()
        } else {
            let block = from.fill_buf().map_err(|e| Broken::Read(e.to_string()))?;
            to.write_all(block).map_err(|e| Broken::Write(e.to_string()))?;
            let n = block.len();
            from.consume(n);
            n
        };
        ctl.add(n as u64);
        if n == 0 || ctl.stopped() {
            return to.flush().map_err(|e| Broken::Write(e.to_string()));
        }
    }
}

/// Runs `cmd` and keeps what it writes as `target`, if it ends well and `check` accepts it.
fn save(mut cmd: Command, target: &Path, definers: bool, ctl: &Control, check: &dyn Fn(&Path) -> Result<(), String>) -> Result<(), String> {
    let mut part = Part::new(target)?;
    cmd.stdin(Stdio::null()).stdout(Stdio::piped());
    let tool = Running::start(cmd, ctl)?;
    let mut out = lock(&tool.child).stdout.take().ok_or("no output")?;
    let copied = copy(&mut out, &mut part.file, definers, ctl);
    if ctl.stopped() {
        return Err(STOPPED.into());
    }
    if let Err(Broken::Write(e)) = copied {
        return Err(format!("cannot write {}: {e}", target.display()));
    }
    let end = tool.finish();
    if ctl.stopped() {
        return Err(STOPPED.into());
    }
    end?;
    if let Err(Broken::Read(e)) = copied {
        return Err(e);
    }
    check(&part.path)?;
    part.keep()
}

enum Source {
    File(std::fs::File),
    /// ...and a line of its header that the server does not know.
    Tool(Box<Command>, Option<&'static str>),
}

/// Feeds `first` and then `source` to `loader`, which sees a normal end of its input only after the source has ended well.
fn pipe(source: Source, mut loader: Command, first: &str, ctl: &Control) -> Result<(), String> {
    loader.stdin(Stdio::piped()).stdout(Stdio::null());
    // Declared first, so dropped last: however this function ends early, the loader is killed before its input closes.
    let mut input;
    let loader = Running::start(loader, ctl)?;
    input = lock(&loader.child).stdin.take().ok_or("no input")?;
    if let Err(e) = input.write_all(first.as_bytes()) {
        return Err(if ctl.stopped() { STOPPED.into() } else { loader.finish().err().unwrap_or(e.to_string()) });
    }
    let (tool, copied) = match source {
        Source::File(mut f) => (None, copy(&mut f, &mut input, false, ctl)),
        Source::Tool(mut cmd, unknown) => {
            cmd.stdin(Stdio::null()).stdout(Stdio::piped());
            let tool = Running::start(*cmd, ctl)?;
            let mut out = lock(&tool.child).stdout.take().ok_or("no output")?;
            let copied = if let Some(u) = unknown {
                without_setting(out, u).map_err(|e| Broken::Read(e.to_string())).and_then(|mut rest| copy(&mut rest, &mut input, false, ctl))
            } else {
                copy(&mut out, &mut input, false, ctl)
            };
            (Some(tool), copied)
        }
    };
    let read = match copied {
        // It has closed its input: it knows why.
        Err(Broken::Write(e)) if !ctl.stopped() => {
            drop(tool);
            return Err(loader.finish().err().unwrap_or(e));
        }
        Err(Broken::Read(e)) => Err(e),
        _ => tool.map_or(Ok(()), |t| t.finish()),
    };
    if ctl.stopped() {
        return Err(STOPPED.into());
    }
    read?;
    drop(input);
    let end = loader.finish();
    if end.is_err() && ctl.stopped() { Err(STOPPED.into()) } else { end }
}

/// Writes a backup of `db` to the file `to`.
pub fn backup(s: &Server, v: Version, db: &str, to: &Path, ctl: &Control) -> Result<(), String> {
    let t = tools::find(s.engine, v)?;
    let Prepared { cmd, secret: _secret } = command::dump(&t, s, db)?;
    save(cmd, to, s.engine == Engine::MySql, ctl, &|part| file::check(part, s.engine, &t, &|| ctl.stopped()))
}

/// Restores the file `from` into `db`. `prepare` creates or empties the target: it is called once, when the tools are there
/// and the file has been found whole. (PostgreSQL is emptied in the transaction that restores it.)
pub fn restore(s: &Server, v: Version, db: &str, from: &Path, ctl: &Control, prepare: &mut dyn FnMut() -> Result<(), String>) -> Result<(), String> {
    let t = tools::find(s.engine, v)?;
    restore_with(&t, s, v.major, db, from, ctl, prepare)
}

fn restore_with(t: &Tools, s: &Server, server: u32, db: &str, from: &Path, ctl: &Control, prepare: &mut dyn FnMut() -> Result<(), String>) -> Result<(), String> {
    file::inspect(from)?.fits(s.engine, t.mariadb)?;
    file::check(from, s.engine, t, &|| ctl.stopped())?;
    let Prepared { cmd, secret: _secret } = command::load(t, s, db)?;
    let (source, first) = if s.engine == Engine::Postgres {
        // Newer tools write it whatever the server is.
        let unknown = (server < 17).then_some("SET transaction_timeout = 0;");
        (Source::Tool(command::unpack(t, from).into(), unknown), command::CLEAR)
    } else {
        let Prepared { cmd: mut probe, secret: _secret } = command::probe(t, s)?;
        probe.stdin(Stdio::null()).stdout(Stdio::null());
        Running::start(probe, ctl)?.finish()?;
        (Source::File(std::fs::File::open(from).map_err(|e| format!("cannot read {}: {e}", from.display()))?), "")
    };
    if ctl.stopped() {
        return Err(STOPPED.into());
    }
    prepare()?;
    pipe(source, cmd, first, ctl)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::tests::cfg;
    use crate::tools::names;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Self {
            let d = std::env::temp_dir().join(format!("datrix-run-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            Self(d)
        }
        fn has(&self, name: &str) -> bool {
            self.0.join(name).exists()
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sh(script: &str, d: &Dir) -> Command {
        let mut c = Command::new("sh");
        c.arg("-c").arg(script).current_dir(&d.0);
        c
    }

    /// Reads everything, and only when its input ends normally says so: what psql would commit.
    const LOADER: &str = "cat > got && touch committed";

    #[test]
    fn what_the_source_writes_reaches_the_loader() {
        let d = Dir::new("ok");
        let ctl = Control::default();
        pipe(Source::Tool(sh("echo one; echo two", &d).into(), None), sh(LOADER, &d), "", &ctl).unwrap();
        assert_eq!(std::fs::read_to_string(d.0.join("got")).unwrap(), "one\ntwo\n");
        assert!(d.has("committed") && ctl.bytes() == 8);
    }

    #[test]
    fn a_source_that_dies_never_ends_the_loader_normally() {
        let d = Dir::new("dies");
        let e = pipe(Source::Tool(sh("echo half; echo broken >&2; exit 1", &d).into(), None), sh(LOADER, &d), "", &Control::default()).unwrap_err();
        assert!(e.contains("broken"), "{e}");
        std::thread::sleep(Duration::from_millis(200));
        assert!(!d.has("committed"), "the loader took half a backup for a whole one");
    }

    #[test]
    fn a_loader_that_fails_early_ends_the_source_and_says_why() {
        let d = Dir::new("early");
        let start = Instant::now();
        let e = pipe(Source::Tool(sh("exec yes", &d).into(), None), sh("head -c 10 >/dev/null; echo 'ERROR: no such role' >&2; exit 3", &d), "", &Control::default()).unwrap_err();
        assert!(e.contains("no such role"), "{e}");
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    fn stop_soon(ctl: &Arc<Control>) {
        let c = ctl.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            c.stop();
        });
    }

    #[test]
    fn stop_ends_both_and_commits_nothing() {
        for source in ["exec yes", "echo x; exec sleep 60"] {
            let d = Dir::new("stop");
            let ctl = Arc::new(Control::default());
            stop_soon(&ctl);
            let start = Instant::now();
            assert_eq!(pipe(Source::Tool(sh(source, &d).into(), None), sh(LOADER, &d), "", &ctl).unwrap_err(), STOPPED);
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(200));
            assert!(!d.has("committed"));
        }
        // Stopped before it began.
        let d = Dir::new("stopped");
        let ctl = Control::default();
        ctl.stop();
        assert_eq!(pipe(Source::Tool(sh("exec sleep 60", &d).into(), None), sh(LOADER, &d), "", &ctl).unwrap_err(), STOPPED);
    }

    #[test]
    fn a_backup_that_fails_or_is_stopped_leaves_the_old_file() {
        let d = Dir::new("old");
        let old = d.0.join("shop.dump");
        std::fs::write(&old, "old").unwrap();
        let e = save(sh("echo half; echo 'permission denied for table t' >&2; exit 1", &d), &old, false, &Control::default(), &|_| Ok(())).unwrap_err();
        assert!(e.contains("permission denied"), "{e}");
        let ctl = Arc::new(Control::default());
        stop_soon(&ctl);
        assert_eq!(save(sh("exec yes", &d), &old, false, &ctl, &|_| Ok(())).unwrap_err(), STOPPED);
        assert_eq!(save(sh("echo new", &d), &old, false, &Control::default(), &|_| Err("damaged".into())).unwrap_err(), "damaged");
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "old");
        assert!(!d.has("shop.dump.part"));
        save(sh("echo new", &d), &old, false, &Control::default(), &|_| Ok(())).unwrap();
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "new\n");
    }

    #[test]
    fn a_folder_that_cannot_be_written_to_is_an_error() {
        let d = Dir::new("nowhere");
        let e = save(sh("touch ran", &d), &d.0.join("none/shop.dump"), false, &Control::default(), &|_| Ok(())).unwrap_err();
        assert!(e.contains("cannot write"), "{e}");
        assert!(!d.has("ran"));
        // The disk is full.
        #[cfg(target_os = "linux")]
        {
            let e = copy(&mut "x".repeat(1 << 20).as_bytes(), &mut std::fs::File::create("/dev/full").unwrap(), false, &Control::default());
            assert!(matches!(e, Err(Broken::Write(_))));
        }
    }

    #[test]
    fn a_talkative_tool_does_not_block_and_its_last_words_are_kept() {
        let d = Dir::new("loud");
        let e = save(sh("yes noise | head -c 10000000 >&2; echo 'the real reason' >&2; exit 1", &d), &d.0.join("f"), false, &Control::default(), &|_| Ok(())).unwrap_err();
        assert!(e.contains("the real reason") && e.len() < 5000, "{}", e.len());
    }

    #[test]
    fn definers_are_removed_from_a_mysql_backup() {
        let d = Dir::new("definer");
        save(sh("printf 'CREATE DEFINER=`a`@`b` VIEW v\\n(1,\"DEFINER=`a`@`b`\")\\nend'", &d), &d.0.join("f"), true, &Control::default(), &|_| Ok(())).unwrap();
        assert_eq!(std::fs::read_to_string(d.0.join("f")).unwrap(), "CREATE VIEW v\n(1,\"DEFINER=`a`@`b`\")\nend");
    }

    #[test]
    fn the_target_is_not_touched_for_a_file_that_does_not_fit() {
        let d = Dir::new("fit");
        let s = Server::new(&cfg("mysql", &[("tls", "off")])).unwrap();
        let t = Tools { dir: d.0.clone(), names: names(Engine::MySql)[1], major: 8, mariadb: false, client_help: String::new() };
        let mysql = "-- MySQL dump 10.13\n-- Server version\t8.4.13\n-- Dump completed on 2026-12-24 10:37:40\n";
        std::os::unix::fs::symlink("/bin/true", d.0.join("mysql")).unwrap();
        for (text, why) in [
            (mysql.replace("-- Dump completed", "-- Dump"), "incomplete"),
            (mysql.replace("MySQL dump", "MariaDB dump"), "MariaDB"),
            ("SQLite format 3\0".to_string(), "SQLite"),
        ] {
            let f = d.0.join("f");
            std::fs::write(&f, text).unwrap();
            let mut touched = false;
            let e = restore_with(&t, &s, 8, "d", &f, &Control::default(), &mut || {
                touched = true;
                Ok(())
            })
            .unwrap_err();
            assert!(e.contains(why) && !touched, "{e}");
        }
        std::fs::write(d.0.join("f"), mysql).unwrap();
        let e = restore_with(&t, &s, 8, "d", &d.0.join("f"), &Control::default(), &mut || Err("it has changed".into())).unwrap_err();
        assert_eq!(e, "it has changed", "a failed preparation ends it");
        // A tool that cannot log in, where the driver could.
        std::fs::remove_file(d.0.join("mysql")).unwrap();
        std::os::unix::fs::symlink("/bin/false", d.0.join("mysql")).unwrap();
        let mut touched = false;
        let r = restore_with(&t, &s, 8, "d", &d.0.join("f"), &Control::default(), &mut || {
            touched = true;
            Ok(())
        });
        assert!(r.is_err() && !touched, "the target was dropped for a restore that could not start");
    }

    #[test]
    fn a_setting_the_server_does_not_know_is_left_out_of_the_header_only() {
        let d = Dir::new("header");
        let source = "printf 'SET a = 0;\\nSET transaction_timeout = 0;\\nSET b = 0;\\nSET transaction_timeout = 0;\\n'";
        pipe(Source::Tool(sh(source, &d).into(), Some("SET transaction_timeout = 0;")), sh("cat > got", &d), "BEGIN;\n", &Control::default()).unwrap();
        assert_eq!(std::fs::read_to_string(d.0.join("got")).unwrap(), "BEGIN;\nSET a = 0;\nSET b = 0;\nSET transaction_timeout = 0;\n");
    }
}
