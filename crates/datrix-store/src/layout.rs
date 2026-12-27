//! Folder tree for the connection list. A folder is a `/`-separated path ("Prod/EU"); a connection
//! sits in at most one folder ("" = top level). Kept apart from `connections.json` so connection
//! records stay flat and the keyring keys (by connection name) never change when things are moved.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    pub folders: BTreeSet<String>,
    pub placement: BTreeMap<String, String>,
    /// Shown names of the connections whose own name differs, because another folder had that name first.
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
}

fn parent_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(p, _)| p)
}

fn inside(path: &str, folder: &str) -> bool {
    path == folder || path.strip_prefix(folder).is_some_and(|r| r.starts_with('/'))
}

impl Layout {
    /// Folder of a connection; a placement pointing at a missing folder counts as top level.
    pub fn folder_of(&self, conn: &str) -> &str {
        self.placement.get(conn).map(String::as_str).filter(|f| self.folders.contains(*f)).unwrap_or("")
    }

    /// The name a connection is shown under: unique within its folder, while its own name is unique everywhere.
    pub fn label_of<'a>(&'a self, conn: &'a str) -> &'a str {
        self.labels.get(conn).map_or(conn, String::as_str)
    }

    pub fn set_label(&mut self, conn: &str, label: &str) {
        if conn == label {
            self.labels.remove(conn);
        } else {
            self.labels.insert(conn.to_string(), label.to_string());
        }
    }

    /// Direct child folders of `parent` ("" = top level), sorted case-insensitively.
    pub fn children(&self, parent: &str) -> Vec<&str> {
        let mut v: Vec<&str> = self.folders.iter().map(String::as_str).filter(|f| parent_of(f) == parent).collect();
        v.sort_by_key(|f| f.to_lowercase());
        v
    }

    fn check_name(name: &str) -> Result<&str, String> {
        let name = name.trim();
        if name.is_empty() || name.contains('/') {
            return Err("Folder name must not be empty or contain '/'".into());
        }
        Ok(name)
    }

    fn join(parent: &str, name: &str) -> String {
        if parent.is_empty() { name.to_string() } else { format!("{parent}/{name}") }
    }

    /// Creates `parent/name`; returns the new path.
    pub fn add(&mut self, parent: &str, name: &str) -> Result<String, String> {
        let path = Self::join(parent, Self::check_name(name)?);
        if !parent.is_empty() && !self.folders.contains(parent) {
            return Err("Parent folder no longer exists".into());
        }
        if !self.folders.insert(path.clone()) {
            return Err("A folder with that name already exists here".into());
        }
        Ok(path)
    }

    /// Renames the last path segment, carrying subfolders and connections along.
    pub fn rename(&mut self, path: &str, new_name: &str) -> Result<String, String> {
        let to = Self::join(parent_of(path), Self::check_name(new_name)?);
        self.relocate(path, to)
    }

    /// Moves a folder (with everything in it) under `parent` ("" = top level); returns its new path.
    pub fn move_folder(&mut self, path: &str, parent: &str) -> Result<String, String> {
        if inside(parent, path) {
            return Err("A folder cannot be moved into itself".into());
        }
        if !parent.is_empty() && !self.folders.contains(parent) {
            return Err("Target folder no longer exists".into());
        }
        let last = path.rsplit('/').next().unwrap_or(path);
        self.relocate(path, Self::join(parent, last))
    }

    fn relocate(&mut self, path: &str, to: String) -> Result<String, String> {
        if to == path {
            return Ok(to);
        }
        if self.folders.contains(&to) {
            return Err("A folder with that name already exists there".into());
        }
        let re = |p: &str| if inside(p, path) { format!("{to}{}", &p[path.len()..]) } else { p.to_string() };
        self.folders = self.folders.iter().map(|f| re(f)).collect();
        for v in self.placement.values_mut() {
            *v = re(v);
        }
        Ok(to)
    }

    /// Deletes a folder; its subfolders and connections move up one level (as DBeaver does).
    pub fn delete(&mut self, path: &str) {
        let up = parent_of(path).to_string();
        let lift = |p: &str| -> String {
            // "a/b/c" deleting "a/b" -> "a/c"; the folder itself -> its parent
            let rest = p[path.len()..].trim_start_matches('/');
            if rest.is_empty() { up.clone() } else { Self::join(&up, rest) }
        };
        self.folders = self.folders.iter().filter(|f| *f != path).map(|f| if inside(f, path) { lift(f) } else { f.clone() }).collect();
        for v in self.placement.values_mut() {
            if inside(v, path) {
                *v = lift(v);
            }
        }
    }

    /// Moves a connection into `folder` ("" = top level).
    pub fn place(&mut self, conn: &str, folder: &str) {
        if folder.is_empty() {
            self.placement.remove(conn);
        } else {
            self.placement.insert(conn.to_string(), folder.to_string());
        }
    }

    pub fn rename_conn(&mut self, old: &str, new: &str) {
        self.labels.remove(old);
        if let Some(f) = self.placement.remove(old) {
            self.placement.insert(new.to_string(), f);
        }
    }

    pub fn forget_conn(&mut self, conn: &str) {
        self.labels.remove(conn);
        self.placement.remove(conn);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_nest_rename_and_delete_like_dbeaver() {
        let mut l = Layout::default();
        let prod = l.add("", "Prod").unwrap();
        let eu = l.add(&prod, "EU").unwrap();
        assert_eq!(eu, "Prod/EU");
        assert!(l.add("", "Prod").is_err() && l.add("", "a/b").is_err() && l.add("", " ").is_err() && l.add("Nope", "x").is_err());
        l.place("pg1", "Prod/EU");
        l.place("pg2", "Prod");

        let live = l.rename("Prod", "Live").unwrap();
        assert_eq!((live.as_str(), l.folder_of("pg1"), l.folder_of("pg2")), ("Live", "Live/EU", "Live"));
        assert_eq!(l.children(""), ["Live"]);
        assert_eq!(l.children("Live"), ["Live/EU"]);

        l.add("Live/EU", "DE").unwrap();
        l.place("pg3", "Live/EU/DE");
        l.delete("Live/EU"); // pg1 -> Live, DE -> Live/DE, pg3 follows it
        assert_eq!((l.folder_of("pg1"), l.folder_of("pg3")), ("Live", "Live/DE"));
        assert!(!l.folders.contains("Live/EU") && l.folders.contains("Live/DE"));

        let mv = l.add("", "Misc").unwrap();
        assert_eq!(l.move_folder("Live/DE", &mv).unwrap(), "Misc/DE");
        assert_eq!(l.folder_of("pg3"), "Misc/DE");
        assert!(l.move_folder("Misc", "Misc/DE").is_err());
        assert_eq!(l.move_folder("Misc/DE", "").unwrap(), "DE");
        l.place("pg3", "DE");

        l.rename_conn("pg1", "pg9");
        assert_eq!(l.folder_of("pg9"), "Live");
        l.delete("Live"); // everything lands at top level
        assert_eq!((l.folder_of("pg9"), l.children("")), ("", vec!["DE", "Misc"]));
        assert_eq!(l.folder_of("ghost"), "");
    }
}
