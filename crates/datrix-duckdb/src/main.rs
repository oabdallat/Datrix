// Plugin executable: serves this driver over the Datrix plugin protocol.
fn main() {
    #[cfg(target_os = "linux")]
    limits::give_if_hidden();
    datrix_plugin_api::serve(&datrix_duckdb::DuckDbDriver);
}

/// DuckDB reads its control group's memory and CPU limits whenever it opens a database, and opens none if it may not read
/// them, as in a snap. It skips those files when Slurm's variables tell it the limits.
#[cfg(target_os = "linux")]
mod limits {
    use std::{fs, io::ErrorKind, path::Path};

    pub fn give_if_hidden() {
        if !hidden(&fs::read_to_string("/proc/self/cgroup").unwrap_or_default(), Path::new("/sys/fs/cgroup")) {
            return;
        }
        let Some(memory) = fs::read_to_string("/proc/meminfo").ok().and_then(|m| total(&m)) else { return };
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        // Nothing else runs yet that could read the environment.
        unsafe {
            std::env::set_var("SLURM_MEM_PER_NODE", memory);
            std::env::set_var("SLURM_CPUS_ON_NODE", threads.to_string());
        }
    }

    /// Whether DuckDB would be refused a limit file: its own group's or, where it looks next, the root's.
    fn hidden(groups: &str, root: &Path) -> bool {
        let own = groups.lines().find_map(|l| l.strip_prefix("0::/")).unwrap_or_default();
        [own, ""].iter().any(|g| ["memory.max", "cpu.max"].iter().any(|f| fs::File::open(root.join(g).join(f)).is_err_and(|e| e.kind() == ErrorKind::PermissionDenied)))
    }

    /// The computer's memory in Slurm's notation, where K is 1000 bytes.
    fn total(meminfo: &str) -> Option<String> {
        let kib: u64 = meminfo.lines().find_map(|l| l.strip_prefix("MemTotal:"))?.trim().strip_suffix(" kB")?.parse().ok()?;
        Some(format!("{}K", kib * 1024 / 1000))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::unix::fs::PermissionsExt;

        #[test]
        fn notices_limits_it_may_not_read() {
            let root = std::env::temp_dir().join(format!("datrix-duckdb-limits-{}", std::process::id()));
            let file = root.join("app.slice/memory.max");
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, "max\n").unwrap();
            let groups = "1:cpu:/old\n0::/app.slice\n";
            assert!(!hidden(groups, &root));
            fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
            assert!(hidden(groups, &root));
            assert!(!hidden("", &root));
            fs::remove_dir_all(&root).unwrap();
        }

        #[test]
        fn reads_the_total_memory() {
            assert_eq!(total("MemTotal:        4000000 kB\nMemFree: 1 kB\n").as_deref(), Some("4096000K"));
            assert_eq!(total("MemFree: 1 kB\n"), None);
        }
    }
}
