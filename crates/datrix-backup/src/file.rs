//! Backup files: what one is, whether it is whole, and how a new one takes its name.

use crate::tools::{self, Tools};
use crate::{Engine, STOPPED};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Stdio;

pub(crate) const FOREIGN: &str =
    "This is not a backup Datrix can restore: it takes files made by pg_dump (custom format), mysqldump, mongodump (gzip archive), SQLite databases, and its own backups of Oracle and Db2 schemas.";

/// What a backup file says about itself; `None` where it does not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfo {
    pub engine: Engine,
    /// Made with MariaDB's tools or from a MariaDB server.
    pub mariadb: bool,
    /// Major version of the server it was made from.
    pub major: Option<u32>,
    pub database: Option<String>,
    pub made: Option<String>,
}

impl FileInfo {
    /// An error if this is another product's backup. MySQL's and MariaDB's are not interchangeable.
    pub fn fits(&self, engine: Engine, mariadb: bool) -> Result<(), String> {
        if self.engine == engine && self.mariadb == mariadb {
            return Ok(());
        }
        Err(format!("This is a {} backup, and the server is {}", self.engine.name(self.mariadb), engine.name(mariadb)))
    }
}

fn major(version: &str) -> Option<u32> {
    let digits: String = version.trim_start().chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn open(path: &Path) -> Result<File, String> {
    File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// A quick look at a file, for the restore dialog. Whether it is whole, [`check`] tells.
pub fn inspect(path: &Path) -> Result<FileInfo, String> {
    let mut f = open(path)?;
    let mut head = vec![];
    Read::by_ref(&mut f).take(2048).read_to_end(&mut head).map_err(|e| e.to_string())?;
    let info = |engine| FileInfo { engine, mariadb: false, major: None, database: None, made: None };
    if head.starts_with(b"PGDMP") {
        let list = tools::newest(Engine::Postgres).and_then(|t| t.command("pg_restore").arg("--list").arg(path).stdin(Stdio::null()).output().ok()).unwrap_or_else(empty_output);
        let text = String::from_utf8_lossy(&list.stdout).into_owned();
        let after = |key: &str| text.lines().take(20).find_map(|l| l.split_once(key)).map(|(_, v)| v.trim().to_string());
        return Ok(FileInfo { major: after("Dumped from database version:").as_deref().and_then(major), database: after("dbname:"), made: after("Archive created at"), ..info(Engine::Postgres) });
    }
    if head.starts_with(b"SQLite format 3\0") {
        return Ok(info(Engine::Sqlite));
    }
    // (After a checksum.)
    if head.get(8..12) == Some(b"DUCK") {
        return Ok(info(Engine::DuckDb));
    }
    if head.starts_with(b"PK\x03\x04") {
        let m = crate::archive::manifest(path)?;
        return Ok(FileInfo { major: Some(m.major), database: Some(m.schema.clone()), made: Some(m.made.clone()), ..info(m.engine()?) });
    }
    if head.starts_with(&[0x1f, 0x8b]) {
        let a = Archive::read(&mut BufReader::new(flate2::read::MultiGzDecoder::new(open(path)?)))?;
        return Ok(FileInfo { major: major(&a.server), database: a.databases.into_iter().next(), ..info(Engine::Mongo) });
    }
    let text = String::from_utf8_lossy(&head);
    let maria = text.lines().take(3).any(|l| l.starts_with("-- MariaDB dump"));
    if !maria && !text.lines().take(3).any(|l| l.starts_with("-- MySQL dump")) {
        return Err(FOREIGN.into());
    }
    let server = text.lines().find_map(|l| l.strip_prefix("-- Server version")).unwrap_or_default().to_string();
    let database = text.lines().find_map(|l| l.strip_prefix("-- Host:")?.split_once("Database: ")).map(|(_, d)| d.trim().to_string()).filter(|d| !d.is_empty());
    let made = last_line(&mut f)?.strip_prefix("-- Dump completed on ").map(|m| m.trim().to_string());
    Ok(FileInfo { mariadb: maria || server.contains("MariaDB"), major: major(&server), database, made, ..info(Engine::MySql) })
}

fn empty_output() -> std::process::Output {
    std::process::Output { status: Default::default(), stdout: vec![], stderr: vec![] }
}

fn last_line(f: &mut File) -> Result<String, String> {
    let err = |e: std::io::Error| e.to_string();
    let len = f.seek(SeekFrom::End(0)).map_err(err)?;
    f.seek(SeekFrom::Start(len.saturating_sub(300))).map_err(err)?;
    let mut end = vec![];
    f.read_to_end(&mut end).map_err(err)?;
    Ok(String::from_utf8_lossy(&end).trim_end().lines().last().unwrap_or_default().to_string())
}

/// Reads a whole backup before anything in the target is touched. `stop` ends it early.
pub(crate) fn check(path: &Path, engine: Engine, t: &Tools, stop: &dyn Fn() -> bool) -> Result<(), String> {
    match engine {
        // Its table of contents only: if the rest is damaged, the transaction the restore runs in is undone.
        Engine::Postgres => {
            let out = t.command("pg_restore").arg("--list").arg(path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).output().map_err(|e| format!("cannot run pg_restore: {e}"))?;
            if out.status.success() { Ok(()) } else { Err(format!("The backup file cannot be read: {}", String::from_utf8_lossy(&out.stderr).trim())) }
        }
        Engine::MySql => check_mysql(path, stop),
        Engine::Mongo => check_mongo(path, stop),
        Engine::Sqlite | Engine::DuckDb | Engine::Oracle | Engine::Db2 => Ok(()),
    }
}

fn check_mysql(path: &Path, stop: &dyn Fn() -> bool) -> Result<(), String> {
    let mut f = open(path)?;
    if !last_line(&mut f)?.starts_with("-- Dump completed") {
        return Err("The backup file is incomplete: it does not end with the line mysqldump writes when it is done".into());
    }
    f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut r = BufReader::with_capacity(1 << 20, f);
    let (mut line, mut in_routine) = (vec![], false);
    loop {
        if stop() {
            return Err(STOPPED.into());
        }
        line.clear();
        if r.read_until(b'\n', &mut line).map_err(|e| e.to_string())? == 0 {
            return Ok(());
        }
        let mut words = line.split(u8::is_ascii_whitespace).filter(|w| !w.is_empty()).map(<[u8]>::to_ascii_uppercase);
        let (first, second) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
        if first == b"DELIMITER" {
            in_routine = second != b";";
        }
        // The client would leave the database the user chose. (In rows, line breaks are escaped: none starts like this.)
        let database = second.starts_with(b"DATABASE") || second.starts_with(b"SCHEMA");
        let names_one = matches!(&first[..], b"USE" | b"\\U") || first.starts_with(b"USE`") || (matches!(&first[..], b"CREATE" | b"DROP") && database) || line.starts_with(b"/*!40000 DROP DATABASE");
        if !in_routine && names_one {
            return Err("This backup names its own database (it was made with --databases or --all-databases), so it could overwrite another one than you chose. Restore it with the mysql client.".into());
        }
    }
}

fn check_mongo(path: &Path, stop: &dyn Fn() -> bool) -> Result<(), String> {
    let damaged = |e: String| format!("The backup file is damaged or incomplete: {e}");
    let mut r = BufReader::new(flate2::read::MultiGzDecoder::new(open(path)?));
    let a = Archive::read(&mut r).map_err(damaged)?;
    if a.databases.is_empty() {
        return Err("There are no collections in this backup: its database was empty or does not exist".into());
    }
    if a.databases.len() > 1 {
        return Err(format!("This backup holds {} databases ({}), and Datrix restores one at a time. Restore it with mongorestore.", a.databases.len(), a.databases.into_iter().collect::<Vec<_>>().join(", ")));
    }
    // To the checksum at the end: mongorestore --dryRun does not notice that half a file is missing.
    let mut buf = vec![0; 1 << 20];
    loop {
        if stop() {
            return Err(STOPPED.into());
        }
        if r.read(&mut buf).map_err(|e| damaged(e.to_string()))? == 0 {
            return Ok(());
        }
    }
}

/// The start of a mongodump archive: a magic number, a document about the server, then one per collection.
struct Archive {
    server: String,
    databases: BTreeSet<String>,
}

impl Archive {
    fn read(r: &mut impl Read) -> Result<Self, String> {
        let mut magic = [0; 4];
        r.read_exact(&mut magic).map_err(|e| e.to_string())?;
        if magic != 0x8199_e26d_u32.to_le_bytes() {
            return Err(FOREIGN.into());
        }
        let server = document(r)?.and_then(|d| text_field(&d, "server_version")).unwrap_or_default();
        let mut databases = BTreeSet::new();
        while let Some(d) = document(r)? {
            databases.extend(text_field(&d, "db"));
        }
        Ok(Self { server, databases })
    }
}

/// The next BSON document; None at the mark that ends a list of them.
fn document(r: &mut impl Read) -> Result<Option<Vec<u8>>, String> {
    let mut size = [0; 4];
    r.read_exact(&mut size).map_err(|e| e.to_string())?;
    if size == [0xff; 4] {
        return Ok(None);
    }
    let n = u32::from_le_bytes(size) as usize;
    // Collection options and indexes; the server's own limit for a document is 16 MB.
    if !(5..=48 << 20).contains(&n) {
        return Err("it is not a mongodump archive".into());
    }
    let mut d = vec![0; n - 4];
    r.read_exact(&mut d).map_err(|e| e.to_string())?;
    Ok(Some(d))
}

/// A string at the top of a document (without its size) that has only strings and numbers before it, as these do.
fn text_field(doc: &[u8], key: &str) -> Option<String> {
    let mut rest = doc;
    loop {
        let (&kind, after) = rest.split_first()?;
        let end = after.iter().position(|b| *b == 0)?;
        let (name, value) = (&after[..end], &after[end + 1..]);
        let len = match kind {
            0x02 => 4 + u32::from_le_bytes(value.get(..4)?.try_into().ok()?) as usize,
            0x08 => 1,
            0x10 => 4,
            0x01 | 0x09 | 0x12 => 8,
            _ => return None,
        };
        let v = value.get(..len)?;
        if kind == 0x02 && name == key.as_bytes() {
            return Some(String::from_utf8_lossy(v.get(4..len - 1)?).into_owned());
        }
        rest = &value[len..];
    }
}

/// Follows a MySQL backup line by line, as only the first line of a routine is its definition: the text after it is the user's.
#[derive(Default)]
pub(crate) struct Definers {
    /// Empty for the usual `;`.
    delimiter: Vec<u8>,
    inside: bool,
}

impl Definers {
    pub(crate) fn line<'a>(&mut self, line: &'a [u8]) -> Cow<'a, [u8]> {
        if let Some(d) = line.strip_prefix(b"DELIMITER ") {
            self.delimiter = Some(d.trim_ascii()).filter(|d| *d != b";").unwrap_or_default().to_vec();
            self.inside = false;
            return line.into();
        }
        let out = if self.inside { line.into() } else { strip_definer(line) };
        self.inside = !self.delimiter.is_empty() && !line.trim_ascii_end().ends_with(&self.delimiter);
        out
    }
}

/// A line of a MySQL backup without the account that defined the object: the target may not have it. Only on lines that
/// begin a definition, as rows can hold the same text.
fn strip_definer(line: &[u8]) -> Cow<'_, [u8]> {
    let find = |from: usize, what: &[u8]| line[from..].windows(what.len()).position(|w| w == what).map(|i| from + i);
    let at = if line.starts_with(b"CREATE DEFINER=`") {
        7
    } else if line.starts_with(b"/*!") {
        let Some(at) = find(0, b" DEFINER=`") else { return line.into() };
        at + 1
    } else {
        return line.into();
    };
    // `name`@`host`, where a backtick in a name is doubled.
    let name_end = |from: usize| -> Option<usize> {
        let mut i = from + 1;
        loop {
            match (line.get(i)?, line.get(i + 1)) {
                (b'`', Some(b'`')) => i += 2,
                (b'`', _) => return Some(i + 1),
                _ => i += 1,
            }
        }
    };
    let end = name_end(at + 8).filter(|e| line[*e..].starts_with(b"@`")).and_then(|e| name_end(e + 1));
    let Some(end) = end else { return line.into() };
    let end = if line.get(end) == Some(&b' ') { end + 1 } else { end };
    [&line[..at], &line[end..]].concat().into()
}

/// A backup being written: `<name>.part`, which goes unless it is [kept](Self::keep).
pub(crate) struct Part {
    pub(crate) file: File,
    pub(crate) path: PathBuf,
    target: PathBuf,
    kept: bool,
}

impl Part {
    pub(crate) fn new(target: &Path) -> Result<Self, String> {
        let mut name = target.as_os_str().to_owned();
        name.push(".part");
        let path = PathBuf::from(name);
        let file = File::create(&path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        Ok(Self { file, path, target: target.into(), kept: false })
    }

    /// Gives the finished file its name, in place of an older one.
    pub(crate) fn keep(mut self) -> Result<(), String> {
        let err = |e: std::io::Error| format!("cannot finish {}: {e}", self.target.display());
        self.file.sync_all().map_err(err)?;
        std::fs::rename(&self.path, &self.target).map_err(err)?;
        self.kept = true;
        Ok(())
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        if !self.kept {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const ONE: &[u8] = include_bytes!("../tests/files/one.archive.gz");

    /// A folder of its own for one test, gone when it ends.
    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Self {
            let d = std::env::temp_dir().join(format!("datrix-file-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            Self(d)
        }
        fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let p = self.0.join(name);
            std::fs::write(&p, bytes).unwrap();
            p
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn go() -> impl Fn() -> bool {
        || false
    }

    const MYSQL: &str = "-- MySQL dump 10.13  Distrib 8.4.13, for Linux (x86_64)\n--\n-- Host: localhost    Database: shop\n-- ------\n-- Server version\t8.4.13\n\nINSERT INTO `t` VALUES (1);\n-- Dump completed on 2026-12-24 10:37:40\n";

    #[test]
    fn products_are_told_apart_by_their_content() {
        let d = Dir::new("kinds");
        let i = inspect(&d.file("a", MYSQL.as_bytes())).unwrap();
        assert_eq!((i.engine, i.mariadb, i.major, i.database.as_deref(), i.made.as_deref()), (Engine::MySql, false, Some(8), Some("shop"), Some("2026-12-24 10:37:40")));
        let maria = format!("/*M!999999\\- enable the sandbox mode */ \n{}", MYSQL.replace("MySQL dump 10.13  Distrib 8.4.13", "MariaDB dump 10.20-12.3.4-MariaDB"));
        assert!(inspect(&d.file("b", maria.as_bytes())).unwrap().mariadb);
        let i = inspect(&d.file("c", ONE)).unwrap();
        assert_eq!((i.engine, i.major, i.database.as_deref()), (Engine::Mongo, Some(8), Some("datrix_bk_a")));
        assert_eq!(inspect(&d.file("d", b"SQLite format 3\0...")).unwrap().engine, Engine::Sqlite);
        assert_eq!(inspect(&d.file("duck", b"\x01\x02\x03\x04\x05\x06\x07\x08DUCK\x40")).unwrap().engine, Engine::DuckDb);
        assert_eq!(inspect(&d.file("e", b"PGDMP\x01\x10")).unwrap().engine, Engine::Postgres);
        for other in [&b"hello"[..], b"", b"CREATE TABLE t(a int);\n"] {
            assert!(inspect(&d.file("f", other)).unwrap_err().contains("not a backup Datrix can restore"));
        }
        assert!(inspect(&d.0.join("missing")).is_err());
    }

    #[test]
    fn definers_go_and_rows_stay() {
        let strip = |s: &str| String::from_utf8(strip_definer(s.as_bytes()).into_owned()).unwrap();
        assert_eq!(strip("CREATE DEFINER=`app`@`%` PROCEDURE `p`()\n"), "CREATE PROCEDURE `p`()\n");
        assert_eq!(strip("/*!50013 DEFINER=`app`@`%` SQL SECURITY DEFINER */\n"), "/*!50013 SQL SECURITY DEFINER */\n");
        assert_eq!(strip("/*!50003 CREATE*/ /*!50017 DEFINER=`app`@`%`*/ /*!50003 TRIGGER `t`"), "/*!50003 CREATE*/ /*!50017 */ /*!50003 TRIGGER `t`");
        assert_eq!(strip("CREATE DEFINER=`a``b c`@`h` FUNCTION `f`"), "CREATE FUNCTION `f`");
        for row in ["(1,'DEFINER=`a`@`b` x'),\n", "INSERT INTO `t` VALUES (1,'DEFINER=`a`@`b` x');\n", "CREATE TABLE `DEFINER=x` (\n", "CREATE DEFINER=`broken"] {
            assert_eq!(strip(row), row);
        }
    }

    #[test]
    fn the_body_of_a_routine_is_left_alone() {
        let text = "/*!50013 DEFINER=`a`@`b` SQL SECURITY DEFINER */\nDELIMITER ;;\nCREATE DEFINER=`a`@`b` PROCEDURE `p`()\nSELECT '\nCREATE DEFINER=`a`@`b` x' ;;\nCREATE DEFINER=`a`@`b` PROCEDURE `q`() SELECT 1 ;;\nDELIMITER ;\nCREATE DEFINER=`a`@`b` VIEW v\n";
        let mut d = Definers::default();
        let got: Vec<u8> = text.split_inclusive('\n').flat_map(|l| d.line(l.as_bytes()).into_owned()).collect();
        assert_eq!(
            String::from_utf8(got).unwrap(),
            "/*!50013 SQL SECURITY DEFINER */\nDELIMITER ;;\nCREATE PROCEDURE `p`()\nSELECT '\nCREATE DEFINER=`a`@`b` x' ;;\nCREATE PROCEDURE `q`() SELECT 1 ;;\nDELIMITER ;\nCREATE VIEW v\n"
        );
    }

    #[test]
    fn a_mysql_file_is_whole_and_names_no_database() {
        let d = Dir::new("mysql");
        let check = |s: &str| check_mysql(&d.file("f", s.as_bytes()), &go());
        check(MYSQL).unwrap();
        assert!(check(MYSQL.split("-- Dump completed").next().unwrap()).unwrap_err().contains("incomplete"));
        for bad in ["USE `prod`;\n", "CREATE DATABASE /*!32312 IF NOT EXISTS*/ `prod`;\n", "/*!40000 DROP DATABASE IF EXISTS `prod`*/;\n", "use `prod`;\n", "  USE prod;\n", "\\u prod\n", "create  schema prod;\n", "Drop Schema prod;\n", "USE\tprod;\n"] {
            let e = check(&MYSQL.replace("INSERT", &format!("{bad}INSERT"))).unwrap_err();
            assert!(e.contains("names its own database"), "{bad}: {e}");
        }
        // Rows and the body of a routine may hold that text.
        check(&MYSQL.replace("(1)", "(1,'USE `prod`;'),\n(2,'CREATE DATABASE x')")).unwrap();
        check(&MYSQL.replace("INSERT", "DELIMITER ;;\nCREATE PROCEDURE `p`()\nCREATE DATABASE x ;;\nDELIMITER ;\nINSERT")).unwrap();
        assert_eq!(check_mysql(&d.file("f", MYSQL.as_bytes()), &|| true).unwrap_err(), crate::STOPPED);
    }

    fn gz(bytes: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(vec![], Default::default());
        e.write_all(bytes).unwrap();
        e.finish().unwrap()
    }

    #[test]
    fn a_mongodb_file_is_whole_and_holds_one_database() {
        let d = Dir::new("mongo");
        let check = |b: &[u8]| check_mongo(&d.file("f", b), &go());
        check(ONE).unwrap();
        for cut in [1, 9, 100] {
            assert!(check(&ONE[..ONE.len() - cut]).unwrap_err().contains("damaged"), "cut by {cut}");
        }
        // The same archive with its list of collections written twice, the second time for another database.
        let mut plain = vec![];
        flate2::read::GzDecoder::new(ONE).read_to_end(&mut plain).unwrap();
        let first = 4 + u32::from_le_bytes(plain[4..8].try_into().unwrap()) as usize;
        let size = u32::from_le_bytes(plain[first..first + 4].try_into().unwrap()) as usize;
        let other = String::from_utf8_lossy(&plain[first..first + size]).contains("datrix_bk_a");
        assert!(other);
        let mut doc = plain[first..first + size].to_vec();
        let at = doc.windows(11).position(|w| w == b"datrix_bk_a").unwrap();
        doc[at + 10] = b'b';
        let two = gz(&[&plain[..first + size], &doc, &plain[first + size..]].concat());
        assert!(check(&two).unwrap_err().contains("2 databases"));
        assert!(check(&gz(b"just a zipped text")).is_err());
        let none = gz(&[&plain[..first], &[0xff; 4][..]].concat());
        assert!(check(&none).unwrap_err().contains("no collections"), "restoring it would only empty the target");
    }

    #[test]
    fn a_new_backup_takes_its_name_only_when_it_is_done() {
        let d = Dir::new("part");
        let old = d.file("shop.dump", b"old");
        let mut p = Part::new(&old).unwrap();
        p.file.write_all(b"half").unwrap();
        let part = p.path.clone();
        assert!(part.exists());
        drop(p);
        assert!(!part.exists());
        assert_eq!(std::fs::read(&old).unwrap(), b"old");
        let mut p = Part::new(&old).unwrap();
        p.file.write_all(b"new").unwrap();
        p.keep().unwrap();
        assert!(!part.exists());
        assert_eq!(std::fs::read(&old).unwrap(), b"new");
    }
}
