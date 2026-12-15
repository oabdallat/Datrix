//! Console commands for one Redis / Valkey key, offered on the sidebar's key menu. Each opens in a tab for the user
//! to review and run (Delete is run by the app after a confirm).

use crate::Result;
use datrix_core::{Connection, redis_quote};

/// TTL of a key that never expires, as Redis says it.
pub const NO_EXPIRY: &str = "-1";

/// Deletes every key of the database, without making the other clients wait.
pub const FLUSH: &str = "FLUSHDB ASYNC";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    /// Write to the key: set a string, add a hash field, list item, set / sorted-set member or stream entry.
    Add,
    SetTtl,
    RemoveTtl,
    Rename,
    Delete,
}

/// The key exactly as the server knows it, quoted for the console: the first argument of the key object's view
/// command (`HGETALL "user:\xff"`). The sidebar name is only a readable (lossy) spelling of keys that are not
/// UTF-8, so commands must not be built from it. None when the command has no quoted argument.
pub fn key_arg(view_cmd: &str) -> Option<&str> {
    let start = view_cmd.find('"')?;
    let b = view_cmd.as_bytes();
    let mut i = start + 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'"' => return Some(&view_cmd[start..=i]),
            _ => i += 1,
        }
    }
    None
}

/// The key's type as the driver reports it at the start of the object's detail (`hash · ttl 30s`).
pub fn kind_of(detail: &str) -> &str {
    detail.split(' ').next().unwrap_or("")
}

impl KeyAction {
    pub fn label(self, kind: &str) -> &'static str {
        match self {
            KeyAction::Add => match kind {
                "string" => "Set value",
                "hash" => "Add field",
                "list" => "Append item",
                "set" | "zset" => "Add member",
                "stream" => "Add entry",
                _ => "Write",
            },
            KeyAction::SetTtl => "Set expiry (TTL)",
            KeyAction::RemoveTtl => "Remove expiry",
            KeyAction::Rename => "Rename",
            KeyAction::Delete => "Delete key",
        }
    }
}

/// When the key expires, from the object's detail (`hash · 46m`): the driver names only keys that do, the rest have
/// what the server's own TTL command answers for them, -1.
pub fn ttl_of(detail: &str) -> &str {
    detail.split_once(" \u{b7} ").map_or(NO_EXPIRY, |(_, ttl)| ttl)
}

/// A key's name without the UUID it ends in (`Settings:<uuid>` -> `Settings`).
pub fn without_id(name: &str) -> &str {
    let uuid = |s: &str| s.len() == 36 && s.bytes().enumerate().all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() });
    match name.rsplit_once(':') {
        Some((head, id)) if !head.is_empty() && uuid(id) => head,
        _ => name,
    }
}

/// A key's name for a tab: as many of its last parts as fit there, without an id at the end.
pub fn short_name(key: &str) -> &str {
    let name = without_id(key);
    let mut ends = std::iter::once(name).chain(name.match_indices(':').map(|(i, _)| &name[i + 1..]));
    // Even the last part alone may be too long.
    ends.find(|s| !s.is_empty() && s.chars().count() <= 24).or_else(|| name.rsplit(':').find(|s| !s.is_empty())).unwrap_or(name)
}

/// The command for `action` on the key `k` (quoted, see [`key_arg`]) of type `kind`. Rename uses RENAMENX, so it
/// never overwrites another key.
pub fn command(action: KeyAction, k: &str, kind: &str) -> String {
    match action {
        KeyAction::Add => match kind {
            "string" => format!("SET {k} \"new value\""),
            "hash" => format!("HSET {k} \"field\" \"value\""),
            "list" => format!("RPUSH {k} \"item\""),
            "set" => format!("SADD {k} \"member\""),
            "zset" => format!("ZADD {k} 1 \"member\""),
            "stream" => format!("XADD {k} * \"field\" \"value\""),
            _ => format!("TYPE {k}"),
        },
        KeyAction::SetTtl => format!("# Seconds until the key expires\nEXPIRE {k} 3600"),
        KeyAction::RemoveTtl => format!("PERSIST {k}"),
        KeyAction::Rename => format!("RENAMENX {k} {}_renamed\"", k.strip_suffix('"').unwrap_or(k)),
        KeyAction::Delete => format!("UNLINK {k}"),
    }
}

/// Runs a key command from the menu (Delete only after a confirm); the count of keys it changed, if the server says.
pub fn run(conn: &mut dyn Connection, cmd: &str) -> Result<Option<u64>> {
    let n = conn.execute(cmd, 1)?.affected;
    Ok(n.filter(|_| cmd != FLUSH)) // it answers OK, not a count
}

/// Goes back to the database the sidebar shows (`db3`): a `SELECT` typed in the console moves the connection, and a
/// key menu must not delete in another database.
pub fn select(conn: &mut dyn Connection, db: &str) -> Result<()> {
    conn.execute(&format!("SELECT {}", db.trim_start_matches("db")), 1)?;
    Ok(())
}

/// A new string key under `prefix` (the key folder's menu).
pub fn new_key(prefix: &str) -> String {
    format!("SET {} \"value\"", redis_quote(format!("{prefix}new").as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_quote_the_key_and_never_overwrite_on_rename() {
        let q = |s: &str| redis_quote(s.as_bytes());
        assert_eq!(command(KeyAction::Add, &q("user:1"), "hash"), "HSET \"user:1\" \"field\" \"value\"");
        assert_eq!(command(KeyAction::Delete, &q("a \"b\""), "string"), "UNLINK \"a \\\"b\\\"\"");
        assert_eq!(command(KeyAction::Rename, &q("k"), "set"), "RENAMENX \"k\" \"k_renamed\"");
        assert!(command(KeyAction::SetTtl, &q("k"), "list").ends_with("EXPIRE \"k\" 3600"));
        // The raw key comes from the view command, escapes and all, never from the lossy sidebar name.
        assert_eq!(key_arg("ZRANGE \"bin:\\xff \\\" x\" 0 999 WITHSCORES"), Some("\"bin:\\xff \\\" x\""));
        assert_eq!(command(KeyAction::Delete, key_arg("GET \"bin:\\xff\"").unwrap(), "string"), "UNLINK \"bin:\\xff\"");
        assert_eq!(key_arg("TYPE k"), None);
        assert_eq!(kind_of("zset · ttl 5s"), "zset");
        assert_eq!(KeyAction::Add.label(kind_of("stream")), "Add entry");
        assert_eq!((ttl_of("string"), ttl_of("string \u{b7} 46m")), ("-1", "46m"));
        assert_eq!(new_key("user:"), "SET \"user:new\" \"value\"");
    }

    #[test]
    fn a_key_is_called_by_the_end_of_its_name_without_the_id() {
        let id = "6f1d2c3b-1111-4222-8333-944455566677";
        assert_eq!(short_name(&format!("app:configuration:MailSettings:{id}")), "MailSettings");
        assert_eq!(short_name("user:1:name"), "user:1:name", "short enough as it is");
        assert_eq!(short_name("some:long:prefix:of:user:17"), "long:prefix:of:user:17");
        assert_eq!((short_name(id), short_name("a:"), short_name("")), (id, "a:", ""));
        assert_eq!(without_id("a:not-a-uuid"), "a:not-a-uuid");
        assert_eq!(without_id(&format!(":{id}")), format!(":{id}"), "a name is never empty");
    }
}
