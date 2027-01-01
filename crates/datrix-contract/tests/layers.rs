//! The dependency rule, enforced: arrows only point inward. See docs/ARCHITECTURE.md.

use std::fs;

/// Workspace crates a crate lists under `[dependencies]` (dev-dependencies are exempt: tests may
/// reach for any adapter).
fn deps(krate: &str) -> Vec<String> {
    let path = format!("{}/../{krate}/Cargo.toml", env!("CARGO_MANIFEST_DIR"));
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut in_deps = false;
    let mut out = vec![];
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_deps = l == "[dependencies]";
        } else if in_deps && l.starts_with("datrix-") {
            out.push(l.split(['=', ' ']).next().unwrap().to_string());
        }
    }
    out
}

fn only(krate: &str, allowed: &[&str]) {
    let got = deps(krate);
    for d in &got {
        assert!(allowed.contains(&d.as_str()), "{krate} must not depend on {d} (allowed: {allowed:?})");
    }
}

#[test]
fn domain_depends_on_nothing() {
    only("datrix-core", &[]);
}

#[test]
fn application_depends_only_on_the_domain() {
    only("datrix-application", &["datrix-core"]);
}

#[test]
fn adapters_depend_only_on_the_domain_or_plugin_api() {
    for c in ["datrix-sqlite", "datrix-duckdb", "datrix-postgres", "datrix-mysql", "datrix-redis", "datrix-elastic", "datrix-mongodb", "datrix-odbc", "datrix-jdbc", "datrix-store"] {
        only(c, &["datrix-core", "datrix-plugin-api"]);
    }
    only("datrix-tunnel", &[]);
    only("datrix-backup", &["datrix-core"]);
    only("datrix-plugins", &["datrix-core", "datrix-plugin-api"]);
}
