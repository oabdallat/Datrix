//! The tools' arguments, environment and password files.

use crate::tools::Tools;
use crate::{Engine, Server};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

/// Goes before what `unpack` writes for PostgreSQL: opens the transaction of the whole restore and empties the database in it.
/// `unpack` ends that transaction, as its last act. `psql -1` would commit at the end of its input, also when that end is
/// Datrix being killed. Extensions go first: what belongs to one cannot be dropped by itself. The new `public` gets the owner
/// and rights it has in a new database. (The BEGIN that `unpack` writes too is only worth a warning: hidden.)
pub(crate) const CLEAR: &str = "BEGIN; SET LOCAL client_min_messages = error; DO $$ DECLARE x text; BEGIN \
FOR x IN SELECT extname FROM pg_extension WHERE extnamespace <> 'pg_catalog'::regnamespace LOOP EXECUTE format('DROP EXTENSION IF EXISTS %I CASCADE', x); END LOOP; \
FOR x IN SELECT evtname FROM pg_event_trigger e WHERE NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_event_trigger'::regclass AND d.objid = e.oid AND d.deptype = 'e') LOOP EXECUTE format('DROP EVENT TRIGGER %I', x); END LOOP; \
FOR x IN SELECT nspname FROM pg_namespace n WHERE nspname !~ '^pg_' AND nspname <> 'information_schema' AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_namespace'::regclass AND d.objid = n.oid AND d.deptype = 'e') LOOP EXECUTE format('DROP SCHEMA %I CASCADE', x); END LOOP; \
PERFORM lo_unlink(oid) FROM pg_largeobject_metadata; \
CREATE SCHEMA public; GRANT USAGE ON SCHEMA public TO PUBLIC; \
IF current_setting('server_version_num')::int >= 150000 THEN ALTER SCHEMA public OWNER TO pg_database_owner; ELSE GRANT CREATE ON SCHEMA public TO PUBLIC; END IF; \
END $$;\n";

/// Where Linux and macOS keep the certificates they trust, for tools that do not look there themselves.
const CA_FILES: [&str; 3] = ["/etc/ssl/certs/ca-certificates.crt", "/etc/pki/tls/certs/ca-bundle.crt", "/etc/ssl/cert.pem"];

/// A file only the user can read; it goes when this is dropped.
pub(crate) struct SecretFile(pub(crate) PathBuf);

impl SecretFile {
    fn new(text: &str) -> Result<Self, String> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let now = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!("datrix-{}-{}-{now}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true); // never through a link someone put there
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        let err = |e: std::io::Error| format!("cannot write a temporary file: {e}");
        let mut f = o.open(&path).map_err(err)?;
        let file = Self(path);
        f.write_all(text.as_bytes()).map_err(err)?;
        Ok(file)
    }
}

impl Drop for SecretFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A command ready to run, and the file it reads its password from, which must live as long as it runs.
pub(crate) struct Prepared {
    pub(crate) cmd: Command,
    pub(crate) secret: Option<SecretFile>,
}

/// Writes a backup of `db` to its standard output.
pub(crate) fn dump(t: &Tools, s: &Server, db: &str) -> Result<Prepared, String> {
    dump_with(t, s, db, ca_file())
}

fn dump_with(t: &Tools, s: &Server, db: &str, ca: Option<&Path>) -> Result<Prepared, String> {
    let mut p = connect(t, t.names.dump, s, ca)?;
    match s.engine {
        Engine::Postgres => {
            p.cmd.args(["-Fc", "--no-owner", "--no-acl", "--no-publications", "--no-subscriptions"]).env("PGDATABASE", db);
        }
        Engine::MySql => {
            p.cmd.args(["--single-transaction", "--routines", "--events", "--triggers", "--hex-blob", "--no-tablespaces"]);
            if !t.mariadb {
                p.cmd.arg("--set-gtid-purged=OFF");
                if t.major >= 8 {
                    p.cmd.arg("--column-statistics=0");
                }
            }
            p.cmd.args(["--", db]);
        }
        Engine::Mongo => {
            p.cmd.args([format!("--db={}", mongo_name(db)?).as_str(), "--archive", "--gzip"]);
        }
        Engine::Sqlite | Engine::DuckDb | Engine::Oracle | Engine::Db2 => return Err("no tool is needed".into()),
    }
    Ok(p)
}

/// Restores into `db` what it reads from its standard input: the backup file, or for PostgreSQL what [`unpack`] makes of it.
pub(crate) fn load(t: &Tools, s: &Server, db: &str) -> Result<Prepared, String> {
    let mut p = connect(t, t.names.load, s, ca_file())?;
    match s.engine {
        Engine::Postgres => {
            p.cmd.args(["-X", "-q", "-v", "ON_ERROR_STOP=1", "-f", "-"]).env("PGDATABASE", db);
        }
        Engine::MySql => {
            // Such a file can hold client commands, and one of those runs programs on this computer.
            for (known, arg) in [("--system-command", "--system-command=OFF"), ("--sandbox", "--sandbox")] {
                if t.client_help.contains(known) {
                    p.cmd.arg(arg);
                }
            }
            // Without these it changes line ends and drops comments in routines, and obeys commands such as \\u.
            p.cmd.args(["--binary-mode", "--comments"]).arg(format!("--database={db}"));
        }
        Engine::Mongo => {
            p.cmd.args(["--archive", "--gzip", "--stopOnError", "--nsFrom=$db$.$c$", &format!("--nsTo={}.$c$", mongo_name(db)?)]);
        }
        Engine::Sqlite | Engine::DuckDb | Engine::Oracle | Engine::Db2 => return Err("no tool is needed".into()),
    }
    Ok(p)
}

/// Logs in and changes nothing. For the databases that are dropped before the restore: the tool may be refused where the
/// driver was not.
pub(crate) fn probe(t: &Tools, s: &Server) -> Result<Prepared, String> {
    let mongo = s.engine == Engine::Mongo;
    let mut p = connect(t, if mongo { t.names.dump } else { t.names.load }, s, ca_file())?;
    p.cmd.args(if mongo { &["--db=datrix_probe", "--collection=datrix_probe", "--archive"][..] } else { &["-e", "SELECT 1"] });
    Ok(p)
}

/// PostgreSQL: writes the backup in `file` as SQL to its standard output. Without `-1` it wraps large objects in a transaction
/// of their own, whose COMMIT would end ours halfway.
pub(crate) fn unpack(t: &Tools, file: &Path) -> Command {
    let mut c = t.command("pg_restore");
    c.args(["--no-owner", "--no-acl", "--no-publications", "--no-subscriptions", "--no-tablespaces", "-1", "-f", "-"]).arg(file);
    c
}

/// The tool `name` with where and how to connect.
fn connect(t: &Tools, name: &str, s: &Server, ca: Option<&Path>) -> Result<Prepared, String> {
    let mut cmd = t.command(name);
    let mut secret = None;
    match s.engine {
        Engine::Postgres => {
            // A service or options the user has set for psql could lead to another server.
            cmd.env_remove("PGSERVICE").env_remove("PGOPTIONS").env_remove("PGHOSTADDR");
            cmd.env("PGHOST", &s.host).env("PGPORT", s.port.to_string()).env("PGUSER", &s.user).env("PGPASSWORD", &s.password);
            if s.tls {
                cmd.env("PGSSLMODE", "verify-full").env("PGSSLROOTCERT", ca.unwrap_or(Path::new("system")));
            } else {
                cmd.env("PGSSLMODE", "disable");
            }
        }
        Engine::MySql => {
            // Only this file: ~/.my.cnf and ~/.mylogin.cnf are read later and would win.
            let file = SecretFile::new(&format!("[client]\npassword={}\n", option_value(&s.password)))?;
            cmd.arg(format!("--defaults-file={}", file.0.display())).env("MYSQL_TEST_LOGIN_FILE", file.0.with_extension("none"));
            secret = Some(file);
            cmd.args([format!("--host={}", s.host), format!("--port={}", s.port), format!("--user={}", s.user)]);
            cmd.args(["--protocol=TCP", "--default-character-set=utf8mb4", "--max-allowed-packet=1G"]);
            match (s.tls, t.mariadb, ca) {
                (true, false, None) => return Err("No file of trusted certificates was found on this computer, so the MySQL tools cannot verify the server".into()),
                (true, false, Some(ca)) => cmd.arg("--ssl-mode=VERIFY_IDENTITY").arg(format!("--ssl-ca={}", ca.display())),
                (true, true, ca) => cmd.arg("--ssl-verify-server-cert").args(ca.map(|c| format!("--ssl-ca={}", c.display()))),
                (false, true, _) => cmd.arg("--skip-ssl"),
                (false, false, _) if t.major >= 8 => cmd.args(["--ssl-mode=DISABLED", "--get-server-public-key"]),
                (false, false, _) => cmd.arg("--ssl-mode=DISABLED"),
            };
        }
        Engine::Mongo => {
            let file = SecretFile::new(&format!("uri: \"{}\"\n", mongo_uri(s).replace('\\', "\\\\").replace('"', "\\\"")))?;
            cmd.arg(format!("--config={}", file.0.display()));
            secret = Some(file);
        }
        Engine::Sqlite | Engine::DuckDb | Engine::Oracle | Engine::Db2 => return Err("no tool is needed".into()),
    }
    Ok(Prepared { cmd, secret })
}

fn ca_file() -> Option<&'static Path> {
    CA_FILES.iter().map(Path::new).find(|p| p.is_file())
}

/// A value in a MySQL option file.
fn option_value(v: &str) -> String {
    format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\r', "\\r"))
}

/// The server refuses these characters in a name, and in `--nsTo` some of them are patterns.
fn mongo_name(db: &str) -> Result<&str, String> {
    if db.is_empty() || db.contains(['$', '*', '/', '\\', '"', ' ', '.', '\0']) { Err(format!("'{db}' is not a MongoDB database name")) } else { Ok(db) }
}

fn percent(s: &str) -> String {
    s.bytes().fold(String::new(), |mut out, b| {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
        out
    })
}

/// The connection string for the tools: with the user and password, and without a database, which would clash with `--db`.
/// As in the driver, the user field wins over a user in the connection string, and accounts live in `admin` unless said otherwise.
fn mongo_uri(s: &Server) -> String {
    let given = s.uri.split_once("://");
    let (scheme, rest) = given.unwrap_or(("mongodb", ""));
    let (hosts, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (db, query) = path.split_once('?').unwrap_or((path, ""));
    let (own, hosts) = hosts.rsplit_once('@').map_or((None, hosts), |(a, h)| (Some(a), h));
    let mut options: Vec<String> = query.split('&').filter(|o| !o.is_empty()).map(String::from).collect();
    let mut hosts = hosts.to_string();
    if given.is_none() {
        let host = s.host.trim_matches(['[', ']']);
        hosts = if host.contains(':') { format!("[{host}]:{}", s.port) } else { format!("{host}:{}", s.port) };
        options.push("directConnection=true".into());
        if s.tls {
            options.push("tls=true".into());
        }
    }
    let account = if s.user.is_empty() { own.map(String::from) } else { Some(format!("{}:{}", percent(&s.user), percent(&s.password))) };
    let is_source = |o: &String| o.to_ascii_lowercase().starts_with("authsource=");
    if !s.auth_source.is_empty() {
        options.retain(|o| !is_source(o));
        options.push(format!("authSource={}", percent(&s.auth_source)));
    } else if account.is_some() && !options.iter().any(is_source) {
        options.push(format!("authSource={}", if own.is_some() && !db.is_empty() { db } else { "admin" }));
    }
    let query = if options.is_empty() { String::new() } else { format!("?{}", options.join("&")) };
    format!("{scheme}://{}{hosts}/{query}", account.map(|a| a + "@").unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::cfg;
    use crate::tools::names;
    use std::ffi::OsStr;

    fn tools(engine: Engine, major: u32, mariadb: bool, help: &str) -> Tools {
        Tools { dir: "/t".into(), names: *names(engine).last().unwrap(), major, mariadb, client_help: help.into() }
    }

    fn every() -> Vec<(Tools, Server)> {
        let o = [("password", "s3cret"), ("user", "bob"), ("host", "db.example.com"), ("tls", "off")];
        let uri = [("password", "s3cret"), ("user", "bob"), ("uri", "mongodb://eve:s3cret@h1,h2/shop?replicaSet=r")];
        vec![
            (tools(Engine::Postgres, 19, false, ""), Server::new(&cfg("postgres", &o)).unwrap()),
            (tools(Engine::MySql, 8, false, ""), Server::new(&cfg("mysql", &o)).unwrap()),
            (tools(Engine::MySql, 12, true, ""), Server::new(&cfg("mysql", &o)).unwrap()),
            (tools(Engine::Mongo, 100, false, ""), Server::new(&cfg("mongodb", &o)).unwrap()),
            (tools(Engine::Mongo, 100, false, ""), Server::new(&cfg("mongodb", &uri)).unwrap()),
        ]
    }

    fn args(p: &Prepared) -> Vec<String> {
        p.cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    fn env(p: &Prepared, key: &str) -> Option<String> {
        p.cmd.get_envs().find(|(k, _)| *k == OsStr::new(key)).and_then(|(_, v)| v).map(|v| v.to_string_lossy().into_owned())
    }

    #[test]
    fn passwords_are_never_arguments() {
        for (t, s) in every() {
            for p in [dump(&t, &s, "shop").unwrap(), load(&t, &s, "shop").unwrap()] {
                assert!(!args(&p).iter().any(|a| a.contains("s3cret")), "{:?}", args(&p));
                let file = p.secret.as_ref().map(|f| std::fs::read_to_string(&f.0).unwrap()).unwrap_or_default();
                assert!(file.contains("s3cret") || env(&p, "PGPASSWORD").as_deref() == Some("s3cret"));
            }
        }
    }

    #[test]
    fn the_password_file_is_private_and_short_lived() {
        let f = SecretFile::new("x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&f.0).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let path = f.0.clone();
        drop(f);
        assert!(!path.exists());
    }

    #[test]
    fn odd_database_names_stay_names() {
        for (t, s) in every() {
            for name in ["-x", "a=b", "my-db"] {
                for p in [dump(&t, &s, name).unwrap(), load(&t, &s, name).unwrap()] {
                    let a = args(&p);
                    let after = a.iter().position(|x| x == "--").unwrap_or(a.len());
                    assert!(!a[..after].iter().any(|x| x == name), "read as an option: {a:?}");
                    let named = env(&p, "PGDATABASE").as_deref() == Some(name) || a.iter().any(|x| x == name || x.ends_with(&format!("={name}")) || x.ends_with(&format!("={name}.$c$")));
                    assert!(named, "{a:?}");
                }
            }
        }
        let (t, s) = &every()[0];
        assert_eq!(env(&dump(t, s, "a\"b c").unwrap(), "PGDATABASE").as_deref(), Some("a\"b c"));
        let (t, s) = &every()[3];
        for bad in ["a$b", "a*", "a/b", "a\\b", "a\"b", "a b", "a.b", ""] {
            assert!(dump(t, s, bad).is_err() && load(t, s, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn mysql_tools_read_no_other_settings_and_speak_tcp() {
        for (t, s) in &every()[1..3] {
            for p in [dump(t, s, "shop").unwrap(), load(t, s, "shop").unwrap()] {
                let a = args(&p);
                assert!(a[0].starts_with("--defaults-file="), "it must come first: {a:?}");
                assert!(a.contains(&"--protocol=TCP".into()) && a.contains(&"--host=db.example.com".into()));
                assert!(env(&p, "MYSQL_TEST_LOGIN_FILE").is_some());
            }
        }
    }

    #[test]
    fn a_mysql_password_keeps_its_odd_characters() {
        assert_eq!(option_value("a\"b\\c#d\n"), "\"a\\\"b\\\\c#d\\n\"");
    }

    #[test]
    fn a_backup_file_may_not_run_programs() {
        let s = &every()[1].1;
        assert!(args(&load(&tools(Engine::MySql, 8, false, "  --system-command    Enable"), s, "d").unwrap()).contains(&"--system-command=OFF".into()));
        assert!(args(&load(&tools(Engine::MySql, 12, true, "  --sandbox   Disallow"), s, "d").unwrap()).contains(&"--sandbox".into()));
        assert!(!args(&load(&tools(Engine::MySql, 5, false, ""), s, "d").unwrap()).iter().any(|a| a.starts_with("--system-command")));
    }

    #[test]
    fn a_restore_leaves_the_text_of_routines_alone() {
        for (t, s) in &every()[1..3] {
            let a = args(&load(t, s, "d").unwrap());
            assert!(a.contains(&"--binary-mode".into()) && a.contains(&"--comments".into()), "{a:?}");
        }
    }

    #[test]
    fn a_postgres_restore_does_not_commit_by_itself_or_need_tablespaces() {
        let (t, s) = &every()[0];
        assert!(!args(&load(t, s, "d").unwrap()).contains(&"-1".into()));
        for wanted in ["--no-tablespaces", "-1"] {
            assert!(unpack(t, Path::new("f")).get_args().any(|a| a == wanted));
        }
    }

    #[test]
    fn tls_is_verified_or_off() {
        let on = |d: &str| Server::new(&cfg(d, &[("host", "h")])).unwrap();
        let ca = Some(Path::new("/ca.crt"));
        let pg = dump_with(&tools(Engine::Postgres, 19, false, ""), &on("postgres"), "d", ca).unwrap();
        assert_eq!((env(&pg, "PGSSLMODE").as_deref(), env(&pg, "PGSSLROOTCERT").as_deref()), (Some("verify-full"), Some("/ca.crt")));
        let pg = dump_with(&tools(Engine::Postgres, 19, false, ""), &on("postgres"), "d", None).unwrap();
        assert_eq!(env(&pg, "PGSSLROOTCERT").as_deref(), Some("system"));
        let my = args(&dump_with(&tools(Engine::MySql, 8, false, ""), &on("mysql"), "d", ca).unwrap());
        assert!(my.contains(&"--ssl-mode=VERIFY_IDENTITY".into()) && my.contains(&"--ssl-ca=/ca.crt".into()));
        assert!(dump_with(&tools(Engine::MySql, 8, false, ""), &on("mysql"), "d", None).is_err(), "it cannot verify without a CA file");
        let maria = args(&dump_with(&tools(Engine::MySql, 12, true, ""), &on("mysql"), "d", ca).unwrap());
        assert!(maria.contains(&"--ssl-verify-server-cert".into()) && maria.contains(&"--ssl-ca=/ca.crt".into()));
        assert_eq!(env(&dump(&every()[0].0, &every()[0].1, "d").unwrap(), "PGSSLMODE").as_deref(), Some("disable"));
    }

    #[test]
    fn a_connection_string_keeps_its_options_but_names_no_database() {
        let uri = |o: &[(&str, &str)]| mongo_uri(&Server::new(&cfg("mongodb", o)).unwrap());
        assert_eq!(uri(&[("uri", "mongodb://eve:pw@h1,h2/shop?replicaSet=r")]), "mongodb://eve:pw@h1,h2/?replicaSet=r&authSource=shop");
        assert_eq!(uri(&[("uri", "mongodb+srv://h/shop")]), "mongodb+srv://h/");
        assert_eq!(uri(&[("uri", "mongodb://eve:pw@h/shop?authSource=admin")]), "mongodb://eve:pw@h/?authSource=admin");
        assert_eq!(uri(&[("uri", "mongodb://eve:pw@h/?authSource=x&w=1"), ("user", "bob"), ("password", "p@:/%"), ("auth_source", "y")]), "mongodb://bob:p%40%3A%2F%25@h/?w=1&authSource=y");
        assert_eq!(uri(&[("uri", "mongodb://h/shop"), ("user", "bob"), ("password", "pw")]), "mongodb://bob:pw@h/?authSource=admin");
        assert_eq!(uri(&[("uri", "mongodb://h")]), "mongodb://h/");
        // From the fields.
        assert_eq!(uri(&[("tls", "off")]), "mongodb://localhost:27017/?directConnection=true");
        assert_eq!(uri(&[("host", "::1"), ("user", "bob"), ("password", "pw")]), "mongodb://bob:pw@[::1]:27017/?directConnection=true&tls=true&authSource=admin");
    }
}
