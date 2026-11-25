//! Console commands for one Redis / Valkey key, offered on the sidebar's key menu. Each opens in a tab for the user
//! to review and run (Delete is run by the app after a confirm).

use datrix_core::redis_quote;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    /// Write to the key: set a string, add a hash field, list item, set / sorted-set member or stream entry.
    Add,
    SetTtl,
    RemoveTtl,
    Rename,
    Delete,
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

/// The command for `action` on `key` (of type `kind`). Rename uses RENAMENX, so it never overwrites another key.
pub fn command(action: KeyAction, key: &str, kind: &str) -> String {
    let k = redis_quote(key.as_bytes());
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
        KeyAction::Rename => format!("RENAMENX {k} {}", redis_quote(format!("{key}_renamed").as_bytes())),
        KeyAction::Delete => format!("UNLINK {k}"),
    }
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
        assert_eq!(command(KeyAction::Add, "user:1", "hash"), "HSET \"user:1\" \"field\" \"value\"");
        assert_eq!(command(KeyAction::Delete, "a \"b\"", "string"), "UNLINK \"a \\\"b\\\"\"");
        assert_eq!(command(KeyAction::Rename, "k", "set"), "RENAMENX \"k\" \"k_renamed\"");
        assert!(command(KeyAction::SetTtl, "k", "list").ends_with("EXPIRE \"k\" 3600"));
        assert_eq!(kind_of("zset · ttl 5s"), "zset");
        assert_eq!(KeyAction::Add.label(kind_of("stream")), "Add entry");
        assert_eq!(new_key("user:"), "SET \"user:new\" \"value\"");
    }
}
