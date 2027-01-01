//! Finds the vendor's tools on this computer.

use crate::{Engine, Version};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// What one product's tools are called. `load` is the one that writes to the server.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Names {
    pub(crate) dump: &'static str,
    pub(crate) load: &'static str,
}

/// Newer names first. (`pg_restore` comes with `psql`.)
pub(crate) fn names(engine: Engine) -> &'static [Names] {
    match engine {
        Engine::Postgres => &[Names { dump: "pg_dump", load: "psql" }],
        Engine::MySql => &[Names { dump: "mariadb-dump", load: "mariadb" }, Names { dump: "mysqldump", load: "mysql" }],
        Engine::Mongo => &[Names { dump: "mongodump", load: "mongorestore" }],
        Engine::Sqlite | Engine::DuckDb | Engine::Oracle | Engine::Db2 => &[],
    }
}

/// One product's tools, all from one folder and so of one version.
#[derive(Debug)]
pub(crate) struct Tools {
    pub(crate) dir: PathBuf,
    pub(crate) names: Names,
    pub(crate) major: u32,
    pub(crate) mariadb: bool,
    /// What the MySQL / MariaDB client says it can do.
    pub(crate) client_help: String,
}

impl Tools {
    pub(crate) fn command(&self, name: &str) -> Command {
        hidden(&self.dir.join(name))
    }
}

/// A command that opens no console window on Windows.
fn hidden(exe: &Path) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(exe);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
    c
}

/// The number after "Ver", "from", "version:" or ")", whichever a tool prints, and whether it is MariaDB's.
fn parse_version(text: &str) -> Option<(u32, bool)> {
    let line = text.lines().find(|l| l.contains(" Ver ") || l.contains(" from ") || l.contains("version:") || l.contains("(PostgreSQL)"))?;
    let mariadb = line.contains("MariaDB");
    // An old MariaDB prints the client's own number first: `Ver 10.19 Distrib 10.6.18-MariaDB`.
    let after = ["Distrib ", " Ver ", " from ", "version:", "(PostgreSQL)"].iter().find_map(|m| line.split_once(m)).map(|(_, r)| r.trim_start())?;
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    Some((digits.parse().ok()?, mariadb))
}

/// The folders a pattern with `*` for (part of) a name stands for.
fn expand(pattern: &str) -> Vec<PathBuf> {
    let Some(star) = pattern.find('*') else {
        let p = PathBuf::from(pattern);
        return if p.is_dir() { vec![p] } else { vec![] };
    };
    let start = pattern[..star].rfind(['/', '\\']).map_or(0, |i| i + 1);
    let end = pattern[star..].find(['/', '\\']).map_or(pattern.len(), |i| star + i);
    let (before, after) = (&pattern[start..star], &pattern[star + 1..end]);
    let Ok(dir) = std::fs::read_dir(&pattern[..start]) else { return vec![] };
    dir.flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.len() >= before.len() + after.len() && n.starts_with(before) && n.ends_with(after))
        .flat_map(|n| expand(&format!("{}{n}{}", &pattern[..start], &pattern[end..])))
        .collect()
}

/// Where installers put these tools without adding them to `PATH`.
fn usual_folders() -> Vec<PathBuf> {
    let mut all: Vec<String> = ["/usr/lib/postgresql/*/bin", "/usr/pgsql-*/bin"].map(String::from).into();
    for brew in ["/opt/homebrew", "/usr/local"] {
        all.extend(["libpq", "postgresql@*", "mysql-client*", "mysql", "mariadb*", "mongodb-database-tools"].map(|n| format!("{brew}/opt/{n}/bin")));
    }
    if cfg!(windows) {
        all = [r"PostgreSQL\*\bin", r"MySQL\*\bin", r"MariaDB*\bin", r"MongoDB\Tools\*\bin"].map(|p| format!(r"C:\Program Files\{p}")).into();
    }
    all.iter().flat_map(|p| expand(p)).collect()
}

fn output(exe: &Path, arg: &str) -> Option<String> {
    let out = hidden(exe).arg(arg).stdin(Stdio::null()).output().ok()?;
    Some(format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

/// Every complete set of `engine`'s tools on this computer.
fn installed(engine: Engine) -> Vec<Tools> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<PathBuf> = std::env::split_paths(&path).chain(usual_folders()).filter(|d| d.is_absolute()).collect();
    let mut found = vec![];
    for dir in dirs {
        for n in names(engine) {
            let exe = |name: &str| dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
            let extra = if engine == Engine::Postgres { "pg_restore" } else { n.load };
            if ![n.dump, n.load, extra].iter().all(|x| exe(x).is_file()) {
                continue;
            }
            let Some((major, mariadb)) = output(&exe(n.dump), "--version").as_deref().and_then(parse_version) else { continue };
            let client_help = if engine == Engine::MySql { output(&exe(n.load), "--help").unwrap_or_default() } else { String::new() };
            found.push(Tools { dir: dir.clone(), names: *n, major, mariadb, client_help });
        }
    }
    found
}

fn choose(found: Vec<Tools>, engine: Engine, server: Version) -> Result<Tools, String> {
    let (product, tool) = match (engine, server.mariadb) {
        (Engine::Postgres, _) => ("PostgreSQL", "pg_dump, pg_restore and psql"),
        (Engine::MySql, false) => ("MySQL", "mysqldump and mysql"),
        (Engine::MySql, true) => ("MariaDB", "mariadb-dump and mariadb"),
        (Engine::Mongo, _) => ("MongoDB", "mongodump and mongorestore"),
        (Engine::Sqlite | Engine::DuckDb | Engine::Oracle | Engine::Db2, _) => return Err("no tool is needed".into()),
    };
    let what = if engine == Engine::Mongo { "Install the MongoDB Database Tools.".to_string() } else { format!("Install the {product} client tools, version {} or newer.", server.major) };
    // MariaDB's tool ends well on a MySQL server, with a backup that MySQL refuses.
    let (family, others): (Vec<_>, Vec<_>) = found.into_iter().partition(|t| engine != Engine::MySql || t.mariadb == server.mariadb);
    let Some(newest) = family.into_iter().rev().max_by_key(|t| t.major) else {
        let other = others.first().map(|t| format!(" The ones here are {}'s, which cannot be used for a {product} server.", if t.mariadb { "MariaDB" } else { "MySQL" }));
        return Err(format!("{product}'s own tools ({tool}) were not found.{} {what}", other.unwrap_or_default()));
    };
    if engine != Engine::Mongo && newest.major < server.major {
        return Err(format!("The server is {product} {}, and the newest tools here ({tool}) are version {}. {what}", server.major, newest.major));
    }
    Ok(newest)
}

/// The newest tools for `engine`, whatever server they suit.
pub(crate) fn newest(engine: Engine) -> Option<Tools> {
    installed(engine).into_iter().rev().max_by_key(|t| t.major)
}

pub(crate) fn find(engine: Engine, server: Version) -> Result<Tools, String> {
    choose(installed(engine), engine, server)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_from_what_the_tools_print() {
        for (text, major, mariadb) in [
            ("pg_dump (PostgreSQL) 19.0 (Debian 19.0-2.pgdg13+1)", 19, false),
            ("pg_dump (PostgreSQL) 20beta1", 20, false),
            ("mysqldump  Ver 8.4.13 for Linux on x86_64 (MySQL Community Server - GPL)", 8, false),
            ("/opt/mysql-9/bin/mysqldump  Ver 8.4.13 for Linux on x86_64 (MySQL Community Server - GPL)", 8, false),
            ("mysqldump: Deprecated program name. It will be removed in a future release, use '/usr/bin/mariadb-dump' instead\nmysqldump from 12.3.4-MariaDB, client 10.20 for Linux (x86_64)", 12, true),
            ("mysqldump  Ver 10.19 Distrib 10.6.18-MariaDB, for debian-linux-gnu (x86_64)", 10, true),
            ("mongodump version: 100.20.1\ngit version: 4a1b", 100, false),
        ] {
            assert_eq!(parse_version(text), Some((major, mariadb)), "{text}");
        }
        assert_eq!(parse_version("command not found"), None);
    }

    #[test]
    fn of_equal_tools_the_first_name_is_used() {
        let t = |i: usize| Tools { dir: "/bin".into(), names: names(Engine::MySql)[i], major: 12, mariadb: true, client_help: String::new() };
        let got = choose(vec![t(0), t(1)], Engine::MySql, Version { major: 11, mariadb: true }).unwrap();
        assert_eq!(got.names.dump, "mariadb-dump", "the old name prints a warning");
    }

    fn tools(list: &[(u32, bool)]) -> Vec<Tools> {
        list.iter().map(|&(major, mariadb)| Tools { dir: format!("/{major}{mariadb}").into(), names: names(Engine::Postgres)[0], major, mariadb, client_help: String::new() }).collect()
    }

    fn v(major: u32, mariadb: bool) -> Version {
        Version { major, mariadb }
    }

    #[test]
    fn postgres_takes_the_newest_and_never_one_older_than_the_server() {
        let got = choose(tools(&[(17, false), (20, false), (19, false)]), Engine::Postgres, v(19, false)).unwrap();
        assert_eq!(got.major, 20);
        let e = choose(tools(&[(17, false)]), Engine::Postgres, v(19, false)).unwrap_err();
        assert!(e.contains("pg_dump") && e.contains("19") && e.contains("17"), "{e}");
        let e = choose(vec![], Engine::Postgres, v(19, false)).unwrap_err();
        assert!(e.contains("pg_dump") && e.contains("not found"), "{e}");
    }

    #[test]
    fn mysql_and_mariadb_tools_are_not_mixed() {
        let both = [(8, false), (12, true)];
        assert!(!choose(tools(&both), Engine::MySql, v(8, false)).unwrap().mariadb);
        assert!(choose(tools(&both), Engine::MySql, v(11, true)).unwrap().mariadb);
        let e = choose(tools(&[(12, true)]), Engine::MySql, v(8, false)).unwrap_err();
        assert!(e.contains("MySQL") && e.contains("MariaDB"), "{e}");
        let e = choose(tools(&[(8, false)]), Engine::MySql, v(11, true)).unwrap_err();
        assert!(e.contains("MariaDB"), "{e}");
        assert!(choose(tools(&[(8, false)]), Engine::MySql, v(9, false)).is_err(), "older than the server");
    }

    #[test]
    fn mongodb_tools_have_versions_of_their_own() {
        assert!(choose(tools(&[(100, false)]), Engine::Mongo, v(8, false)).is_ok());
    }

    #[test]
    fn folders_are_found_by_pattern() {
        let root = std::env::temp_dir().join(format!("datrix-tools-{}", std::process::id()));
        std::fs::create_dir_all(root.join("postgresql/17/bin")).unwrap();
        std::fs::create_dir_all(root.join("postgresql/19/bin")).unwrap();
        let mut got = expand(&format!("{}/postgresql/*/bin", root.display()));
        got.sort();
        assert_eq!(got, [root.join("postgresql/17/bin"), root.join("postgresql/19/bin")]);
        assert!(expand(&format!("{}/none/*/bin", root.display())).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
}
