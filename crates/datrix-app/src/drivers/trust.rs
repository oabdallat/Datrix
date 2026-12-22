//! Where the driver catalog comes from and whose signature it must carry, fixed when the app is built.

/// Publisher key that must have signed any driver catalog. Release builds set `DATRIX_PUBLISHER_KEY`
/// (the public half of the production key, see docs/RELEASING.md); the fallback is the DEV key.
const DEV_PUBLISHER_KEY: &str = "6d42be61df0f1b8b829790ff5669be6b0d0a09f490073f99fbcbaf2a93f0edbe";

pub(crate) const PUBLISHER_KEY: &str = match option_env!("DATRIX_PUBLISHER_KEY") {
    Some(k) => k,
    None if cfg!(debug_assertions) => DEV_PUBLISHER_KEY,
    None => panic!("release builds need DATRIX_PUBLISHER_KEY (production public key); see docs/RELEASING.md"),
};

const _: () = assert!(cfg!(debug_assertions) || !str_eq(PUBLISHER_KEY, DEV_PUBLISHER_KEY), "release build must not trust the dev signing key");

// An unset CI variable expands to "" (set but empty), which would compile and then reject every download.
const _: () = assert!(is_hex64(PUBLISHER_KEY), "DATRIX_PUBLISHER_KEY must be a 64-character hex public key (is the repo variable set?)");

const _: () = assert!(cfg!(debug_assertions) || option_env!("DATRIX_CATALOG_URL").is_some(), "release builds need DATRIX_CATALOG_URL");

const _: () = assert!(
    match option_env!("DATRIX_CATALOG_URL") {
        Some(u) => starts_with(u, "https://"),
        None => true,
    },
    "DATRIX_CATALOG_URL must be an https:// URL (is the value empty?)"
);

const fn is_hex64(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii_hexdigit() {
            return false;
        }
        i += 1;
    }
    b.len() == 64
}

pub(crate) const fn starts_with(s: &str, prefix: &str) -> bool {
    let (s, p) = (s.as_bytes(), prefix.as_bytes());
    if s.len() < p.len() {
        return false;
    }
    let mut i = 0;
    while i < p.len() {
        if s[i] != p[i] {
            return false;
        }
        i += 1;
    }
    true
}

const fn str_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Where release builds fetch the signed catalog from (`DATRIX_CATALOG_URL` at build time).
const DEFAULT_CATALOG: Option<&str> = option_env!("DATRIX_CATALOG_URL");

/// A runtime `DATRIX_CATALOG` (path or https URL) wins over the compiled-in default.
pub(crate) fn catalog_source() -> Option<String> {
    std::env::var("DATRIX_CATALOG").ok().filter(|s| !s.is_empty()).or_else(|| DEFAULT_CATALOG.map(String::from))
}
