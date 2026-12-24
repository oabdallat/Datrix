//! Backups in Datrix's own form, for products whose own files cannot leave the server: a zip with the content and, last,
//! `manifest.json`. Zip brings a checksum for each entry and an end mark.

use crate::file::{FOREIGN, Part};
use crate::{Engine, STOPPED};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

const MANIFEST: &str = "manifest.json";
const FORMAT: u32 = 1;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Manifest {
    /// Version of this format.
    pub(crate) datrix_backup: u32,
    /// `oracle` or `db2`.
    pub(crate) product: String,
    /// Of the server.
    pub(crate) major: u32,
    pub(crate) schema: String,
    pub(crate) made: String,
    /// Rows of each table.
    pub(crate) rows: BTreeMap<String, u64>,
    /// Objects that worked at the source, as `VIEW V`: they have to work after a restore too.
    pub(crate) valid: Vec<String>,
    /// Objects whose code names the schema itself: it cannot be restored under another name.
    pub(crate) names_itself: Vec<String>,
    /// SHA-256 of an Oracle dump file.
    #[serde(default)]
    pub(crate) sha256: String,
    /// Version of an Oracle server's time zone file; 0: unknown.
    #[serde(default)]
    pub(crate) time_zones: u64,
}

impl Manifest {
    pub(crate) fn new(engine: Engine, major: u32, schema: &str, made: String) -> Self {
        let product = if engine == Engine::Oracle { "oracle" } else { "db2" };
        Self { datrix_backup: FORMAT, product: product.into(), major, schema: schema.into(), made, ..Default::default() }
    }

    pub(crate) fn engine(&self) -> Result<Engine, String> {
        match self.product.as_str() {
            _ if self.datrix_backup > FORMAT => Err("This backup was made by a newer Datrix: update Datrix to restore it.".into()),
            "oracle" => Ok(Engine::Oracle),
            "db2" => Ok(Engine::Db2),
            _ => Err(FOREIGN.into()),
        }
    }

    /// Before anything is touched: is this a backup of `engine` that a server of version `major` can take?
    pub(crate) fn fits(&self, engine: Engine, major: u32) -> Result<(), String> {
        let own = self.engine()?;
        if own != engine {
            return Err(format!("This is a {} backup, and the server is {}", own.name(false), engine.name(false)));
        }
        if self.major > major {
            return Err(format!("The backup is from {} {} and this server is version {major}: it cannot be restored into an older one.", own.name(false), self.major));
        }
        Ok(())
    }
}

/// A backup being written. It takes its name in [`finish`](Self::finish), and goes without that.
pub(crate) struct Writer {
    zip: ZipWriter<File>,
    part: Part,
}

impl Writer {
    pub(crate) fn new(to: &Path) -> Result<Self, String> {
        let part = Part::new(to)?;
        let file = part.file.try_clone().map_err(|e| e.to_string())?;
        Ok(Self { zip: ZipWriter::new(file), part })
    }

    /// Starts the next entry; what is written to it belongs to it until the next one.
    pub(crate) fn entry(&mut self, name: &str) -> Result<&mut dyn Write, String> {
        self.zip.start_file(name, SimpleFileOptions::default().compression_level(Some(3)).large_file(true)).map_err(|e| e.to_string())?;
        Ok(&mut self.zip)
    }

    pub(crate) fn finish(mut self, m: &Manifest) -> Result<(), String> {
        let text = serde_json::to_vec_pretty(m).map_err(|e| e.to_string())?;
        self.entry(MANIFEST)?.write_all(&text).map_err(|e| e.to_string())?;
        self.zip.finish().map_err(|e| e.to_string())?;
        self.part.keep()
    }
}

pub(crate) type Archive = ZipArchive<File>;

pub(crate) fn open(file: &Path) -> Result<Archive, String> {
    let f = File::open(file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    ZipArchive::new(f).map_err(|_| "The backup is not whole: its end is missing or damaged.".into())
}

/// What a backup says about itself. Whether it is whole, [`check`] tells.
pub(crate) fn manifest(file: &Path) -> Result<Manifest, String> {
    let mut zip = open(file)?;
    let entry = zip.by_name(MANIFEST).map_err(|_| FOREIGN.to_string())?;
    let m: Manifest = serde_json::from_reader(std::io::BufReader::new(entry)).map_err(|_| FOREIGN.to_string())?;
    m.engine()?;
    Ok(m)
}

/// Reads the whole backup, so that damage is found before the target is touched.
pub(crate) fn check(file: &Path, stop: &dyn Fn() -> bool) -> Result<Manifest, String> {
    let m = manifest(file)?;
    let mut zip = open(file)?;
    let mut buf = vec![0; 1 << 16];
    for i in 0..zip.len() {
        let mut e = zip.by_index(i).map_err(|e| format!("The backup is damaged: {e}"))?;
        // (The checksum is compared at the end of each entry.)
        while e.read(&mut buf).map_err(|e| format!("The backup is damaged: {e}"))? > 0 {
            if stop() {
                return Err(STOPPED.into());
            }
        }
    }
    Ok(m)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;

    pub(crate) struct Tmp(pub(crate) PathBuf);
    impl Tmp {
        pub(crate) fn new(name: &str) -> Self {
            let d = std::env::temp_dir().join(format!("datrix-archive-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            Self(d)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sample(d: &Tmp, m: &Manifest) -> PathBuf {
        let to = d.0.join("shop.zip");
        let mut w = Writer::new(&to).unwrap();
        w.entry("schema.dmp").unwrap().write_all(&(0..90_000u32).flat_map(|i| i.wrapping_mul(2_654_435_761).to_le_bytes()).collect::<Vec<_>>()).unwrap();
        w.finish(m).unwrap();
        to
    }

    fn shop() -> Manifest {
        Manifest { rows: [("CUST".to_string(), 3)].into(), ..Manifest::new(Engine::Oracle, 23, "SHOP", "2026-12-24 10:00".into()) }
    }

    #[test]
    fn a_backup_says_what_it_is() {
        let d = Tmp::new("says");
        let f = sample(&d, &shop());
        assert_eq!(check(&f, &|| false).unwrap(), shop());
        let i = crate::inspect(&f).unwrap();
        assert_eq!((i.engine, i.major, i.database.as_deref(), i.made.as_deref()), (Engine::Oracle, Some(23), Some("SHOP"), Some("2026-12-24 10:00")));
        assert_eq!(check(&f, &|| true), Err(STOPPED.into()));
        assert!(!d.0.join("shop.zip.part").exists());
    }

    #[test]
    fn a_cut_or_damaged_backup_is_refused() {
        let d = Tmp::new("cut");
        let f = sample(&d, &shop());
        let whole = std::fs::read(&f).unwrap();
        for tenth in 0..10 {
            std::fs::write(&f, &whole[..whole.len() * tenth / 10]).unwrap();
            assert!(check(&f, &|| false).is_err(), "{tenth}/10");
        }
        for at in [whole.len() / 4, whole.len() / 2] {
            let mut bad = whole.clone();
            bad[at] ^= 1;
            std::fs::write(&f, bad).unwrap();
            assert!(check(&f, &|| false).unwrap_err().contains("damaged"), "byte {at}");
        }
    }

    #[test]
    fn other_zips_and_newer_backups_are_refused() {
        let d = Tmp::new("other");
        let f = sample(&d, &Manifest { datrix_backup: 2, ..shop() });
        assert!(crate::inspect(&f).unwrap_err().contains("newer Datrix"));
        let f = sample(&d, &Manifest { product: "word".into(), ..shop() });
        assert_eq!(crate::inspect(&f).unwrap_err(), FOREIGN);
        let mut z = ZipWriter::new(File::create(&f).unwrap());
        z.start_file("a.txt", SimpleFileOptions::default()).unwrap();
        z.finish().unwrap();
        assert_eq!(crate::inspect(&f).unwrap_err(), FOREIGN);
    }

    #[test]
    fn an_unfinished_backup_leaves_nothing_and_keeps_the_older_one() {
        let d = Tmp::new("unfinished");
        let f = sample(&d, &shop());
        let old = std::fs::read(&f).unwrap();
        let mut w = Writer::new(&f).unwrap();
        w.entry("x").unwrap().write_all(b"half").unwrap();
        drop(w);
        assert!(std::fs::read(&f).unwrap() == old && !d.0.join("shop.zip.part").exists());
    }

    #[test]
    fn a_backup_fits_its_own_product_in_the_same_or_a_newer_version() {
        assert!(shop().fits(Engine::Oracle, 23).is_ok() && shop().fits(Engine::Oracle, 26).is_ok());
        assert!(shop().fits(Engine::Oracle, 21).unwrap_err().contains("older"));
        assert!(shop().fits(Engine::Db2, 23).unwrap_err().contains("Oracle backup"));
    }
}
