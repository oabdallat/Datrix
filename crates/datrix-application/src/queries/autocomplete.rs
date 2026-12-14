//! SQL autocomplete. [`complete`] reads the statement around the cursor (clause, tables in scope, aliases, CTEs,
//! subqueries) and offers what fits there: tables after FROM, columns of the tables in use, whole JOINs from the
//! foreign keys, functions, types and keywords. It never asks the database: tables whose columns it would need
//! are named in [`Completion::missing`] so the caller can load them.

use super::sql_words as words;
use datrix_core::{ColumnInfo, DbObject, Dialect, ForeignKey, TableInfo};
use std::collections::{BTreeMap, BTreeSet};

/// Longest list returned.
const MAX: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Join,
    Column,
    Alias,
    Table,
    View,
    Schema,
    Routine,
    Object,
    Function,
    Type,
    Keyword,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub kind: Kind,
    /// What the list shows and what typing is matched against.
    pub label: String,
    /// What replaces the typed word.
    pub insert: String,
    /// Type, table or description, shown beside the label.
    pub detail: String,
}

/// What is known about the connected database.
pub struct Schema<'a> {
    pub dialect: Dialect,
    /// Tables and views, and whether each belongs to the server itself (listed last).
    pub tables: Vec<(&'a TableInfo, bool)>,
    /// Columns read so far, by table name.
    pub columns: &'a BTreeMap<String, Vec<ColumnInfo>>,
    pub fks: &'a [ForeignKey],
    pub objects: &'a [DbObject],
}

#[derive(Debug, Default)]
pub struct Completion {
    /// Byte range of the text an accepted item replaces.
    pub start: usize,
    pub end: usize,
    pub items: Vec<Item>,
    /// The first item is a likely choice, so Enter may take it. False where a new name (an alias) may be typed.
    pub preselect: bool,
    /// Worth showing before a letter is typed.
    pub auto: bool,
    /// Tables in use whose columns are not in [`Schema::columns`] yet.
    pub missing: Vec<String>,
    /// Foreign keys would add JOIN suggestions here.
    pub wants_fks: bool,
}

// ---- tokens -------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum T {
    Word,
    /// `"x"`, `` `x` `` or `[x]`, with its quotes.
    Quoted,
    /// A string or a number.
    Literal,
    Punct,
    /// Ends a statement: `;`, a `$$` around a routine body, `GO`.
    Sep,
}

#[derive(Debug, Clone, Copy)]
struct Token<'a> {
    t: T,
    s: &'a str,
    at: usize,
    /// An empty line stands before it.
    gap: bool,
}

/// What the text ends in.
#[derive(PartialEq)]
enum End {
    Code,
    /// Inside a string or comment.
    Text,
    /// Inside a quoted identifier that starts here.
    Quoted(usize),
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$' | '@' | '#')
}

/// Tokens of `sql[from..to]`; `at` is relative to `sql`.
fn lex(sql: &str, from: usize, to: usize, d: Dialect) -> (Vec<Token<'_>>, End) {
    let (b, mut i, mut out, mut end) = (&sql.as_bytes()[..to], from, vec![], End::Code);
    let backslash = matches!(d, Dialect::MySql | Dialect::ClickHouse);
    let mut code_end = from;
    while i < to {
        let c = sql[i..to].chars().next().unwrap_or(' ');
        let start = i;
        // Runs to the closing quote; a doubled one is an escape. None when it never closes.
        let quoted = |close: u8| -> Option<usize> {
            let mut j = start + 1;
            while j < to {
                if b[j] == b'\\' && backslash {
                    j += 1;
                } else if b[j] == close {
                    if b.get(j + 1) != Some(&close) {
                        return Some(j + 1);
                    }
                    j += 1;
                }
                j += 1;
            }
            None
        };
        let t = match c {
            _ if c.is_whitespace() => {
                i += c.len_utf8();
                continue;
            }
            '-' | '#' if sql[i..to].starts_with("--") || (c == '#' && d == Dialect::MySql) => {
                match sql[i..to].find('\n') {
                    Some(n) => i += n,
                    None => return (out, End::Text),
                }
                continue;
            }
            '/' if sql[i..to].starts_with("/*") => {
                match sql[i + 2..to].find("*/") {
                    Some(n) => i += n + 4,
                    None => return (out, End::Text),
                }
                continue;
            }
            '\'' => match quoted(b'\'') {
                Some(e) => {
                    i = e;
                    T::Literal
                }
                None => return (out, End::Text),
            },
            '"' | '`' | '[' if c != '[' || d == Dialect::SqlServer => {
                let text = c == '"' && d == Dialect::MySql;
                match quoted(if c == '[' { b']' } else { c as u8 }) {
                    Some(e) => {
                        i = e;
                        if text { T::Literal } else { T::Quoted }
                    }
                    None => {
                        end = if text { End::Text } else { End::Quoted(start) };
                        break;
                    }
                }
            }
            '$' => {
                let tag = sql[i + 1..to].find(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|n| b[i + 1 + n] == b'$');
                match tag {
                    // shortcut: a routine body is read as statements of its own, so an apostrophe in its text (not in a
                    // comment or string) hides what follows; lex bodies apart if that ever bites.
                    Some(n) if !b[i + 1].is_ascii_digit() => {
                        i += n + 2;
                        T::Sep
                    }
                    _ => {
                        i += 1;
                        while i < to && b[i].is_ascii_digit() {
                            i += 1;
                        }
                        T::Literal
                    }
                }
            }
            ';' => {
                i += 1;
                T::Sep
            }
            _ if c.is_ascii_digit() => {
                while i < to && (b[i].is_ascii_alphanumeric() || b[i] == b'.') {
                    i += 1;
                }
                T::Literal
            }
            _ if word_char(c) => {
                i += sql[i..to].find(|c| !word_char(c)).unwrap_or(to - i);
                if d == Dialect::SqlServer && sql[start..i].eq_ignore_ascii_case("go") { T::Sep } else { T::Word }
            }
            _ => {
                i += c.len_utf8();
                T::Punct
            }
        };
        out.push(Token { t, s: &sql[start..i], at: start, gap: blank_line(&sql[code_end..start]) });
        code_end = i;
    }
    (out, end)
}

fn blank_line(between: &str) -> bool {
    let mut lines = between.split('\n').skip(1).peekable();
    while let Some(l) = lines.next() {
        if l.trim().is_empty() && lines.peek().is_some() {
            return true;
        }
    }
    false
}

impl Token<'_> {
    fn is(&self, word: &str) -> bool {
        self.t != T::Quoted && self.s.eq_ignore_ascii_case(word)
    }
    fn any(&self, list: &[&str]) -> bool {
        list.iter().any(|w| self.is(w))
    }
    /// The name this token can be, without its quotes.
    fn ident(&self) -> Option<String> {
        match self.t {
            T::Word => Some(self.s.to_string()),
            T::Quoted => {
                let q = &self.s[self.s.len() - 1..];
                Some(self.s[1..self.s.len() - 1].replace(&q.repeat(2), q))
            }
            _ => None,
        }
    }
}

/// A statement starts at `t` although the one before has no `;`: it begins a new paragraph with a verb that
/// cannot continue what came before.
fn new_paragraph(before: &[Token], t: &Token) -> bool {
    t.gap
        && t.any(&["SELECT", "INSERT", "UPDATE", "DELETE", "WITH", "CREATE", "ALTER", "DROP", "TRUNCATE", "EXPLAIN"])
        && before.last().is_none_or(|p| !p.any(&["AS", "ALL", "UNION", "EXCEPT", "INTERSECT", "MINUS", "EXPLAIN", "ANALYZE", "(", ",", "BEGIN", "THEN", "DO"]) && !(p.s == ")" && awaits_query(before)))
}

/// The closing parenthesis `toks` end in leaves the statement unfinished: `WITH x AS (...)`, `INSERT INTO t (...)`
/// and `EXPLAIN (...)` go on with a query.
fn awaits_query(toks: &[Token]) -> bool {
    let mut depth = 0usize;
    for (i, t) in toks.iter().enumerate().rev() {
        match t.s {
            ")" => depth += 1,
            "(" => {
                depth -= 1;
                if depth == 0 {
                    let mut head = &toks[..i];
                    if head.last().is_some_and(|t| t.any(&["AS", "MATERIALIZED", "EXPLAIN"])) {
                        return true;
                    }
                    while let [rest @ .., dot, _] = head
                        && dot.s == "."
                    {
                        head = rest;
                    }
                    return matches!(head, [.., into, _] if into.is("INTO"));
                }
            }
            _ => {}
        }
    }
    false
}

// ---- the statement ------------------------------------------------------------------------------

type Range = (usize, usize);

/// A table, CTE or subquery in a FROM clause (or the target of INSERT / UPDATE / ALTER).
#[derive(Debug, Clone, Default)]
struct Ref {
    path: Vec<String>,
    /// How expressions refer to it, spelled as in the statement: the alias, else the table's name.
    shown: String,
    aliased: bool,
    sub: Option<Range>,
    cols: Vec<String>,
    /// Token behind it.
    end: usize,
}

#[derive(Clone)]
struct Cte {
    name: String,
    cols: Vec<String>,
    body: Range,
    /// Its body can read itself.
    recursive: bool,
}

/// A column as the statement sees it.
#[derive(Debug, Clone, PartialEq)]
struct Col {
    name: String,
    ty: String,
    pk: bool,
}

struct Stmt<'a> {
    toks: Vec<Token<'a>>,
    /// Index of the first token behind the cursor.
    cur: usize,
    schema: &'a Schema<'a>,
    missing: std::cell::RefCell<BTreeSet<String>>,
    /// What [`Stmt::outputs`] found, by query: a CTE may be read many times.
    known: std::cell::RefCell<BTreeMap<Range, Vec<Col>>>,
}

const SET_OPS: [&str; 4] = ["UNION", "INTERSECT", "EXCEPT", "MINUS"];

impl Stmt<'_> {
    /// Index of the parenthesis closing the one at `open` (the end of the statement when it is still open).
    fn close(&self, open: usize, end: usize) -> usize {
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
    fn flat(&self, r: Range) -> Vec<usize> {
        let (mut out, mut i) = (vec![], r.0);
        while i < r.1 {
            out.push(i);
            i = if self.toks[i].s == "(" { self.close(i, r.1) + 1 } else { i + 1 };
        }
        out
    }

    /// The part of `r` between UNIONs that holds token position `at`.
    fn branch(&self, r: Range, at: usize) -> Range {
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
    fn open(&self) -> Vec<usize> {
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
    fn path(&self, mut i: usize, end: usize) -> Option<(Vec<String>, String, usize)> {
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

    fn refs(&self, r: Range) -> Vec<Ref> {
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
    fn distinct_from(&self, i: usize) -> bool {
        i >= 2 && self.toks[i - 1].is("DISTINCT") && self.toks[i - 2].any(&["IS", "NOT"])
    }

    /// `r` holds the arguments of a function whose own syntax has a FROM: `EXTRACT(year FROM ts)`.
    fn has_own_from(&self, r: Range) -> bool {
        r.0 >= 2 && self.toks[r.0 - 2].any(&["EXTRACT", "SUBSTRING", "TRIM", "OVERLAY"])
    }

    /// The names of a plain `a, b, c` list.
    fn names(&self, r: Range) -> Vec<String> {
        self.flat(r).into_iter().filter_map(|i| self.toks[i].ident()).collect()
    }

    /// `WITH a AS (...), b(x) AS (...)` at the top of `r`.
    fn ctes(&self, r: Range) -> Vec<Cte> {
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
    fn table(&self, path: &[String]) -> Option<&TableInfo> {
        let full = path.join(".");
        let find = |f: &dyn Fn(&str) -> bool| self.schema.tables.iter().filter(|(t, _)| f(&t.name)).min_by_key(|(_, sys)| *sys).map(|(t, _)| *t);
        find(&|n| n.eq_ignore_ascii_case(&full)).or_else(|| match path {
            [one] => find(&|n| last(n).eq_ignore_ascii_case(one)),
            [.., schema, one] => {
                let two = format!("{schema}.{one}");
                find(&|n| n.eq_ignore_ascii_case(&two) || (!n.contains('.') && n.eq_ignore_ascii_case(one)))
            }
            [] => None,
        })
    }

    fn table_cols(&self, name: &str) -> Vec<Col> {
        match self.schema.columns.get(name) {
            Some(c) => c.iter().map(|c| Col { name: c.name.clone(), ty: c.data_type.clone(), pk: c.primary_key }).collect(),
            None => {
                self.missing.borrow_mut().insert(name.to_string());
                vec![]
            }
        }
    }

    /// Columns a table reference has. `depth` limits nesting.
    fn cols(&self, f: &Ref, ctes: &[Cte], depth: usize) -> Vec<Col> {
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
    fn outputs(&self, r: Range, outer: &[Cte], depth: usize) -> Vec<Col> {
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

/// Last part of `schema.table`.
fn last(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// Two spellings of one name, quoted or not.
fn same(a: &str, b: &str) -> bool {
    let bare = |s: &str| s.trim_matches(['"', '`', '[', ']']).to_lowercase();
    bare(a) == bare(b)
}

// ---- where the cursor is ------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Ctx {
    /// A new name, or something nothing is known about.
    Nothing,
    /// First word of a statement (or of a query in parentheses).
    Start,
    /// A table; after JOIN also whole joins.
    Tables { join: bool },
    /// Behind a table in FROM; `named` when it has its alias already.
    AfterTable { named: bool },
    /// Where a value is expected.
    Operand(&'static str),
    /// Behind a value.
    AfterOperand(&'static str),
    /// Column names of one table: INSERT INTO t (...), SET, DROP COLUMN.
    Columns(Vec<String>),
    /// The columns a CREATE TABLE has defined so far.
    Names(Vec<String>),
    Type,
    /// Objects of these kinds.
    Objects(&'static [&'static str]),
    Words(Vec<&'static str>),
}

impl Stmt<'_> {
    fn prev(&self, n: usize) -> Option<&Token<'_>> {
        self.cur.checked_sub(n).map(|i| &self.toks[i])
    }

    /// Last clause keyword of `r` before token `to`.
    fn clause(&self, r: Range, to: usize) -> &'static str {
        const CLAUSES: [&str; 18] = [
            "SELECT", "FROM", "JOIN", "ON", "WHERE", "GROUP", "ORDER", "HAVING", "SET", "VALUES", "LIMIT", "OFFSET", "FETCH", "INTO", "RETURNING", "UPDATE", "USING", "PREWHERE",
        ];
        let mut c = "";
        for i in self.flat(r).into_iter().filter(|i| *i < to) {
            let t = &self.toks[i];
            if t.any(&SET_OPS) {
                c = "";
            } else if t.s == "," && matches!(c, "ON" | "JOIN" | "USING") {
                c = "FROM";
            } else if t.is("FROM") && self.distinct_from(i) {
            } else if let Some(k) = CLAUSES.iter().find(|k| t.is(k)) {
                c = k;
            }
        }
        c
    }

    fn context(&self) -> Ctx {
        let open = self.open();
        let frame: Range = open.last().map_or((0, self.toks.len()), |o| (o + 1, self.close(*o, self.toks.len())));
        let top = self.branch((0, self.toks.len()), self.cur);
        let first = self.toks.first().filter(|_| self.cur > 0);
        let verb = |w: &str| first.is_some_and(|t| t.is(w));
        let second = |w: &str| self.cur > 1 && self.toks[1].is(w);
        let p = self.prev(1);
        let was = |n: usize, w: &[&str]| self.prev(n).is_some_and(|t| t.any(w));
        let Some(prev) = p else { return Ctx::Start };
        let words = |w: &[&'static str]| Ctx::Words(w.to_vec());
        // The condition of a partial index.
        let partial = verb("CREATE") && self.toks[..self.cur].iter().any(|t| t.is("INDEX")) && self.toks[..self.cur].iter().any(|t| t.is("WHERE"));

        if prev.s == ":" {
            return if was(2, &[":"]) { Ctx::Type } else { Ctx::Nothing }; // value::type, or a :parameter
        }
        if prev.is("NOT") && was(2, &["IS"]) {
            return words(&["NULL", "TRUE", "FALSE", "DISTINCT FROM"]);
        }
        if prev.is("FROM") && (self.has_own_from(frame) || self.distinct_from(self.cur - 1)) {
            return Ctx::Operand("SELECT");
        }
        let inserts = verb("INSERT") || verb("REPLACE");
        let target = || self.refs(top).first().map(|f| f.path.clone()).unwrap_or_default();
        if inserts && prev.is("ON") && open.is_empty() && self.toks[..self.cur].iter().any(|t| t.is("VALUES")) {
            return words(if self.schema.dialect == Dialect::MySql { &["DUPLICATE KEY UPDATE"] } else { &["CONFLICT"] });
        }
        if inserts && prev.is("UPDATE") && was(2, &["KEY"]) {
            return Ctx::Columns(target()); // ON DUPLICATE KEY UPDATE
        }
        // Inside parentheses that are a list rather than an expression or a query.
        if let Some(&o) = open.last() {
            let before = self.toks[..o].last();
            let is_list = !self.toks.get(o + 1).is_some_and(|t| o + 1 < self.cur && t.any(&["SELECT", "WITH"]));
            let outer = open.len().checked_sub(2).map_or(0, |i| open[i] + 1);
            // The table named right before the `(`, and the word before it.
            let named = || {
                let mut s = o;
                let mut path = vec![];
                while s > outer && (self.toks[s - 1].t == T::Quoted || self.toks[s - 1].t == T::Word) {
                    path.insert(0, self.toks[s - 1].ident()?);
                    s -= 1;
                    if s > outer && self.toks[s - 1].s == "." {
                        s -= 1;
                    } else {
                        break;
                    }
                }
                let lead = s.checked_sub(1).map(|i| self.toks[i])?;
                (!path.is_empty()).then_some((path, lead))
            };
            if is_list && before.is_some_and(|t| t.is("OVER")) {
                if prev.s == "(" {
                    return words(&["PARTITION BY", "ORDER BY"]);
                } else if !prev.any(&["BY", ",", "PARTITION", "ORDER"]) && (prev.t != T::Punct || prev.s == ")") {
                    return words(&["ORDER BY", "DESC", "ASC", "ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW", "NULLS LAST"]);
                }
            }
            if is_list {
                if before.is_some_and(|t| t.is("CONFLICT")) && inserts {
                    return Ctx::Columns(target());
                }
                // PRIMARY KEY (, FOREIGN KEY (, UNIQUE (
                if before.is_some_and(|t| t.any(&["KEY", "UNIQUE"])) {
                    if verb("ALTER") {
                        return self.path(2, o).map_or(Ctx::Nothing, |(path, ..)| Ctx::Columns(path));
                    }
                    if let Some(body) = open.len().checked_sub(2).map(|i| open[i]).filter(|_| verb("CREATE")) {
                        let own = self.flat((body + 1, o));
                        let first = own.iter().enumerate().filter(|(n, _)| *n == 0 || self.toks[own[n - 1]].s == ",").map(|(_, i)| &self.toks[*i]);
                        return Ctx::Names(first.filter(|t| !t.any(&["PRIMARY", "FOREIGN", "UNIQUE", "CONSTRAINT", "CHECK"])).filter_map(Token::ident).collect());
                    }
                }
                if before.is_some_and(|t| t.is("USING")) && self.clause((outer, o), o) == "USING" {
                    return Ctx::Columns(vec![]);
                }
                if let Some((path, lead)) = named() {
                    let index_on = lead.is("ON") && verb("CREATE");
                    if lead.any(&["INTO", "REFERENCES"]) || index_on {
                        return if prev.s == "(" || prev.s == "," { Ctx::Columns(path) } else { Ctx::Nothing };
                    }
                }
                // CREATE INDEX i ON t USING gin (...)
                if verb("CREATE")
                    && !partial
                    && let Some(on) = self.toks[..o].iter().position(|t| t.is("ON")).filter(|_| self.toks[..o].iter().any(|t| t.is("INDEX")))
                    && let Some((path, ..)) = self.path(on + 1, o)
                {
                    return Ctx::Columns(path);
                }
                if verb("CREATE") && open.len() == 1 && self.toks[..o].iter().any(|t| t.is("TABLE")) && !self.toks[..o].iter().any(|t| t.is("AS")) {
                    // A column definition: name, type, rules.
                    let n = self.flat(frame).into_iter().filter(|i| *i < self.cur).rev().take_while(|i| self.toks[*i].s != ",").count();
                    return if prev.is("REFERENCES") {
                        Ctx::Tables { join: false }
                    } else if prev.any(&["DEFAULT", "CONSTRAINT"]) {
                        if prev.is("DEFAULT") { Ctx::Operand("VALUES") } else { Ctx::Nothing }
                    } else {
                        match n {
                            0 => Ctx::Words(words::TABLE_RULES.to_vec()),
                            1 if !prev.any(&["PRIMARY", "FOREIGN", "UNIQUE", "CHECK"]) => Ctx::Type,
                            _ => words(words::FOLLOW.iter().find(|(k, _)| prev.is(k)).map_or(words::COLUMN_RULES, |f| f.1)),
                        }
                    };
                }
            }
            if before.is_some_and(|t| t.any(&["CAST", "TRY_CAST"])) && prev.is("AS") {
                return Ctx::Type;
            }
            if prev.s == "(" && before.is_some_and(|t| t.any(&["AS", "FROM", "JOIN", "EXISTS", "IN", ","])) && before.is_some_and(|t| !t.is(",") || matches!(self.clause((outer, o), o), "FROM" | "JOIN")) {
                return Ctx::Start;
            }
        }
        if let Some(f) = words::FOLLOW.iter().find(|(k, _)| prev.is(k)) {
            let call = prev.any(&["LEFT", "RIGHT"]) && !matches!(self.clause(self.branch(frame, self.cur), self.cur), "FROM" | "JOIN" | "ON" | "USING");
            let list_word = prev.any(&["INSERT", "DELETE", "TRUNCATE", "MERGE"]) && !verb(prev.s);
            if !call && !list_word {
                if prev.is("TRUNCATE") {
                    return Ctx::Tables { join: false };
                }
                return words(f.1);
            }
        }
        if prev.any(&["EXPLAIN"]) || (prev.is("ANALYZE") && verb("EXPLAIN")) {
            return Ctx::Start;
        }

        // Statements that are not queries.
        if open.is_empty() {
            let objects = |t: &Token| -> Option<Ctx> {
                Some(match t.s.to_ascii_uppercase().as_str() {
                    "TABLE" => Ctx::Tables { join: false },
                    "VIEW" => Ctx::Objects(&["view", "matview"]),
                    "INDEX" => Ctx::Objects(&["index"]),
                    "SCHEMA" => Ctx::Objects(&["schema"]),
                    "DATABASE" => Ctx::Objects(&["database"]),
                    "SEQUENCE" => Ctx::Objects(&["sequence"]),
                    "TRIGGER" => Ctx::Objects(&["trigger"]),
                    "FUNCTION" => Ctx::Objects(&["function"]),
                    "PROCEDURE" => Ctx::Objects(&["procedure"]),
                    "USER" | "ROLE" => Ctx::Objects(&["user", "role", "login"]),
                    _ => return None,
                })
            };
            let named = if was(1, &["EXISTS"]) { self.toks[..self.cur].iter().rev().find(|t| !t.any(&["IF", "EXISTS"])) } else { p };
            if verb("ALTER") && second("TABLE") && self.cur > 2 {
                let at = (2..self.cur).find(|i| !self.toks[*i].any(&["IF", "EXISTS", "ONLY"]));
                let Some((path, _, end)) = at.and_then(|at| self.path(at, self.cur)) else { return Ctx::Tables { join: false } };
                return if self.cur == end || prev.s == "," {
                    words(words::ALTER_TABLE)
                } else if prev.is("TO") || prev.any(&["ADD", "CONSTRAINT"]) || (prev.is("COLUMN") && was(2, &["ADD"])) {
                    if prev.is("ADD") { words(&["COLUMN", "CONSTRAINT", "PRIMARY KEY (", "FOREIGN KEY (", "UNIQUE (", "CHECK ("]) } else { Ctx::Nothing }
                } else if prev.any(&["COLUMN", "DROP", "RENAME", "MODIFY", "ALTER", "CHANGE"]) {
                    Ctx::Columns(path)
                } else if prev.is("REFERENCES") {
                    Ctx::Tables { join: false }
                } else if prev.is("TYPE") || was(2, &["ADD", "MODIFY"]) || (was(2, &["COLUMN"]) && was(3, &["ADD", "MODIFY"])) || (was(2, &["COLUMN"]) && was(3, &["ALTER"]) && self.schema.dialect == Dialect::SqlServer) {
                    Ctx::Type
                } else if was(2, &["COLUMN", "ALTER"]) {
                    if was(3, &["RENAME"]) { words(&["TO"]) } else { words(&["TYPE", "SET NOT NULL", "DROP NOT NULL", "SET DEFAULT", "DROP DEFAULT"]) }
                } else {
                    words(words::COLUMN_RULES)
                };
            }
            for (v, list) in [("CREATE", words::CREATE), ("DROP", words::DROP), ("ALTER", words::ALTER)] {
                if verb(v) {
                    if self.cur == 1 || self.toks[1..self.cur].iter().all(|t| t.any(&["OR", "REPLACE", "TEMP", "TEMPORARY", "UNIQUE", "MATERIALIZED"])) {
                        return words(list);
                    }
                    if prev.is("ON") && self.toks[..self.cur].iter().any(|t| t.any(&["INDEX", "TRIGGER"])) {
                        return Ctx::Tables { join: false };
                    }
                    if v != "CREATE" {
                        return match named.and_then(&objects) {
                            Some(c) => c,
                            None => words(&["IF EXISTS", "CASCADE", "RESTRICT", "RENAME TO", "OWNER TO", "SET"]),
                        };
                    }
                    if prev.is("AS") {
                        return Ctx::Start;
                    }
                    if !partial && !self.toks[..self.cur].iter().any(|t| t.any(&["SELECT", "INSERT", "UPDATE", "DELETE", "WITH"])) {
                        return if objects(prev).is_some() || prev.is("EXISTS") { Ctx::Nothing } else { words(&["AS", "ON", "IF NOT EXISTS", "BEFORE", "AFTER", "FOR EACH ROW", "EXECUTE FUNCTION", "RETURNS", "LANGUAGE"]) };
                    }
                }
            }
            if verb("GRANT") || verb("REVOKE") {
                return if prev.any(&["ON", "TABLE"]) {
                    Ctx::Tables { join: false }
                } else if prev.any(&["TO", "FROM"]) {
                    Ctx::Objects(&["user", "role", "login"])
                } else {
                    words(words::PRIVILEGES)
                };
            }
            if self.cur == 1 {
                if prev.any(&["CALL", "EXEC", "EXECUTE"]) {
                    return Ctx::Objects(&["procedure", "function"]);
                }
                if prev.is("USE") {
                    return Ctx::Objects(&["database", "schema"]);
                }
                if prev.any(&["DESCRIBE", "DESC", "VACUUM", "ANALYZE", "REINDEX", "COPY"]) {
                    return Ctx::Tables { join: false };
                }
                if prev.is("SHOW") {
                    return if self.schema.dialect == Dialect::MySql { words(words::MYSQL_SHOW) } else { Ctx::Nothing };
                }
            }
            if prev.any(&["TABLE"]) {
                return Ctx::Tables { join: false };
            }
            if verb("PRAGMA") && self.cur == 1 {
                return words(&["table_info(", "foreign_key_list(", "index_list(", "foreign_keys", "journal_mode", "integrity_check", "database_list"]);
            }
            if verb("SET") || verb("SHOW") && !prev.is("FROM") || verb("PRAGMA") || verb("COMMIT") || verb("ROLLBACK") || verb("SAVEPOINT") || verb("DECLARE") {
                return Ctx::Nothing;
            }
        }

        // Queries and INSERT / UPDATE / DELETE. An expression in parentheses belongs to the clause around it.
        let mut at = open.len();
        let (clause, branch) = loop {
            let r = match at.checked_sub(1).map(|i| open[i]) {
                Some(o) => (o + 1, self.close(o, self.toks.len())),
                None => top,
            };
            let b = self.branch(r, self.cur);
            let c = self.clause(b, self.cur);
            if !c.is_empty() || at == 0 {
                break (c, b);
            }
            at -= 1;
        };
        let in_parens = at != open.len();
        if prev.any(&["FROM", "JOIN", "INTO", "ONLY", "APPLY"]) || (prev.is("UPDATE") && clause == "UPDATE") || (prev.is("USING") && (verb("MERGE") || verb("DELETE"))) || (prev.s == "," && !in_parens && matches!(clause, "FROM")) {
            return Ctx::Tables { join: prev.is("JOIN") };
        }
        if prev.any(&["AS", "RECURSIVE"]) || (prev.is("WITH") && clause.is_empty()) {
            return if prev.is("WITH") { words(&["RECURSIVE"]) } else { Ctx::Nothing };
        }
        if clause.is_empty() {
            // Behind `WITH x AS (...)`, or a statement this does not know.
            return if prev.s == ")" && verb("WITH") { words(&["SELECT", "INSERT INTO", "UPDATE", "DELETE FROM", "AS"]) } else if prev.s == "(" { Ctx::Operand("") } else { words(&[]) };
        }
        if clause == "SET" && (prev.is("SET") || (prev.s == "," && !in_parens)) {
            return Ctx::Columns(target());
        }
        let star = prev.s == "*" && self.prev(2).is_none_or(|t| t.any(&["SELECT", ",", ".", "DISTINCT", "ALL", "("]) || (t.t == T::Literal && was(3, &["TOP"])));
        let operand = (prev.t == T::Punct && !matches!(prev.s, ")" | "]") && !star)
            || prev.any(&[
                "SELECT", "WHERE", "PREWHERE", "AND", "OR", "NOT", "ON", "BY", "HAVING", "IN", "LIKE", "ILIKE", "REGEXP", "RLIKE", "GLOB", "BETWEEN", "WHEN", "THEN", "ELSE", "CASE", "DISTINCT", "ALL", "ANY", "SOME", "RETURNING",
                "VALUES",
            ])
            || (prev.t == T::Literal && was(2, &["TOP"]));
        if matches!(clause, "LIMIT" | "OFFSET" | "FETCH") {
            return if prev.t == T::Literal { words(&["OFFSET", "FOR UPDATE", "UNION ALL"]) } else { Ctx::Nothing };
        }
        if operand {
            return Ctx::Operand(clause);
        }
        if !in_parens && matches!(clause, "FROM" | "JOIN" | "UPDATE" | "INTO" | "USING") {
            // Behind a `)` that ends a subquery or a table function, its alias may be typed.
            let source = prev.s == ")" && !matches!(clause, "INTO") && (clause != "USING" || verb("MERGE"));
            let named = self.refs(branch).iter().find(|f| f.end == self.cur).map_or(!source, |f| f.aliased);
            return Ctx::AfterTable { named };
        }
        Ctx::AfterOperand(clause)
    }
}

// ---- candidates ---------------------------------------------------------------------------------

struct Build<'a> {
    d: Dialect,
    /// The typed word, lower case.
    typed: String,
    /// The opening quote when the typed name is quoted.
    quote: Option<char>,
    upper: bool,
    /// A `(` already follows.
    paren: bool,
    found: Vec<(u8, u8, Item)>,
    schema: &'a Schema<'a>,
}

/// How well `name` fits what was typed, lower is better: the whole name, its start, the start of a word in it,
/// the initials of its words (`oi` for `order_items`), or any part.
fn fit(name: &str, typed: &str) -> Option<u8> {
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
    fn push(&mut self, rank: Option<u8>, prio: u8, kind: Kind, label: &str, insert: String, detail: &str) {
        if let Some(r) = rank {
            self.found.push((r, prio, Item { kind, label: label.to_string(), insert, detail: detail.to_string() }));
        }
    }

    /// A name as it has to be written: quoted when the user started a quote or the database would misread it.
    fn name(&self, s: &str) -> String {
        match self.quote {
            Some('[') => format!("[{}]", s.replace(']', "]]")),
            Some(_) => self.d.quote_ident(s),
            None => quoted(self.d, s),
        }
    }

    fn column(&mut self, prio: u8, c: &Col, owner: &str, qualify: bool) {
        let insert = if qualify { format!("{owner}.{}", self.name(&c.name)) } else { self.name(&c.name) };
        let label = if qualify { format!("{owner}.{}", c.name) } else { c.name.clone() };
        let detail = [c.ty.as_str(), if c.pk { "PK" } else { "" }, if qualify { "" } else { owner }].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" \u{b7} ");
        self.push(fit(&c.name, &self.typed), prio, Kind::Column, &label, insert, &detail);
    }

    /// `w` without its own parenthesis where one follows already.
    fn before_paren(&self, w: &str) -> String {
        if self.paren { w.split('(').next().unwrap_or(w).trim_end().to_string() } else { w.to_string() }
    }

    fn word(&mut self, prio: u8, w: &str) {
        let hit = self.quote.is_none() && w.to_lowercase().starts_with(&self.typed);
        let rank = if w.len() == self.typed.len() { 0 } else { 1 };
        let w = if self.upper { w.to_string() } else { w.to_lowercase() };
        let insert = self.before_paren(&w);
        self.push(hit.then_some(rank), prio, Kind::Keyword, &w, insert, "");
    }

    fn words(&mut self, prio: u8, list: &[&str]) {
        for w in list {
            self.word(prio, w);
        }
    }

    fn functions(&mut self, prio: u8) {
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

    fn types(&mut self, prio: u8) {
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
    fn tables(&mut self, prio: u8, within: Option<&str>) {
        let schema = self.schema;
        for (t, sys) in &schema.tables {
            let label = match within {
                Some(s) => match t.name.rsplit_once('.') {
                    Some((own, n)) if own.eq_ignore_ascii_case(s) => n,
                    None if s.eq_ignore_ascii_case("public") || s.eq_ignore_ascii_case("main") => t.name.as_str(),
                    _ => continue,
                },
                None => t.name.as_str(),
            };
            let insert = label.split('.').map(|p| self.name(p)).collect::<Vec<_>>().join(".");
            let (kind, detail) = if t.is_view { (Kind::View, "view") } else { (Kind::Table, "table") };
            self.push(fit(label, &self.typed), prio + 2 * u8::from(*sys), kind, label, insert, if *sys { "system" } else { detail });
        }
    }

    fn schemas(&mut self, prio: u8) {
        let schema = self.schema;
        let mut names: BTreeSet<&str> = schema.objects.iter().filter(|o| o.kind == "schema").map(|o| o.name.as_str()).collect();
        names.extend(schema.tables.iter().filter_map(|(t, _)| t.name.rsplit_once('.')).map(|(s, _)| s));
        for s in names {
            let insert = format!("{}.", self.name(s));
            self.push(fit(s, &self.typed), prio, Kind::Schema, s, insert, "schema");
        }
    }

    fn objects(&mut self, prio: u8, kinds: &[&str]) {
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
            let own = !o.schema.is_empty() && !o.schema.eq_ignore_ascii_case("public") && !o.schema.eq_ignore_ascii_case("dbo");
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
fn quoted(d: Dialect, s: &str) -> String {
    let plain = s.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_') && s.chars().all(|c| c.is_alphanumeric() || c == '_' || (c == '$' && d != Dialect::Ansi));
    let folded = match d {
        Dialect::Postgres => s.chars().any(char::is_uppercase),
        Dialect::Fetch => s.chars().any(char::is_lowercase),
        _ => false,
    };
    if plain && !folded && !words::reserved(d, s) { s.to_string() } else { d.quote_ident(s) }
}

/// A short unused alias for a table: the initials of its words.
fn alias(d: Dialect, table: &str, used: &[Ref]) -> String {
    let name = last(table);
    let mut a: String = name.split(|c: char| !c.is_alphanumeric()).filter_map(|w| w.chars().next()).flat_map(char::to_lowercase).filter(|c| c.is_alphabetic()).collect();
    if a.is_empty() || words::reserved(d, &a) || matches!(a.as_str(), "if" | "do" | "go") {
        a.push('t');
    }
    let taken = |a: &str| used.iter().any(|f| same(&f.shown, a));
    if !taken(&a) {
        return a;
    }
    (2..).map(|n| format!("{a}{n}")).find(|a| !taken(a)).unwrap_or(a)
}

/// `a.x = b.y AND ...` for every way two tables are related, from the foreign keys, else from the column names
/// (`orders.user_id` and `users.id`).
fn conditions(st: &Stmt, d: Dialect, a: (&str, &str), b: (&str, &str)) -> Vec<String> {
    let ((a_table, a_shown), (b_table, b_shown)) = (a, b);
    let eq = |l: &str, lc: &str, r: &str, rc: &str| format!("{l}.{} = {r}.{}", quoted(d, lc), quoted(d, rc));
    let mut out = vec![];
    for k in st.schema.fks {
        let pairs = || k.columns.iter().zip(&k.ref_columns);
        if k.table == a_table && k.ref_table == b_table {
            out.push(pairs().map(|(c, r)| eq(a_shown, c, b_shown, r)).collect::<Vec<_>>().join(" AND "));
        }
        if k.table == b_table && k.ref_table == a_table && a_table != b_table {
            out.push(pairs().map(|(c, r)| eq(a_shown, r, b_shown, c)).collect::<Vec<_>>().join(" AND "));
        }
    }
    if out.is_empty() {
        let by_name = |child: (&str, &str), parent: (&str, &str)| -> Option<(String, String)> {
            let table = last(parent.0).to_lowercase();
            let one = table.strip_suffix("ies").map(|s| format!("{s}y")).or_else(|| table.strip_suffix('s').map(str::to_string)).unwrap_or_else(|| table.clone());
            let pk: Vec<Col> = st.schema.columns.get(parent.0)?.iter().filter(|c| c.primary_key).map(|c| Col { name: c.name.clone(), ty: String::new(), pk: true }).collect();
            let [key] = &pk[..] else { return None };
            let k = key.name.to_lowercase();
            let wanted = [format!("{one}_{k}"), format!("{table}_{k}"), format!("{one}{k}")];
            let c = st.schema.columns.get(child.0)?.iter().find(|c| {
                let n = c.name.to_lowercase();
                wanted.contains(&n) || (n == k && k != "id")
            })?;
            Some((c.name.clone(), key.name.clone()))
        };
        if let Some((c, k)) = by_name(a, b) {
            out.push(eq(a_shown, &c, b_shown, &k));
        } else if let Some((c, k)) = by_name(b, a) {
            out.push(eq(a_shown, &k, b_shown, &c));
        }
    }
    out
}

/// What can be typed at byte `cursor` of `text`.
pub fn complete(text: &str, cursor: usize, schema: &Schema) -> Completion {
    let d = schema.dialect;
    let mut res = Completion { start: cursor, end: cursor, ..Default::default() };
    if !text.is_char_boundary(cursor) {
        return res;
    }
    let (mut toks, end) = lex(text, 0, cursor, d);
    let (mut quote, mut paragraph) = (None, false);
    match end {
        End::Text => return res,
        End::Quoted(at) => {
            // `"Us|"`: the closing quote goes with the name.
            let open = text[at..].chars().next().unwrap_or('"');
            let close = if open == '[' { ']' } else { open };
            (quote, res.start) = (Some(open), at);
            let rest = &text[cursor..];
            let n = rest.find(|c: char| !word_char(c)).unwrap_or(rest.len());
            if rest[n..].starts_with(close) {
                res.end = cursor + n + 1;
            }
        }
        End::Code => {
            if let Some(t) = toks.last().filter(|t| t.at + t.s.len() == cursor) {
                match t.t {
                    T::Word => {
                        if t.s.starts_with(['@', '#']) {
                            return res;
                        }
                        res.start = t.at;
                        res.end = cursor + text[cursor..].find(|c| !word_char(c)).unwrap_or(text.len() - cursor);
                        paragraph = toks.pop().is_some_and(|t| t.gap);
                    }
                    T::Quoted | T::Literal => return res,
                    T::Punct | T::Sep => {}
                }
            }
        }
    }
    let typed = text[res.start + usize::from(quote.is_some())..cursor].to_string();

    // `a.b.` before the word.
    let mut owner: Vec<String> = vec![];
    while toks.last().is_some_and(|t| t.s == ".") {
        let Some(name) = toks.len().checked_sub(2).and_then(|i| toks[i].ident()) else { return res };
        owner.insert(0, name);
        toks.truncate(toks.len() - 2);
    }

    // The statement: back to the last separator, forward to the next.
    // BEGIN and LOOP open a block of statements in a routine's body.
    let ends = |t: &Token| t.t == T::Sep || t.any(&["BEGIN", "LOOP"]);
    let cut = (0..toks.len()).rev().find(|i| ends(&toks[*i]) || new_paragraph(&toks[..*i], &toks[*i]));
    if let Some(i) = cut {
        toks.drain(..i + usize::from(ends(&toks[i])));
    }
    let cur = toks.len();
    for mut t in lex(text, res.end, text.len(), d).0 {
        // Right behind the typed word, that word is what stands before `t`, not the token in front of it.
        let before = if toks.len() == cur && res.end > res.start { &[] } else { &toks[..] };
        if t.t == T::Sep || new_paragraph(before, &t) {
            break;
        }
        if toks.len() == cur && text[res.end..t.at].contains('\n') {
            t.gap = true; // on a later line: not the alias of a table typed here
        }
        toks.push(t);
    }
    let next = toks.get(cur).copied();
    let st = Stmt { toks, cur, schema, missing: Default::default(), known: Default::default() };

    // Keywords follow the case the user writes in.
    let stmt_upper = st.toks[..cur].iter().rev().find(|t| t.any(words::NOT_ALIAS)).or(st.toks[..cur].first()).is_none_or(|t| !t.s.chars().any(char::is_lowercase));
    let upper = match typed.chars().find(|c| c.is_alphabetic()) {
        Some(_) if quote.is_none() => !typed.chars().any(char::is_lowercase),
        _ => stmt_upper,
    };
    let mut b = Build { d, typed: typed.to_lowercase(), quote, upper, paren: next.is_some_and(|t| t.s == "("), found: vec![], schema };

    // What the query around the cursor can see: innermost first.
    let open = st.open();
    let mut frames: Vec<Range> = open.iter().rev().map(|o| (o + 1, st.close(*o, st.toks.len()))).collect();
    frames.push((0, st.toks.len()));
    // Outermost first, so an inner CTE of the same name wins (the search runs from the back).
    let ctes: Vec<Cte> = frames.iter().rev().flat_map(|r| st.ctes(*r)).filter(|c| !(c.body.0 <= cur && cur <= c.body.1) || (c.recursive && !c.cols.is_empty())).collect();
    let scope: Vec<Ref> = frames.iter().flat_map(|r| st.refs(st.branch(*r, cur))).collect();

    let ctx = st.context();
    let is_table_ctx = matches!(ctx, Ctx::Tables { .. });
    if !owner.is_empty() {
        // Columns of the table or alias before the dot, else the tables of that schema.
        let cte = Ref { path: owner.clone(), ..Default::default() };
        let hit = scope.iter().find(|f| owner.len() == 1 && same(&f.shown, &owner[0])).or_else(|| scope.iter().find(|f| f.path.len() == owner.len() && f.path.iter().zip(&owner).all(|(a, b)| same(a, b))));
        // `excluded.` in an upsert is the row that was to be inserted.
        let hit = hit.or_else(|| scope.last().filter(|_| owner.len() == 1 && same(&owner[0], "excluded")));
        if !is_table_ctx {
            for c in st.cols(hit.unwrap_or(&cte), &ctes, 0) {
                b.column(0, &c, "", false);
            }
        }
        if b.found.is_empty() && hit.is_none() {
            let s = owner.last().map(String::as_str).unwrap_or_default();
            b.tables(1, Some(s));
            if !is_table_ctx {
                let objects: Vec<&DbObject> = schema.objects.iter().filter(|o| matches!(o.kind.as_str(), "function" | "procedure") && o.schema.eq_ignore_ascii_case(s)).collect();
                for o in objects {
                    let name = o.name.split('(').next().unwrap_or(&o.name);
                    let insert = format!("{}{}", b.name(name), if b.paren { "" } else { "(" });
                    b.push(fit(name, &b.typed), 2, Kind::Routine, &o.name, insert, &o.kind);
                }
            }
        }
        (res.preselect, res.auto) = (true, true);
    } else {
        res.preselect = !typed.is_empty();
        let scope_cols = |b: &mut Build, prio: u8| {
            let all: Vec<(&Ref, Vec<Col>)> = scope.iter().map(|f| (f, st.cols(f, &ctes, 0))).collect();
            for (f, cols) in &all {
                for c in cols {
                    let shared = all.iter().filter(|(_, o)| o.iter().any(|x| x.name.eq_ignore_ascii_case(&c.name))).count() > 1;
                    b.column(prio, c, &f.shown, shared);
                }
            }
            for f in &scope {
                let what = if f.sub.is_some() { "subquery".to_string() } else { f.path.join(".") };
                let shown = f.shown.trim_matches(['"', '`', '[', ']']).to_string();
                b.push(fit(&shown, &b.typed).filter(|_| b.quote.is_none() || f.shown != shown), prio + 1, Kind::Alias, &shown, format!("{}.", f.shown), &what);
            }
        };
        let cte_names = |b: &mut Build| {
            for c in &ctes {
                let insert = b.name(&c.name);
                b.push(fit(&c.name, &b.typed), 1, Kind::Alias, &c.name, insert, "WITH query");
            }
        };
        // Tables before the cursor that are real ones, for the JOIN suggestions.
        let real = || scope.iter().filter(|f| f.end <= cur && f.sub.is_none()).filter_map(|f| Some((f, st.table(&f.path)?.name.as_str()))).collect::<Vec<_>>();
        match &ctx {
            Ctx::Nothing => {}
            Ctx::Start => {
                if open.is_empty() {
                    b.words(0, words::START);
                    b.words(1, words::start_extra(d));
                } else {
                    b.words(0, &["SELECT", "WITH", "VALUES"]);
                    if st.prev(2).is_some_and(|t| t.any(&["IN", "EXISTS"])) {
                        scope_cols(&mut b, 2);
                    }
                }
            }
            Ctx::Tables { join } => {
                res.auto = true;
                let plain = next.is_none_or(|t| !t.any(&["ON", "USING", "AS"]) && (t.gap || !matches!(t.t, T::Word) || t.any(words::NOT_ALIAS)));
                if *join {
                    res.wants_fks = true;
                }
                if *join && plain && quote.is_none() {
                    for (f, table) in real() {
                        let others: BTreeSet<&str> = schema
                            .fks
                            .iter()
                            .filter_map(|k| if k.table == table { Some(k.ref_table.as_str()) } else if k.ref_table == table { Some(k.table.as_str()) } else { None })
                            .collect();
                        for o in others {
                            let name = o.split('.').map(|p| quoted(d, p)).collect::<Vec<_>>().join(".");
                            // Follow the statement's own style: aliases where it uses them (a self-join needs one).
                            let a = (f.aliased || scope.iter().any(|f| same(&f.shown, last(o)))).then(|| alias(d, o, &scope));
                            let shown = a.clone().unwrap_or_else(|| quoted(d, last(o)));
                            for cond in conditions(&st, d, (o, &shown), (table, &f.shown)) {
                                let on = if stmt_upper { "ON" } else { "on" };
                                let cond = if stmt_upper { cond } else { cond.replace(" AND ", " and ") };
                                let text = format!("{name}{} {on} {cond}", a.as_ref().map(|a| format!(" {a}")).unwrap_or_default());
                                b.push(fit(o, &b.typed), 0, Kind::Join, &text, text.clone(), "foreign key");
                            }
                        }
                    }
                }
                cte_names(&mut b);
                b.tables(1, None);
                b.schemas(2);
                if st.prev(1).is_some_and(|t| t.any(&["FROM", "JOIN", ","])) && !typed.is_empty() {
                    b.words(5, &["LATERAL", "SELECT"]);
                }
                if st.prev(1).is_some_and(|t| t.is("TABLE")) {
                    b.words(5, &["IF EXISTS"]);
                }
            }
            Ctx::AfterTable { named } => {
                res.preselect &= *named;
                let clause = st.clause(st.branch(frames[0], cur), cur);
                let last_ref = scope.iter().filter(|f| f.end <= cur).max_by_key(|f| f.end);
                if clause == "UPDATE" {
                    b.words(0, &["SET"]);
                } else if clause == "INTO" {
                    if let Some(f) = last_ref {
                        let cols = st.cols(f, &ctes, 0);
                        if !cols.is_empty() && !b.paren && typed.is_empty() {
                            let list = cols.iter().map(|c| quoted(d, &c.name)).collect::<Vec<_>>().join(", ");
                            let values = if b.upper { "VALUES" } else { "values" };
                            b.push(Some(1), 0, Kind::Join, &format!("({list}) {values} ("), format!("({list}) {values} ("), "every column");
                        }
                    }
                    b.words(1, &["VALUES", "SELECT", "DEFAULT VALUES", "RETURNING"]);
                } else {
                    let bare_join = clause == "JOIN";
                    b.words(if bare_join { 0 } else { 4 }, &["ON", "USING ("]);
                    b.words(1, &["WHERE"]);
                    b.words(2, words::JOINS);
                    b.words(3, &["GROUP BY", "ORDER BY", "HAVING"]);
                    b.words(3, words::limit(d));
                    b.words(4, &["AS", "SET", "UNION", "UNION ALL", "EXCEPT", "INTERSECT", "FOR UPDATE", "CROSS JOIN LATERAL"]);
                }
            }
            Ctx::Operand(clause) => {
                if *clause == "ON" {
                    res.wants_fks = true;
                    let mut tables = real();
                    tables.sort_by_key(|(f, _)| f.end);
                    if let Some(((f, table), rest)) = tables.split_last()
                        && quote.is_none()
                        && st.prev(1).is_some_and(|t| t.any(&["ON", "AND"]))
                    {
                        for (g, other) in rest.iter().rev() {
                            for cond in conditions(&st, d, (table, &f.shown), (other, &g.shown)) {
                                b.push(fit(&cond, &b.typed), 0, Kind::Join, &cond, cond.clone(), "join condition");
                            }
                        }
                    }
                }
                if *clause != "VALUES" {
                    scope_cols(&mut b, 1);
                }
                if matches!(*clause, "ORDER" | "GROUP") {
                    // Names given in the select list.
                    let known = b.found.len();
                    for c in st.outputs(st.branch(frames[0], cur), &ctes, 0) {
                        if !b.found[..known].iter().any(|(_, _, i)| last(&i.label).eq_ignore_ascii_case(&c.name)) {
                            b.column(0, &c, "", false);
                        }
                    }
                }
                if scope.is_empty() && *clause == "SELECT" && !typed.is_empty() {
                    // No FROM yet: columns of the tables seen so far.
                    for (t, cols) in schema.columns {
                        for c in cols {
                            b.column(3, &Col { name: c.name.clone(), ty: c.data_type.clone(), pk: c.primary_key }, t, false);
                        }
                    }
                }
                let keyword = st.prev(1).is_some_and(|t| t.t == T::Word || t.s == ",");
                res.auto = keyword && !b.found.is_empty() && !matches!(*clause, "VALUES" | "");
                if st.prev(1).is_some_and(|t| t.is("SELECT")) {
                    b.words(3, &["DISTINCT"]);
                    if d == Dialect::SqlServer {
                        b.words(3, &["TOP 100"]);
                    }
                }
                if matches!(*clause, "VALUES" | "SET") {
                    b.words(1, &["DEFAULT"]);
                }
                b.functions(2);
                b.objects(2, &["function", "aggregate"]);
                b.words(3, words::OPERAND);
                if st.prev(1).is_some_and(|t| t.s == "(") {
                    b.words(3, &["SELECT", "DISTINCT"]);
                }
                if st.prev(1).is_some_and(|t| t.is("CASE")) {
                    b.words(0, &["WHEN"]);
                }
            }
            Ctx::AfterOperand(clause) => {
                let next_clauses: &[&str] = match *clause {
                    "SELECT" => &["FROM", "AS", "INTO", "OVER (", "FILTER (WHERE"],
                    "WHERE" | "PREWHERE" => &["GROUP BY", "ORDER BY", "UNION", "UNION ALL", "RETURNING"],
                    "ON" | "JOIN" | "USING" => &["WHERE", "JOIN", "LEFT JOIN", "INNER JOIN", "RIGHT JOIN", "FULL JOIN", "CROSS JOIN", "GROUP BY", "ORDER BY", "SET", "DO NOTHING", "DO UPDATE SET"],
                    "GROUP" => &["HAVING", "ORDER BY", "WITH ROLLUP"],
                    "HAVING" => &["ORDER BY"],
                    "ORDER" => &["DESC", "ASC", "NULLS LAST", "NULLS FIRST"],
                    "SET" => &["WHERE", "FROM", "RETURNING"],
                    "VALUES" => match d {
                        Dialect::MySql => &["ON DUPLICATE KEY UPDATE"],
                        _ => &["RETURNING", "ON CONFLICT"],
                    },
                    _ => &[],
                };
                let case = st.toks[..cur].iter().filter(|t| t.is("CASE")).count() > st.toks[..cur].iter().filter(|t| t.is("END")).count();
                if case {
                    b.words(0, words::CASE);
                }
                let condition = matches!(*clause, "WHERE" | "PREWHERE" | "ON" | "HAVING") || case;
                if condition {
                    b.words(1, words::COMPARE);
                    b.words(1, words::compare_extra(d));
                }
                b.words(if *clause == "ORDER" || *clause == "SELECT" { 0 } else { 2 }, next_clauses);
                if !matches!(*clause, "SELECT" | "SET" | "VALUES" | "RETURNING") {
                    b.words(3, words::limit(d));
                }
                if !condition && *clause != "VALUES" {
                    b.words(4, words::COMPARE);
                }
                // `SELECT total t|`: may be the start of an alias. Behind a `*` or inside an expression it is not.
                let star = st.prev(1).is_some_and(|t| t.s == "*");
                res.preselect &= star || case || !matches!(*clause, "SELECT" | "RETURNING");
            }
            Ctx::Columns(path) => {
                res.auto = true;
                let mut cols: Vec<(String, Col)> = vec![];
                if path.is_empty() {
                    // JOIN ... USING (|): the columns both sides have.
                    let all: Vec<Vec<Col>> = scope.iter().filter(|f| f.end <= cur).map(|f| st.cols(f, &ctes, 0)).collect();
                    for c in all.first().into_iter().flatten() {
                        if all.iter().skip(1).any(|o| o.iter().any(|x| x.name.eq_ignore_ascii_case(&c.name))) {
                            cols.push((String::new(), c.clone()));
                        }
                    }
                } else {
                    let f = Ref { path: path.clone(), ..Default::default() };
                    cols.extend(st.cols(&f, &ctes, 0).into_iter().map(|c| (path.join("."), c)));
                }
                // Not the ones already in the list.
                let from = open.last().map_or(cur, |o| *o);
                let used: Vec<String> = st.toks[from..cur].iter().filter_map(Token::ident).collect();
                let left: Vec<_> = cols.into_iter().filter(|(_, c)| !used.iter().any(|u| u.eq_ignore_ascii_case(&c.name))).collect();
                if !open.is_empty() && left.len() > 1 && typed.is_empty() && quote.is_none() && !path.is_empty() {
                    let list = left.iter().map(|(_, c)| quoted(d, &c.name)).collect::<Vec<_>>().join(", ");
                    b.push(Some(1), 0, Kind::Join, &list, list.clone(), "every column");
                }
                for (t, c) in &left {
                    b.column(1, c, t, false);
                }
            }
            Ctx::Names(names) => {
                res.auto = true;
                for n in names {
                    b.column(0, &Col { name: n.clone(), ty: String::new(), pk: false }, "", false);
                }
            }
            Ctx::Type => {
                res.auto = true;
                b.types(0);
                // `int` or `varchar` is a whole type: Enter must not turn it into another one.
                res.preselect &= !words::is_type(d, &typed);
            }
            Ctx::Objects(kinds) => {
                res.auto = true;
                if kinds.contains(&"view") {
                    let views: Vec<&TableInfo> = schema.tables.iter().filter(|(t, sys)| t.is_view && !sys).map(|(t, _)| *t).collect();
                    for t in views {
                        let insert = t.name.split('.').map(|p| b.name(p)).collect::<Vec<_>>().join(".");
                        b.push(fit(&t.name, &b.typed), 0, Kind::View, &t.name, insert, "view");
                    }
                }
                b.objects(0, kinds);
                b.words(5, &["IF EXISTS"]);
            }
            Ctx::Words(list) => {
                b.words(0, list);
                if list.is_empty() && !typed.is_empty() {
                    // A statement this does not know: anything might fit.
                    b.tables(1, None);
                    b.words(2, words::RESERVED);
                }
                let new_column = list.first() == words::TABLE_RULES.first() && !open.is_empty();
                res.preselect &= !new_column;
            }
        }
    }
    if paragraph && owner.is_empty() && open.is_empty() && cur > 0 {
        b.words(4, words::START); // behind an empty line this may be the next statement
    }
    let mut found = std::mem::take(&mut b.found);
    // Keywords and functions are listed most used first; of the names that fit, the shortest is the closest.
    let by_length = |i: &Item| !typed.is_empty() && !matches!(i.kind, Kind::Keyword | Kind::Function | Kind::Type);
    found.sort_by_key(|(rank, prio, i)| (*rank, *prio, if by_length(i) { i.label.len() } else { 0 }));
    let mut seen = BTreeSet::new();
    found.retain(|(_, _, i)| seen.insert((i.insert.to_lowercase(), i.kind == Kind::Column && i.label.contains('.'))));
    res.items = found.into_iter().map(|(_, _, i)| i).take(MAX).collect();
    // The only fit is what is typed already.
    if res.items.len() == 1 && res.items[0].insert.eq_ignore_ascii_case(&text[res.start..res.end]) {
        res.items.clear();
    }
    res.missing = st.missing.take().into_iter().collect();
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Db {
        tables: Vec<TableInfo>,
        columns: BTreeMap<String, Vec<ColumnInfo>>,
        fks: Vec<ForeignKey>,
        objects: Vec<DbObject>,
        dialect: Dialect,
    }

    fn db(dialect: Dialect) -> Db {
        let mut d = Db { tables: vec![], columns: BTreeMap::new(), fks: vec![], objects: vec![], dialect };
        for (t, cols) in [
            ("users", "id name email Created order"),
            ("orders", "id user_id total created_at"),
            ("order_items", "order_id product_id qty"),
            ("products", "id name price"),
            ("sales.invoices", "id order_id amount"),
            ("pg_catalog.pg_stat_activity", "pid query"),
        ] {
            d.tables.push(TableInfo { name: t.into(), is_view: false });
            let cols = cols.split(' ').map(|c| ColumnInfo { name: c.into(), data_type: "int".into(), nullable: true, primary_key: c == "id" }).collect();
            d.columns.insert(t.into(), cols);
        }
        d.tables.push(TableInfo { name: "active_users".into(), is_view: true });
        let fk = |t: &str, c: &str, r: &str| ForeignKey { table: t.into(), columns: vec![c.into()], ref_table: r.into(), ref_columns: vec!["id".into()] };
        d.fks = vec![fk("orders", "user_id", "users"), fk("order_items", "order_id", "orders"), fk("order_items", "product_id", "products")];
        d.objects = vec![
            DbObject::new("schema", "", "sales", "", ""),
            DbObject::new("function", "", "user_total(integer)", "", ""),
            DbObject::new("procedure", "", "close_month", "", ""),
            DbObject::new("index", "", "idx_orders_user", "", ""),
        ];
        d
    }

    /// Completion at the `|` in `sql`.
    fn at(db: &Db, sql: &str) -> Completion {
        let cursor = sql.find('|').expect("a cursor");
        let tables = db.tables.iter().map(|t| (t, t.name.starts_with("pg_catalog"))).collect();
        let s = Schema { dialect: db.dialect, tables, columns: &db.columns, fks: &db.fks, objects: &db.objects };
        complete(&sql.replacen('|', "", 1), cursor, &s)
    }

    fn inserts(sql: &str) -> Vec<String> {
        at(&db(Dialect::Postgres), sql).items.into_iter().map(|i| i.insert).collect()
    }

    fn top(sql: &str) -> String {
        inserts(sql).into_iter().next().unwrap_or_default()
    }

    #[track_caller]
    fn has(sql: &str, want: &[&str]) {
        let got = inserts(sql);
        for w in want {
            assert!(got.iter().any(|g| g == w), "{sql}\n  wants {w}\n  got {got:?}");
        }
    }

    #[track_caller]
    fn hasnt(sql: &str, no: &[&str]) {
        let got = inserts(sql);
        for w in no {
            assert!(!got.iter().any(|g| g == w), "{sql}\n  must not offer {w}\n  got {got:?}");
        }
    }

    #[test]
    fn statements_start_with_verbs_in_the_users_case() {
        assert_eq!(top("s|"), "select");
        assert_eq!(top("SEL|"), "SELECT");
        assert_eq!(top("select 1; upd|"), "update");
        has("cre|", &["create table", "create index", "create view"]);
        has("SELECT * FROM users WHERE id = 1\n\nDEL|", &["DELETE FROM"]);
        hasnt("sel|", &["users", "id"]);
    }

    #[test]
    fn tables_after_from_join_into_update() {
        for q in ["select * from |", "select * from us|", "insert into |", "update us|", "delete from |", "truncate table |", "drop table |", "select * from orders, us|", "alter table us|", "create index i on us|"] {
            has(q, &["users"]);
            assert!(at(&db(Dialect::Postgres), q).auto, "{q}");
        }
        assert_eq!(top("select * from us|"), "users");
        has("select * from inv|", &["sales.invoices"]);
        has("select * from sales.|", &["invoices"]);
        has("select * from public.us|", &["users"]);
        has("select * from pg_stat|", &["pg_catalog.pg_stat_activity"]);
        hasnt("select * from us|", &["user_id", "user_total("]);
        // Any part or the initials find a table, after the ones that start that way.
        assert_eq!(top("select * from oi|"), "order_items");
        assert_eq!(top("select * from ord|"), "orders");
        has("select * from items|", &["order_items"]);
    }

    #[test]
    fn columns_come_from_the_tables_in_use() {
        has("select | from users", &["id", "name", "email"]);
        hasnt("select | from users", &["total", "price"]);
        assert_eq!(top("select na| from users"), "name");
        assert_eq!(top("select u.em| from users u"), "email");
        assert_eq!(top("select u.em| from users as u"), "email");
        assert_eq!(top("select users.em| from users"), "email");
        has("select users.| ", &["email"]); // before FROM is written
        hasnt("select u.| from users u join orders o on true", &["total"]);
        for q in ["where |", "where id = 1 and |", "group by |", "order by |", "order by id, |", "where lower(|", "where id in (1) or (|"] {
            has(&format!("select * from users {q}na").replace("|na", "na|"), &["name"]);
        }
        has("select * from sales.invoices where am|", &["amount"]);
        has("update users set |", &["name", "email"]);
        has("update users set name = 'x', em|", &["email"]);
        has("delete from users where em|", &["email"]);
    }

    #[test]
    fn a_column_of_two_tables_is_qualified() {
        has("select | from users u join orders o on o.user_id = u.id", &["u.id", "o.id", "total", "name"]);
        hasnt("select | from users u join orders o on o.user_id = u.id", &["id"]);
    }

    #[test]
    fn names_are_quoted_only_where_needed() {
        has("select | from users", &["\"Created\"", "\"order\"", "name"]);
        assert_eq!(top("select \"Cre| from users"), "\"Created\"");
        let c = at(&db(Dialect::Postgres), "select * from users u where u.\"Cre|\" = 1");
        assert_eq!((c.items[0].insert.as_str(), c.end - c.start), ("\"Created\"", 5));
        let my = at(&db(Dialect::MySql), "select `na|` from users");
        assert_eq!(my.items[0].insert, "`name`");
        assert!(at(&db(Dialect::MySql), "select * from users where name = \"us|").items.is_empty(), "a string in MySQL");
        let ms = at(&db(Dialect::SqlServer), "select * from [us|]");
        assert_eq!((ms.items[0].insert.as_str(), ms.end - ms.start), ("[users]", 4));
        let names = |d| at(&db(d), "select cre| from users").items[0].insert.clone();
        assert_eq!((names(Dialect::SqlServer), names(Dialect::MySql)), ("Created".into(), "Created".into()));
        assert_eq!(quoted(Dialect::Fetch, "USERS"), "USERS");
        assert_eq!(quoted(Dialect::Fetch, "users"), "\"users\"");
    }

    #[test]
    fn joins_come_from_the_foreign_keys() {
        has("select * from orders o join |", &["users u on u.id = o.user_id", "order_items oi on oi.order_id = o.id", "products"]);
        assert_eq!(top("SELECT * FROM orders JOIN us|"), "users ON users.id = orders.user_id");
        assert_eq!(top("select * from orders o join users u on |"), "u.id = o.user_id");
        has("select * from orders o join users u on u.|", &["id"]);
        assert_eq!(top("select * from orders o join us| on o.user_id = 1"), "users", "the condition is there already");
        assert!(at(&db(Dialect::Postgres), "select * from orders o join |").wants_fks);
        // No foreign key known: the names tell.
        let mut d = db(Dialect::Postgres);
        d.fks.clear();
        assert_eq!(at(&d, "select * from orders o join users u on |").items[0].insert, "u.id = o.user_id");
        has("select * from orders join order_items using (|", &[]);
    }

    #[test]
    fn ctes_and_subqueries_have_columns() {
        let w = "with big as (select user_id, sum(total) as spent, count(*) n from orders group by 1) select ";
        has(&format!("{w}* from |"), &["big", "users"]);
        assert_eq!(inserts(&format!("{w}b.| from big b")), ["user_id", "spent", "n"]);
        has(&format!("{w}| from big"), &["spent"]);
        has("with r(a, b) as (select 1, 2) select | from r", &["a", "b"]);
        has("select | from (select id, name as label from users) x", &["id", "label"]);
        has("select x.| from (select * from products) x", &["price"]);
        has("with recursive t as (select id from users union all select t.id from t) select t.| from t", &["id"]);
        // Inside a subquery: its own tables and the outer ones.
        has("select * from users u where exists (select 1 from orders o where o.user_id = u.|)", &["id", "email"]);
        has("select * from users u where id in (select | from orders)", &["user_id", "email"]);
        hasnt("select | from users where id in (select user_id from orders)", &["total"]);
        // Each half of a UNION has its own tables.
        has("select id from users union all select | from products", &["price"]);
        hasnt("select id from users union all select | from products", &["email"]);
    }

    #[test]
    fn insert_lists() {
        assert_eq!(top("insert into products |"), "(id, name, price) values (");
        assert_eq!(top("insert into products (|"), "id, name, price");
        has("insert into products (id, |", &["name", "price"]);
        hasnt("insert into products (id, |", &["id"]);
        has("insert into products (id) val|", &["values"]);
    }

    #[test]
    fn keywords_that_fit() {
        assert_eq!(top("select * fr|"), "from");
        assert_eq!(top("select * from users wh|"), "where");
        assert_eq!(top("select * from users u le|"), "left join");
        assert_eq!(top("select * from users order |"), "by");
        assert_eq!(top("select * from users where id = 1 an|"), "and");
        assert_eq!(top("select * from users where name is |"), "null");
        assert_eq!(top("select * from users where id = 1 ord|"), "order by");
        assert_eq!(top("select * from users order by id de|"), "desc");
        assert_eq!(top("select * from users order by id li|"), "limit");
        assert_eq!(top("update users se|"), "set");
        assert_eq!(top("select case wh|"), "when");
        assert_eq!(top("select case when id = 1 th|"), "then");
        has("select * from users where name il|", &["ilike"]);
        assert!(!at(&db(Dialect::SqlServer), "select * from users where id = 1 li|").items.iter().any(|i| i.insert == "limit"));
    }

    #[test]
    fn functions_and_types() {
        assert_eq!(top("select cou| from users"), "count(");
        assert_eq!(top("select cou|(*) from users"), "count", "the parenthesis is there");
        has("select now| ", &["now()"]);
        has("select user_t|", &["user_total("]);
        has("call |", &["close_month("]);
        has("select id::|", &["bigint", "text"]);
        has("select cast(id as te|", &["text"]);
        has("create table t (id in|", &["integer"]);
        has("create table t (id int not null, name |", &["text"]);
        has("create table t (id int pri|", &["primary key"]);
        has("create table t (user_id int references |", &["users"]);
        has("create table t (user_id int references users(|", &["id"]);
        has("alter table users |", &["add column", "drop column"]);
        has("alter table users drop column |", &["email"]);
        has("alter table users add column age |", &["integer"]);
        has("create index i on users (|", &["email"]);
        has("drop index |", &["idx_orders_user"]);
        has("drop view |", &["active_users"]);
    }

    #[test]
    fn the_odd_corners_of_sql() {
        assert_eq!(top("select na|"), "name", "no FROM yet: columns seen so far");
        has("select distinct | from orders", &["total"]);
        has("select * from users where name is not distinct from em|", &["email"]);
        assert_eq!(top("select * from users where email is not |"), "null");
        assert_eq!(top("select * from users where id in (s|"), "select");
        hasnt("select * from users where id in (|", &["insert into", "create table"]);
        assert_eq!(top("select sum(total) over (|) from orders"), "partition by");
        has("select sum(total) over (partition by us|) from orders", &["user_id"]);
        assert_eq!(top("select sum(total) over (partition by user_id or|) from orders"), "order by");
        assert_eq!(top("select extract(year from cr|) from orders"), "created_at");
        // The query of an INSERT reads its own tables only.
        has("insert into orders (id) select | from users", &["id", "email"]);
        hasnt("insert into orders (id) select | from users", &["total", "orders.id"]);
        assert_eq!(top("insert into products (id) values (1) on |"), "conflict");
        has("insert into products (id) values (1) on conflict (|", &["id", "price"]);
        has("insert into products (id) values (1) on conflict (id) do update set price = excluded.|", &["price"]);
        assert_eq!(at(&db(Dialect::MySql), "insert into products values (1) on duplicate key update pr|").items[0].insert, "price");
        assert_eq!(inserts("create table t (a int, b text, primary key (|"), ["a", "b"]);
        has("alter table orders add foreign key (|", &["user_id"]);
        assert_eq!(top("explain |"), "select");
        assert_eq!(top("create |"), "table");
        assert_eq!(top("select * from users for |"), "update");
    }

    #[test]
    fn stays_out_of_the_way() {
        for q in ["select 'us|", "-- us|", "/* us|", "select 1|", "select 12.|", "select :us|", "create table |", "select id as |", "select 'a'|", "select * from users limit |"] {
            assert!(inserts(q).is_empty(), "{q}: {:?}", inserts(q));
        }
        // Enter must not swallow an alias or a finished word.
        let pg = db(Dialect::Postgres);
        assert!(!at(&pg, "select * from orders o|").preselect);
        assert!(!at(&pg, "select sum(total) t|").preselect);
        assert!(at(&pg, "select * fr|").preselect && at(&pg, "select * from orders o wh|").preselect);
        assert!(!at(&pg, "select * from |").preselect, "nothing typed yet");
        assert_eq!(top("select id| from orders"), "id", "a finished name stays first");
        assert_eq!(top("select name| from users"), "", "nothing but what is typed");
        assert_eq!(top("select * from order|"), "orders");
        // Odd input is no reason to fail.
        for q in ["|", ")|", "(|", "select * from (|", "a.b.c.|", ".|", "with |", "with x as (|", "select é|", "$$|", "select ((((|", "from from |", "\"|", "insert into |(", "select * from a join b using (|", ",|", "::|", "union |"] {
            inserts(q);
        }
    }

    #[test]
    fn the_statement_is_the_one_around_the_cursor() {
        has("select * from orders; select | from users; select * from products", &["email"]);
        hasnt("select * from orders; select | from users; select * from products", &["total", "price"]);
        has("select * from products\n\nselect | from users\n\nselect * from orders", &["email"]);
        hasnt("select * from products\n\nselect | from users\n\nselect * from orders", &["total", "price"]);
        has("create function f() returns int as $$ begin select | from users; end $$", &["email"]);
    }

    #[test]
    fn enter_keeps_what_is_complete() {
        let top_of = |d, sql: &str| {
            let c = at(&db(d), sql);
            (c.preselect, c.items.first().map(|i| i.insert.clone()).unwrap_or_default())
        };
        for (d, t) in [(Dialect::Postgres, "json"), (Dialect::Postgres, "timestamp"), (Dialect::Postgres, "time"), (Dialect::Postgres, "int"), (Dialect::Postgres, "varchar"), (Dialect::MySql, "DATE"), (Dialect::SqlServer, "DATE")] {
            let (preselect, first) = top_of(d, &format!("create table t (id int, data {t}|"));
            assert!(!preselect || first.is_empty() || first == t, "{d:?} {t}: {first}");
        }
        assert_eq!(top_of(Dialect::Postgres, "create table t (a js|"), (true, "jsonb".into()));
        for q in ["select * from (select 1) o|", "select * from generate_series(1,10) g|", "select * from users u join (select 1) o|"] {
            assert!(!top_of(Dialect::Postgres, q).0, "{q}");
        }
        for q in ["select * from (select 1) o wh|", "insert into users (id) val|", "select * from users join orders using (id) wh|"] {
            assert!(top_of(Dialect::Postgres, q).0, "{q}");
        }
        let mut d = db(Dialect::Postgres);
        d.columns.get_mut("users").unwrap()[0].name = "is_default".into();
        assert_eq!(at(&d, "update users set is_default = default|").items[0].insert, "default");
    }

    #[test]
    fn an_empty_line_ends_a_statement_that_is_complete() {
        for first in ["insert into orders (id) values (1)", "select id from orders where id in (1)"] {
            has(&format!("{first}\n\nupdate users set |"), &["email"]);
            hasnt(&format!("{first}\n\nupdate users set |"), &["total"]);
        }
        assert_eq!(top("select id| from orders where id in (1)\n\nselect * from users"), "id");
        has("with o as (select total from orders)\n\nselect | from o", &["total"]);
        hasnt("insert into sales.invoices (id)\n\nselect | from users", &["amount"]);
    }

    #[test]
    fn ctes_that_share_names_or_read_each_other_often() {
        has("with orders as (select * from orders where total > 5) select | from orders", &["total"]);
        assert_eq!(top("with orders as (select * from orders) select orders.to| from orders"), "total");
        has("with orders as (select | from orders) select 1", &["total"]);
        // The inner one of two with the same name wins.
        has("with a as (select 1 as x) select | from (with a as (select 2 as y) select * from a) s", &["y"]);
        let mut q = "with c0 as (select * from orders)".to_string();
        for i in 1..20 {
            let from: Vec<String> = (0..6).map(|j| format!("c{} t{j}", i - 1)).collect();
            q += &format!(", c{i} as (select * from {})", from.join(" cross join "));
        }
        let t = std::time::Instant::now();
        has(&format!("{q} select | from c19"), &["total"]);
        assert!(t.elapsed().as_secs() < 5, "every query is read once: {:?}", t.elapsed());
    }

    #[test]
    fn mysql_accounts_keep_their_host() {
        let mut d = db(Dialect::MySql);
        d.objects = ["localhost", "%"].map(|h| DbObject::new("user", "", "app", h, "")).into();
        for q in ["drop user ap|", "grant select on orders to ap|"] {
            let got: Vec<_> = at(&d, q).items.into_iter().map(|i| i.insert).collect();
            assert!(got.contains(&"'app'@'localhost'".into()) && got.contains(&"'app'@'%'".into()) && !got.contains(&"app".into()), "{got:?}");
        }
    }

    #[test]
    fn reserved_words_are_quoted_per_dialect() {
        for (d, w) in [(Dialect::MySql, "rows"), (Dialect::MySql, "condition"), (Dialect::Fetch, "LEVEL"), (Dialect::SqlServer, "percent"), (Dialect::Postgres, "window"), (Dialect::Ansi, "order")] {
            assert_ne!(quoted(d, w), w, "{d:?}");
        }
        for (d, w) in [(Dialect::Postgres, "rows"), (Dialect::Postgres, "date"), (Dialect::MySql, "status"), (Dialect::SqlServer, "name")] {
            assert_eq!(quoted(d, w), w, "{d:?}");
        }
    }

    #[test]
    fn one_parenthesis_is_enough() {
        hasnt("select ca|(id as text) from users", &["cast("]);
        assert_eq!(top("create table t (name varc|(50))"), "varchar");
        assert_eq!(top("select * from users where id i|(1)"), "in");
    }

    #[test]
    fn a_partial_index_has_a_condition() {
        assert_eq!(top("create index i on users (id) where em|"), "email");
        has("create index i on users using btree (id) where name is not null and |", &["email"]);
        has("create index i on users (id) where lower(|", &["email"]);
        hasnt("create index i on users (id) where a|", &["as", "after"]);
    }

    #[test]
    fn asks_for_the_columns_it_lacks() {
        let mut d = db(Dialect::Postgres);
        d.columns.clear();
        assert_eq!(at(&d, "select | from users u join orders o on true").missing, ["orders", "users"]);
        assert!(at(&d, "select * from nowhere where |").missing.is_empty());
    }

    #[test]
    fn every_prefix_of_real_queries_is_safe() {
        let q = "WITH a AS (SELECT \"x y\", 'it''s' FROM users u LEFT JOIN orders o ON o.user_id = u.id -- c\n WHERE u.id IN (SELECT 1) /* é */ )\nUPDATE t SET a = $1, b = $$ body; $$ WHERE [x] = `y`; INSERT INTO sales.invoices (id) VALUES (1::int) ON CONFLICT (id) DO UPDATE SET id = excluded.id;";
        for d in [Dialect::Ansi, Dialect::Postgres, Dialect::MySql, Dialect::SqlServer, Dialect::Fetch, Dialect::ClickHouse] {
            let db = db(d);
            for i in (0..=q.len()).filter(|i| q.is_char_boundary(*i)) {
                for text in [q, &q[..i]] {
                    let tables = db.tables.iter().map(|t| (t, false)).collect();
                    complete(text, i, &Schema { dialect: d, tables, columns: &db.columns, fks: &db.fks, objects: &db.objects });
                }
            }
        }
    }
}
