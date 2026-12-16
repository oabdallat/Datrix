//! The statement around the cursor: its parentheses, the tables it names and the columns they have.

use super::Schema;
use super::tokens::{T, Token};
use crate::queries::sql_words as words;
use datrix_core::{Dialect, TableInfo, TableRef};
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Range = (usize, usize);

/// A table, CTE or subquery in a FROM clause (or the target of INSERT / UPDATE / ALTER).
#[derive(Debug, Clone, Default)]
pub(super) struct Ref {
    pub(super) path: Vec<String>,
    /// How expressions refer to it, spelled as in the statement: the alias, else the table's name.
    pub(super) shown: String,
    pub(super) aliased: bool,
    pub(super) sub: Option<Range>,
    pub(super) cols: Vec<String>,
    /// Token behind it.
    pub(super) end: usize,
}

#[derive(Clone)]
pub(super) struct Cte {
    pub(super) name: String,
    pub(super) cols: Vec<String>,
    pub(super) body: Range,
    /// Its body can read itself.
    pub(super) recursive: bool,
}

/// A column as the statement sees it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Col {
    pub(super) name: String,
    pub(super) ty: String,
    pub(super) pk: bool,
}

pub(super) struct Stmt<'a> {
    pub(super) toks: Vec<Token<'a>>,
    /// Index of the first token behind the cursor.
    pub(super) cur: usize,
    pub(super) schema: &'a Schema<'a>,
    pub(super) missing: std::cell::RefCell<BTreeSet<TableRef>>,
    /// What [`Stmt::outputs`] found, by query: a CTE may be read many times.
    pub(super) known: std::cell::RefCell<BTreeMap<Range, Vec<Col>>>,
}

pub(super) const SET_OPS: [&str; 4] = ["UNION", "INTERSECT", "EXCEPT", "MINUS"];

impl Stmt<'_> {
    /// Index of the parenthesis closing the one at `open` (the end of the statement when it is still open).
    pub(super) fn close(&self, open: usize, end: usize) -> usize {
        let mut depth = 0usize;
        for (i, t) in self.toks[..end].iter().enumerate().skip(open) {
            match t.s {
                "(" => depth += 1,
                ")" => {
                    depth -= 1;
                    if depth == 0 {
                        return i;
                    }
                }
                _ => {}
            }
        }
        end
    }

    /// Indexes of `r`'s own tokens; what stands in parentheses is represented by its `(`.
    pub(super) fn flat(&self, r: Range) -> Vec<usize> {
        let (mut out, mut i) = (vec![], r.0);
        while i < r.1 {
            out.push(i);
            i = if self.toks[i].s == "(" { self.close(i, r.1) + 1 } else { i + 1 };
        }
        out
    }

    /// The part of `r` between UNIONs that holds token position `at`.
    pub(super) fn branch(&self, r: Range, at: usize) -> Range {
        let mut b = r;
        for i in self.flat(r).into_iter().filter(|i| self.toks[*i].any(&SET_OPS)) {
            if i < at {
                b.0 = i + 1;
            } else {
                b.1 = i;
                break;
            }
        }
        b
    }

    /// Open parentheses around the cursor, outermost first.
    pub(super) fn open(&self) -> Vec<usize> {
        let mut v = vec![];
        for (i, t) in self.toks[..self.cur].iter().enumerate() {
            match t.s {
                "(" => v.push(i),
                ")" => drop(v.pop()),
                _ => {}
            }
        }
        v
    }

    /// `a.b.c` starting at `i`: the names, the spelling of the last one, and the index behind it.
    pub(super) fn path(&self, mut i: usize, end: usize) -> Option<(Vec<String>, String, usize)> {
        let (mut names, mut shown) = (vec![], String::new());
        while i < end {
            let t = &self.toks[i];
            if names.is_empty() && t.t == T::Word && t.any(words::NOT_ALIAS) {
                return None;
            }
            names.push(t.ident()?);
            shown = t.s.to_string();
            i += 1;
            if i + 1 < end && self.toks[i].s == "." && i != self.cur {
                i += 1;
            } else {
                break;
            }
        }
        (!names.is_empty()).then_some((names, shown, i))
    }

    pub(super) fn refs(&self, r: Range) -> Vec<Ref> {
        let (mut out, mut from, mut expect) = (vec![], false, false);
        if self.has_own_from(r) {
            return out;
        }
        let mut i = r.0;
        while i < r.1 {
            let (t, prev) = (&self.toks[i], i.checked_sub(1).filter(|p| *p >= r.0).map(|p| &self.toks[p]));
            let after = |w: &[&str]| prev.is_some_and(|p| p.any(w));
            if expect {
                if t.any(&["ONLY", "LATERAL", "IF", "NOT", "EXISTS", "TABLE"]) {
                    i += 1;
                    continue;
                }
                expect = false;
                let mut found = None;
                if t.s == "(" {
                    let close = self.close(i, r.1);
                    if self.toks.get(i + 1).is_some_and(|t| t.any(&["SELECT", "WITH", "VALUES"])) && !(i < self.cur && self.cur <= close) {
                        found = Some(Ref { sub: Some((i + 1, close)), end: (close + 1).min(r.1), ..Default::default() });
                    } else if !(i < self.cur && self.cur <= close) {
                        out.extend(self.refs((i + 1, close))); // FROM (a JOIN b ON ...)
                    }
                    i = (close + 1).min(r.1);
                } else if let Some((path, shown, end)) = self.path(i, r.1) {
                    i = end;
                    found = Some(Ref { path, shown, end, ..Default::default() });
                }
                let Some(mut f) = found else { continue };
                // [AS] alias [(columns)]; the cursor between table and alias means the alias is being typed.
                let mut a = i;
                if a < r.1 && self.toks[a].is("AS") {
                    a += 1;
                }
                if a < r.1
                    && (a != self.cur || !self.toks[a].gap)
                    && matches!(self.toks[a].t, T::Word | T::Quoted)
                    && !(self.toks[a].t == T::Word && self.toks[a].any(words::NOT_ALIAS))
                {
                    (f.shown, f.aliased, f.end) = (self.toks[a].s.to_string(), true, a + 1);
                    i = a + 1;
                    if f.sub.is_some() && i < r.1 && self.toks[i].s == "(" {
                        let close = self.close(i, r.1);
                        f.cols = self.names((i + 1, close));
                        i = (close + 1).min(r.1);
                        f.end = i;
                    }
                }
                if !f.path.is_empty() || f.aliased {
                    out.push(f);
                }
                continue;
            }
            if t.is("FROM") && !self.distinct_from(i) || t.is("JOIN") || t.is("APPLY") || t.is("INTO") || t.is("TABLE") && !after(&["CREATE", "TEMPORARY", "TEMP"]) {
                (from, expect) = (t.is("FROM") || t.is("JOIN"), true);
            } else if t.is("UPDATE") && !after(&["FOR", "DO", "KEY", "THEN", "ON"]) {
                (from, expect) = (true, true);
            } else if t.is("ON") && self.index_on(i)
                || t.is("USING") && !self.toks[r.0].is("CREATE") && self.toks.get(i + 1).is_some_and(|n| n.s != "(" || self.toks[r.0].is("MERGE")) && !after(&[")"])
            {
                expect = true;
            } else if t.s == "," {
                expect = from;
            } else if t.is("SELECT") && i < self.cur {
                (from, out) = (false, vec![]); // INSERT INTO t SELECT: the query does not see `t`
            } else if t.any(&["WHERE", "SELECT", "SET", "VALUES", "GROUP", "ORDER", "HAVING", "LIMIT", "RETURNING"]) {
                from = false;
            }
            i = if t.s == "(" { (self.close(i, r.1) + 1).min(r.1) } else { i + 1 };
        }
        out
    }

    /// The ON at `i` names the table of a CREATE INDEX.
    fn index_on(&self, i: usize) -> bool {
        self.toks[0].is("CREATE") && self.toks[..i].iter().any(|t| t.is("INDEX")) && !self.toks[..i].iter().any(|t| t.any(&["ON", "WHERE"]))
    }

    /// The FROM at `i` belongs to `IS [NOT] DISTINCT FROM`.
    pub(super) fn distinct_from(&self, i: usize) -> bool {
        i >= 2 && self.toks[i - 1].is("DISTINCT") && self.toks[i - 2].any(&["IS", "NOT"])
    }

    /// `r` holds the arguments of a function whose own syntax has a FROM: `EXTRACT(year FROM ts)`.
    pub(super) fn has_own_from(&self, r: Range) -> bool {
        r.0 >= 2 && self.toks[r.0 - 2].any(&["EXTRACT", "SUBSTRING", "TRIM", "OVERLAY"])
    }

    /// The names of a plain `a, b, c` list.
    fn names(&self, r: Range) -> Vec<String> {
        self.flat(r).into_iter().filter_map(|i| self.toks[i].ident()).collect()
    }

    /// `WITH a AS (...), b(x) AS (...)` at the top of `r`.
    pub(super) fn ctes(&self, r: Range) -> Vec<Cte> {
        let mut out = vec![];
        let Some(mut i) = self.flat(r).into_iter().find(|i| self.toks[*i].is("WITH")) else { return out };
        i += 1;
        let keyword = i < r.1 && self.toks[i].is("RECURSIVE");
        if keyword {
            i += 1;
        }
        while i < r.1 {
            let Some(name) = self.toks[i].ident() else { break };
            i += 1;
            let mut cols = vec![];
            if i < r.1 && self.toks[i].s == "(" {
                let close = self.close(i, r.1);
                cols = self.names((i + 1, close));
                i = close + 1;
            }
            while i < r.1 && self.toks[i].any(&["AS", "NOT", "MATERIALIZED"]) {
                i += 1;
            }
            if i >= r.1 || self.toks[i].s != "(" {
                break;
            }
            let close = self.close(i, r.1);
            // SQL Server, Oracle and SQLite need no keyword for it, but a column list is usual.
            let recursive = keyword || (!cols.is_empty() && matches!(self.schema.dialect, Dialect::SqlServer | Dialect::Fetch | Dialect::Ansi));
            out.push(Cte { name, cols, body: (i + 1, close), recursive });
            i = close + 1;
            if i < r.1 && self.toks[i].s == "," {
                i += 1;
            } else {
                break;
            }
        }
        out
    }

    /// The listed table a written name means: the exact name, `public.x` / `dbo.x` for a bare one, or a bare
    /// name in any schema (the user's own tables first).
    pub(super) fn table(&self, path: &[String]) -> Option<&TableInfo> {
        let find = |f: &dyn Fn(&TableRef) -> bool| self.schema.tables.iter().filter(|(t, _)| f(&t.name)).min_by_key(|(_, sys)| *sys).map(|(t, _)| *t);
        let bare = |n: &TableRef, one: &str| n.schema.is_none() && n.name.eq_ignore_ascii_case(one);
        match path {
            // Last: plugins older than DTX-025 send a dotted name unmarked, so it is read as schema and table.
            [one] => find(&|n| bare(n, one))
                .or_else(|| find(&|n| n.name.eq_ignore_ascii_case(one)))
                .or_else(|| find(&|n| n.to_string().eq_ignore_ascii_case(one))),
            [.., schema, one] => {
                let own = |n: &TableRef| n.schema.as_ref().is_some_and(|s| s.eq_ignore_ascii_case(schema)) && n.name.eq_ignore_ascii_case(one);
                find(&own).or_else(|| find(&|n| bare(n, one)))
            }
            [] => None,
        }
    }

    fn table_cols(&self, name: &TableRef) -> Vec<Col> {
        match self.schema.columns.get(name) {
            Some(c) => c.iter().map(|c| Col { name: c.name.clone(), ty: c.data_type.clone(), pk: c.primary_key }).collect(),
            None => {
                self.missing.borrow_mut().insert(name.clone());
                vec![]
            }
        }
    }

    /// Columns a table reference has. `depth` limits nesting.
    pub(super) fn cols(&self, f: &Ref, ctes: &[Cte], depth: usize) -> Vec<Col> {
        let plain = |v: &[String]| v.iter().map(|n| Col { name: n.clone(), ty: String::new(), pk: false }).collect::<Vec<_>>();
        if !f.cols.is_empty() {
            return plain(&f.cols);
        }
        if depth > 64 {
            return vec![];
        }
        if let Some(sub) = f.sub {
            return self.outputs(sub, ctes, depth + 1);
        }
        if let [one] = &f.path[..]
            && let Some(n) = ctes.iter().rposition(|c| c.name.eq_ignore_ascii_case(one))
        {
            // A CTE sees the ones before it. Its own name inside it is the real table, unless it is recursive.
            let c = &ctes[n];
            let seen = if c.recursive { ctes } else { &ctes[..n] };
            return if c.cols.is_empty() { self.outputs(c.body, seen, depth + 1) } else { plain(&c.cols) };
        }
        self.table(&f.path).map(|t| self.table_cols(&t.name)).unwrap_or_default()
    }

    /// Column names a query returns, as far as its select list tells.
    pub(super) fn outputs(&self, r: Range, outer: &[Cte], depth: usize) -> Vec<Col> {
        let r = self.branch(r, r.0);
        if let Some(c) = self.known.borrow().get(&r) {
            return c.clone();
        }
        self.known.borrow_mut().insert(r, vec![]); // a query that reads itself ends here
        let out = self.read_outputs(r, outer, depth);
        self.known.borrow_mut().insert(r, out.clone());
        out
    }

    fn read_outputs(&self, r: Range, outer: &[Cte], depth: usize) -> Vec<Col> {
        let flat = self.flat(r);
        // Outer ones first: the search runs from the back.
        let mut ctes: Vec<Cte> = outer.to_vec();
        ctes.extend(self.ctes(r));
        let Some(s) = flat.iter().position(|i| self.toks[*i].any(&["SELECT", "RETURNING"])) else { return vec![] };
        let list: Vec<usize> = flat[s + 1..].iter().copied().take_while(|i| !self.toks[*i].any(&["FROM", "INTO", "WHERE", "GROUP", "ORDER", "LIMIT"])).collect();
        let refs: Vec<(Ref, Vec<Col>)> = self.refs(r).into_iter().map(|f| (f.clone(), self.cols(&f, &ctes, depth))).collect();
        let mut out = vec![];
        for part in list.split(|i| self.toks[*i].s == ",") {
            let toks: Vec<&Token> = part.iter().map(|i| &self.toks[*i]).filter(|t| !t.any(&["DISTINCT", "ALL"])).collect();
            let Some(tail) = toks.last() else { continue };
            let before = toks.len().checked_sub(2).map(|i| toks[i]);
            let owner = (toks.len() > 2 && before.is_some_and(|t| t.s == ".")).then(|| toks[toks.len() - 3].s);
            let of_owner = |f: &Ref| owner.is_none_or(|o| same(o, &f.shown));
            if tail.s == "*" {
                out.extend(refs.iter().filter(|(f, _)| of_owner(f)).flat_map(|(_, c)| c.clone()));
            } else if before.is_none_or(|b| matches!(b.s, "(" | ".") || b.t != T::Punct)
                && let Some(name) = tail.ident()
                && !tail.is("END")
            {
                let known = refs.iter().filter(|(f, _)| of_owner(f)).flat_map(|(_, c)| c).find(|c| c.name.eq_ignore_ascii_case(&name) && (toks.len() == 1 || owner.is_some()));
                out.push(Col { ty: known.map(|c| c.ty.clone()).unwrap_or_default(), pk: known.is_some_and(|c| c.pk), name });
            }
        }
        // `SELECT *` over a chain of joins would double the list at every step.
        let mut seen = BTreeSet::new();
        out.retain(|c| seen.insert(c.name.clone()));
        out
    }
}

/// The table in `schema.table`. Only the first dot separates: a table's own name may have more.
pub(super) fn last(name: &str) -> &str {
    name.split_once('.').map_or(name, |(_, n)| n)
}

/// Two spellings of one name, quoted or not.
pub(super) fn same(a: &str, b: &str) -> bool {
    let bare = |s: &str| s.trim_matches(['"', '`', '[', ']']).to_lowercase();
    bare(a) == bare(b)
}
