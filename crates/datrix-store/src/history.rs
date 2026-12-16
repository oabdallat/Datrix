//! Query history: one JSON object per line in `history.jsonl`, beside `connections.json`.

use crate::{Result, SecretStore, Store, StoreError};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

/// Statements kept; the oldest go first.
pub const HISTORY_MAX: usize = 5000;
/// Room for long statements: a file over this is cut to the newest entries filling half of it.
const MAX_FILE: u64 = 8 << 20;
/// A longer entry (a pasted bulk INSERT) is refused: a few of them would push out everything else.
const MAX_LINE: usize = 1 << 20;

/// A statement the user ran.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HistoryEntry {
    /// When it started, in Unix milliseconds.
    pub at: u64,
    pub conn: String,
    pub sql: String,
    /// How long it took, in milliseconds.
    pub ms: u64,
    /// Rows returned or affected.
    #[serde(default)]
    pub rows: Option<u64>,
    #[serde(default)]
    pub error: Option<String>,
}

fn io(e: impl std::fmt::Display) -> StoreError {
    StoreError::Io(e.to_string())
}

/// Opens for writing; a new file is for the user's eyes only, since statements can hold passwords and data.
fn open(file: &PathBuf, options: &mut OpenOptions) -> Result<File> {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options.create(true).open(file).map_err(io)
}

impl<S: SecretStore> Store<S> {
    fn history_file(&self) -> PathBuf {
        self.file.with_file_name("history.jsonl")
    }

    fn history_tmp(&self) -> PathBuf {
        self.file.with_file_name("history.jsonl.tmp")
    }

    /// The statements run, newest first. Lines that cannot be read are skipped.
    pub fn history(&self) -> Result<Vec<HistoryEntry>> {
        let raw = match std::fs::read(self.history_file()) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(io(e)),
        };
        let mut all: Vec<HistoryEntry> = raw.split(|b| *b == b'\n').rev().filter_map(|l| serde_json::from_slice(l).ok()).collect();
        if all.len() > HISTORY_MAX {
            all.truncate(HISTORY_MAX);
            let _ = self.write_history(&all); // the next reading tries again
        }
        Ok(all)
    }

    pub fn add_history(&self, e: &HistoryEntry) -> Result<()> {
        let mut line = serde_json::to_vec(e).map_err(io)?;
        line.push(b'\n');
        if line.len() > MAX_LINE {
            return Err(StoreError::Io("the statement is longer than 1 MB".into()));
        }
        let file = self.history_file();
        if let Some(p) = file.parent() {
            std::fs::create_dir_all(p).map_err(io)?;
        }
        let mut f = open(&file, OpenOptions::new().append(true).read(true))?;
        // A line cut short by a crash or a full disk must not take this one with it.
        if f.metadata().map_err(io)?.len() > 0 {
            let mut last = [0];
            f.seek(SeekFrom::End(-1)).and_then(|_| f.read_exact(&mut last)).map_err(io)?;
            if last != *b"\n" {
                line.insert(0, b'\n');
            }
        }
        f.write_all(&line).map_err(io)?;
        // The entry is kept by now: when the file cannot be cut, the next one tries again.
        if f.metadata().is_ok_and(|m| m.len() > MAX_FILE) {
            let mut all = self.history().unwrap_or_default();
            let mut size = 0;
            let fit = all.iter().take_while(|e| {
                size += serde_json::to_vec(e).map_or(0, |l| l.len() as u64);
                size <= MAX_FILE / 2
            });
            all.truncate(fit.count());
            // Nothing read is no reason to leave nothing behind.
            if !all.is_empty() {
                let _ = self.write_history(&all);
            }
        }
        Ok(())
    }

    /// Replaces the file with these entries (newest first).
    // shortcut: a statement another Datrix window adds during the rewrite is lost; lock the file if that matters.
    fn write_history(&self, all: &[HistoryEntry]) -> Result<()> {
        let mut out = vec![];
        for e in all.iter().rev() {
            serde_json::to_writer(&mut out, e).map_err(io)?;
            out.push(b'\n');
        }
        let tmp = self.history_tmp();
        let done = open(&tmp, OpenOptions::new().write(true).truncate(true)).and_then(|mut f| f.write_all(&out).map_err(io)).and_then(|()| std::fs::rename(&tmp, self.history_file()).map_err(io));
        if done.is_err() {
            let _ = std::fs::remove_file(&tmp); // no second copy of the statements
        }
        done
    }

    pub fn clear_history(&self) -> Result<()> {
        // The second one is there when a rewrite was killed half way.
        for file in [self.history_file(), self.history_tmp()] {
            match std::fs::remove_file(file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(e)),
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OsKeyring;

    fn store(name: &str) -> (Store, PathBuf) {
        let dir = std::env::temp_dir().join(format!("datrix-history-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        (Store::new(dir.join("connections.json"), OsKeyring), dir)
    }

    fn entry(n: usize) -> HistoryEntry {
        HistoryEntry { at: n as u64, conn: "prod".into(), sql: format!("SELECT '{n}'\nFROM t"), ms: 5, rows: Some(1), error: None }
    }

    #[test]
    fn entries_come_back_newest_first_until_cleared() {
        let (s, dir) = store("order");
        assert_eq!(s.history().unwrap(), [], "no file yet");
        let failed = HistoryEntry { rows: None, error: Some("no such table".into()), ..entry(2) };
        s.add_history(&entry(1)).unwrap();
        s.add_history(&failed).unwrap();
        assert_eq!(s.history().unwrap(), [failed, entry(1)]);
        s.clear_history().unwrap();
        s.clear_history().unwrap(); // nothing left to clear is fine
        assert_eq!(s.history().unwrap(), []);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn reading_drops_the_oldest_over_the_cap_from_the_file() {
        let (s, dir) = store("cap");
        std::fs::create_dir_all(&dir).unwrap();
        let lines: String = (0..HISTORY_MAX + 3).map(|n| serde_json::to_string(&entry(n)).unwrap() + "\n").collect();
        std::fs::write(dir.join("history.jsonl"), lines).unwrap();
        let all = s.history().unwrap();
        assert_eq!((all.len(), all[0].at, all[HISTORY_MAX - 1].at), (HISTORY_MAX, HISTORY_MAX as u64 + 2, 3));
        assert_eq!(std::fs::read_to_string(dir.join("history.jsonl")).unwrap().lines().count(), HISTORY_MAX);
        assert_eq!(s.history().unwrap(), all, "the rewritten file keeps the order");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_file_never_outgrows_its_size_and_keeps_the_newest() {
        let (s, dir) = store("size");
        let big = |n: usize| HistoryEntry { sql: "x".repeat(MAX_LINE - 200), ..entry(n) };
        for n in 0..12 {
            s.add_history(&big(n)).unwrap();
            assert!(std::fs::metadata(dir.join("history.jsonl")).unwrap().len() <= MAX_FILE);
        }
        assert_eq!(s.history().unwrap()[0].at, 11);
        assert!(s.add_history(&HistoryEntry { sql: "x".repeat(MAX_LINE), ..entry(99) }).is_err(), "one huge statement must not push out the rest");
        assert_eq!(s.history().unwrap()[0].at, 11);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_damaged_line_costs_only_itself() {
        let (s, dir) = store("damaged");
        s.add_history(&entry(1)).unwrap();
        let file = dir.join("history.jsonl");
        let mut raw = std::fs::read(&file).unwrap();
        raw.extend(b"{\"at\":2,\"conn\xff\n");
        std::fs::write(&file, raw).unwrap();
        s.add_history(&entry(3)).unwrap();
        assert_eq!(s.history().unwrap(), [entry(3), entry(1)]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_interrupted_write_does_not_cost_the_next_entry() {
        let (s, dir) = store("torn");
        s.add_history(&entry(1)).unwrap();
        let file = dir.join("history.jsonl");
        let mut raw = std::fs::read(&file).unwrap();
        raw.extend(b"{\"at\":2,\"conn");
        std::fs::write(&file, raw).unwrap();
        s.add_history(&entry(3)).unwrap();
        assert_eq!(s.history().unwrap(), [entry(3), entry(1)]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn no_copy_outlives_clearing_or_a_failed_rewrite() {
        let (s, dir) = store("copy");
        s.add_history(&entry(1)).unwrap();
        let tmp = dir.join("history.jsonl.tmp");
        std::fs::write(&tmp, "left by a crash").unwrap();
        s.clear_history().unwrap();
        assert!(!tmp.exists());
        std::fs::create_dir(dir.join("history.jsonl")).unwrap(); // nothing can be renamed over it
        assert!(s.write_history(&[entry(1)]).is_err());
        assert!(!tmp.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_that_cannot_be_trimmed_is_still_read_and_written() {
        let (s, dir) = store("untrimmed");
        std::fs::create_dir_all(dir.join("history.jsonl.tmp")).unwrap(); // in the way of every rewrite
        let lines: String = (0..HISTORY_MAX + 1).map(|n| serde_json::to_string(&entry(n)).unwrap() + "\n").collect();
        std::fs::write(dir.join("history.jsonl"), lines).unwrap();
        assert_eq!(s.history().unwrap().len(), HISTORY_MAX);
        for n in 0..9 {
            s.add_history(&HistoryEntry { sql: "x".repeat(MAX_LINE - 200), ..entry(n) }).unwrap();
        }
        assert!(std::fs::metadata(dir.join("history.jsonl")).unwrap().len() > MAX_FILE);
        assert_eq!(s.history().unwrap()[0].at, 8);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_the_file() {
        use std::os::unix::fs::PermissionsExt;
        let (s, dir) = store("mode");
        let mode = || std::fs::metadata(dir.join("history.jsonl")).unwrap().permissions().mode() & 0o777;
        s.add_history(&entry(1)).unwrap();
        assert_eq!(mode(), 0o600);
        s.write_history(&[entry(1)]).unwrap();
        assert_eq!(mode(), 0o600, "after a rewrite");
        let _ = std::fs::remove_dir_all(dir);
    }
}
