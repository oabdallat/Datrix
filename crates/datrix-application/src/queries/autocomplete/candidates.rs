//! Collects what could be typed, ranked by how well it fits what was typed so far.

use super::statement::{Col, last};
use super::{Item, Kind, Schema};
use crate::queries::sql_words as words;
use datrix_core::{Dialect, TableRef};
use std::collections::BTreeSet;

pub(super) struct Build<'a> {
    pub(super) d: Dialect,
    /// The typed word, lower case.
    pub(super) typed: String,
    /// The opening quote when the typed name is quoted.
    pub(super) quote: Option<char>,
    pub(super) upper: bool,
    /// A `(` already follows.
    pub(super) paren: bool,
    pub(super) found: Vec<(u8, u8, Item)>,
    pub(super) schema: &'a Schema<'a>,
}

/// How well `name` fits what was typed, lower is better: the whole name, its start, the start of a word in it,
/// the initials of its words (`oi` for `order_items`), or any part.
pub(super) fn fit(name: &str, typed: &str) -> Option<u8> {
    if typed.is_empty() {
        return Some(1);
    }
    let n = name.to_lowercase();
    let last = last(&n);
    if n == typed || last == typed {
        return Some(0);
    }
    if n.starts_with(typed) || last.starts_with(typed) {
        return Some(1);
    }
    let len = typed.chars().count();
    let starts = || {
        let mut p = ' ';
        name.char_indices().filter(move |(_, c)| {
            let start = c.is_alphanumeric() && (!p.is_alphanumeric() || (c.is_uppercase() && p.is_lowercase()));
            p = *c;
            start
        })
    };
    if starts().any(|(i, _)| name[i..].to_lowercase().starts_with(typed)) {
        return Some(2);
    }
    if len >= 2 && starts().flat_map(|(_, c)| c.to_lowercase()).collect::<String>().starts_with(typed) {
        return Some(3);
    }
    (len >= 3 && n.contains(typed)).then_some(4)
}

impl Build<'_> {
    pub(super) fn push(&mut self, rank: Option<u8>, prio: u8, kind: Kind, label: &str, insert: String, detail: &str) {
        if let Some(r) = rank {
            self.found.push((r, prio, Item { kind, label: label.to_string(), insert, detail: detail.to_string() }));
        }
    }

    /// A name as it has to be written: quoted when the user started a quote or the database would misread it.
    pub(super) fn name(&self, s: &str) -> String {
        match self.quote {
            Some('[') => format!("[{}]", s.replace(']', "]]")),
            Some(_) => self.d.quote_ident(s),
            None => quoted(self.d, s),
        }
    }

    /// A table the same way, behind its schema when it has one.
    pub(super) fn table(&self, t: &TableRef) -> String {
        t.parts().map(|p| self.name(p)).collect::<Vec<_>>().join(".")
    }

    pub(super) fn column(&mut self, prio: u8, c: &Col, owner: &str, qualify: bool) {
        let insert = if qualify { format!("{owner}.{}", self.name(&c.name)) } else { self.name(&c.name) };
        let label = if qualify { format!("{owner}.{}", c.name) } else { c.name.clone() };
        let detail = [c.ty.as_str(), if c.pk { "PK" } else { "" }, if qualify { "" } else { owner }].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" \u{b7} ");
        self.push(fit(&c.name, &self.typed), prio, Kind::Column, &label, insert, &detail);
    }

    /// `w` without its own parenthesis where one follows already.
    fn before_paren(&self, w: &str) -> String {
        if self.paren { w.split('(').next().unwrap_or(w).trim_end().to_string() } else { w.to_string() }
    }

    pub(super) fn word(&mut self, prio: u8, w: &str) {
        let hit = self.quote.is_none() && w.to_lowercase().starts_with(&self.typed);
        let rank = if w.len() == self.typed.len() { 0 } else { 1 };
        let w = if self.upper { w.to_string() } else { w.to_lowercase() };
        let insert = self.before_paren(&w);
        self.push(hit.then_some(rank), prio, Kind::Keyword, &w, insert, "");
    }

    pub(super) fn words(&mut self, prio: u8, list: &[&str]) {
        for w in list {
            self.word(prio, w);
        }
    }

    pub(super) fn functions(&mut self, prio: u8) {
        if self.quote.is_some() {
            return;
        }
        for (name, args, about) in words::functions(self.d) {
            if !name.to_lowercase().starts_with(&self.typed) {
                continue;
            }
            // ClickHouse function names are case-sensitive: they stay as they are.
            let n = if self.upper || name.chars().any(char::is_lowercase) { name.to_string() } else { name.to_lowercase() };
            let call = if *args == "-" || self.paren { n.clone() } else if args.is_empty() { format!("{n}()") } else { format!("{n}(") };
            let label = if *args == "-" { n } else { format!("{n}({args})") };
            let rank = if name.len() == self.typed.len() { 0 } else { 1 };
            self.push(Some(rank), prio, Kind::Function, &label, call, about);
        }
    }

    pub(super) fn types(&mut self, prio: u8) {
        for t in words::types(self.d) {
            let hit = self.quote.is_none() && t.to_lowercase().starts_with(&self.typed);
            let shown = if self.upper || self.d == Dialect::ClickHouse { t.to_string() } else { t.to_lowercase() };
            let rank = if t.len() == self.typed.len() { 0 } else { 1 };
            let insert = self.before_paren(&shown);
            self.push(hit.then_some(rank), prio, Kind::Type, &shown, insert, "type");
        }
        self.objects(prio + 1, &["datatype"]);
    }

    /// Tables and views, in `within` only when a schema was typed before the dot.
    pub(super) fn tables(&mut self, prio: u8, within: Option<&str>) {
        let schema = self.schema;
        for (t, sys) in &schema.tables {
            let label = match within {
                Some(s) => match &t.name.schema {
                    Some(own) if own.eq_ignore_ascii_case(s) => t.name.name.clone(),
                    None if s.eq_ignore_ascii_case("public") || s.eq_ignore_ascii_case("main") => t.name.name.clone(),
                    _ => continue,
                },
                None => t.name.to_string(),
            };
            let insert = if within.is_some() { self.name(&t.name.name) } else { self.table(&t.name) };
            let (kind, detail) = if t.is_view { (Kind::View, "view") } else { (Kind::Table, "table") };
            self.push(fit(&label, &self.typed), prio + 2 * u8::from(*sys), kind, &label, insert, if *sys { "system" } else { detail });
        }
    }

    pub(super) fn schemas(&mut self, prio: u8) {
        let schema = self.schema;
        let mut names: BTreeSet<&str> = schema.objects.iter().filter(|o| o.kind == "schema").map(|o| o.name.as_str()).collect();
        names.extend(schema.tables.iter().filter_map(|(t, _)| t.name.schema.as_deref()));
        for s in names {
            let insert = format!("{}.", self.name(s));
            self.push(fit(s, &self.typed), prio, Kind::Schema, s, insert, "schema");
        }
    }

    pub(super) fn objects(&mut self, prio: u8, kinds: &[&str]) {
        let schema = self.schema;
        for o in schema.objects.iter().filter(|o| kinds.contains(&o.kind.as_str())) {
            let name = o.name.split('(').next().unwrap_or(&o.name); // PostgreSQL lists functions with their arguments
            // A MySQL account is a name and a host; the name alone would mean `name`@`%`.
            if self.d == Dialect::MySql && o.kind == "user" {
                let account = if o.detail.is_empty() { o.name.rsplit_once('@') } else { Some((o.name.as_str(), o.detail.as_str())) };
                if let Some((user, host)) = account {
                    let insert = format!("{}@{}", self.d.quote_str(user), self.d.quote_str(host));
                    self.push(fit(user, &self.typed), prio, Kind::Object, &format!("{user}@{host}"), insert, &o.kind);
                    continue;
                }
            }
            let routine = matches!(o.kind.as_str(), "function" | "procedure" | "aggregate");
            // (On DuckDB these are schemas like any other.)
            let usual = self.d != Dialect::DuckDb && (o.schema.eq_ignore_ascii_case("public") || o.schema.eq_ignore_ascii_case("dbo"));
            let own = !o.schema.is_empty() && !usual;
            let mut insert = if own { format!("{}.{}", self.name(&o.schema), self.name(name)) } else { self.name(name) };
            if routine && !self.paren && !(self.d == Dialect::SqlServer && o.kind == "procedure") {
                insert.push('(');
            }
            self.push(fit(name, &self.typed), prio, if routine { Kind::Routine } else { Kind::Object }, &o.name, insert, &o.kind);
        }
    }
}

/// `s` quoted only where the dialect needs it: spaces and the like, reserved words, or letters the database
/// would fold to the other case.
pub(super) fn quoted(d: Dialect, s: &str) -> String {
    let plain = s.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_') && s.chars().all(|c| c.is_alphanumeric() || c == '_' || (c == '$' && d != Dialect::Ansi));
    let folded = match d {
        Dialect::Postgres => s.chars().any(char::is_uppercase),
        Dialect::Fetch => s.chars().any(char::is_lowercase),
        _ => false,
    };
    if plain && !folded && !words::reserved(d, s) { s.to_string() } else { d.quote_ident(s) }
}
