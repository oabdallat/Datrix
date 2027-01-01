//! Installs locally built plugin executables the way the installer would, minus the signed catalog.
//!
//!   cargo build -p datrix-jdbc -p datrix-duckdb -p datrix-postgres -p datrix-mysql -p datrix-redis -p datrix-elastic -p datrix-mongodb -p datrix-odbc --bins
//!   cargo run -p datrix-plugins --example dev_install -- target/debug jdbc duckdb postgres mysql redis elastic mongodb odbc
//!
//! Close Datrix first: the copy fails while a plugin is running. Overwrites the installed plugin.
use datrix_plugins::{host::probe, install::Manifest};
use sha2::{Digest, Sha256};
use std::{path::PathBuf, time::Duration};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (dir, ids) = a.split_first().expect("usage: dev_install <build dir> <plugin id>...");
    let plugins = dirs::data_dir().expect("no data dir").join("datrix").join("plugins");
    for id in ids {
        let name = format!("datrix-plugin-{id}{}", std::env::consts::EXE_SUFFIX);
        let dest: PathBuf = plugins.join(id);
        std::fs::create_dir_all(&dest).unwrap();
        let exe = dest.join(&name);
        std::fs::copy(PathBuf::from(dir).join(&name), &exe).unwrap_or_else(|e| panic!("copy {name}: {e}"));
        let (pid, pname, fields) = probe(&exe, Duration::from_secs(15)).unwrap_or_else(|e| panic!("probe {id}: {e}"));
        assert_eq!(&pid, id);
        let sha256 = hex::encode(Sha256::digest(std::fs::read(&exe).unwrap()));
        let m = Manifest { id: pid, name: pname, version: "0.0.1+dev".into(), exe: name, sha256, fields };
        std::fs::write(dest.join("plugin.json"), serde_json::to_vec_pretty(&m).unwrap()).unwrap();
        println!("installed {id} {}", &m.sha256[..12]);
    }
}
