//! Where the cursor is in the statement, and so what kind of thing fits there.

use super::statement::{Range, SET_OPS, Stmt};
use super::tokens::{T, Token};
use crate::queries::sql_words as words;
use datrix_core::Dialect;

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Ctx {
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

const TABLE: Ctx = Ctx::Tables { join: false };

fn only(list: &[&'static str]) -> Ctx {
    Ctx::Words(list.to_vec())
}

/// What ALTER, DROP and CREATE name behind the word `t`.
fn objects(t: &Token) -> Option<Ctx> {
    Some(match t.s.to_ascii_uppercase().as_str() {
        "TABLE" => TABLE,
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
}

/// The cursor's surroundings, read once for all the rules below.
struct Around<'s> {
    /// The token before the cursor.
    prev: &'s Token<'s>,
    /// Open parentheses, outermost first.
    open: &'s [usize],
    /// What the innermost parentheses hold, else the whole statement.
    frame: Range,
    /// The query outside all parentheses.
    top: Range,
}

impl Stmt<'_> {
    /// Each rule answers when it knows the place; the first one that does wins.
    pub(super) fn context(&self) -> Ctx {
        let Some(prev) = self.prev(1) else { return Ctx::Start };
        let open = self.open();
        let frame = open.last().map_or((0, self.toks.len()), |o| (o + 1, self.close(*o, self.toks.len())));
        let at = Around { prev, open: &open, frame, top: self.branch((0, self.toks.len()), self.cur) };
        self.in_operator(&at)
            .or_else(|| self.in_upsert(&at))
            .or_else(|| self.in_parens(&at))
            .or_else(|| self.behind_word(&at))
            .or_else(|| self.outside_query(&at))
            .unwrap_or_else(|| self.in_query(&at))
    }

    pub(super) fn prev(&self, n: usize) -> Option<&Token<'_>> {
        self.cur.checked_sub(n).map(|i| &self.toks[i])
    }

    /// The token `n` before the cursor is one of `words`.
    pub(super) fn was(&self, n: usize, words: &[&str]) -> bool {
        self.prev(n).is_some_and(|t| t.any(words))
    }

    /// The statement starts with `word`.
    fn verb(&self, word: &str) -> bool {
        self.cur > 0 && self.toks[0].is(word)
    }

    /// One of `words` stands before token `to`.
    fn has(&self, to: usize, words: &[&str]) -> bool {
        self.toks[..to].iter().any(|t| t.any(words))
    }

    fn inserts(&self) -> bool {
        self.verb("INSERT") || self.verb("REPLACE")
    }

    /// In the condition of a partial index.
    fn partial_index(&self) -> bool {
        self.verb("CREATE") && self.has(self.cur, &["INDEX"]) && self.has(self.cur, &["WHERE"])
    }

    /// Columns of the table the statement writes to.
    fn target(&self, at: &Around) -> Ctx {
        Ctx::Columns(self.refs(at.top).first().map(|f| f.path.clone()).unwrap_or_default())
    }

    /// Last clause keyword of `r` before token `to`.
    pub(super) fn clause(&self, r: Range, to: usize) -> &'static str {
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

    /// `x::|`, `x IS NOT |`, and a FROM that names no table.
    fn in_operator(&self, at: &Around) -> Option<Ctx> {
        if at.prev.s == ":" {
            return Some(if self.was(2, &[":"]) { Ctx::Type } else { Ctx::Nothing }); // value::type, or a :parameter
        }
        if at.prev.is("NOT") && self.was(2, &["IS"]) {
            return Some(only(&["NULL", "TRUE", "FALSE", "DISTINCT FROM"]));
        }
        (at.prev.is("FROM") && (self.has_own_from(at.frame) || self.distinct_from(self.cur - 1))).then_some(Ctx::Operand("SELECT"))
    }

    /// `INSERT ... ON |` and `ON DUPLICATE KEY UPDATE |`.
    fn in_upsert(&self, at: &Around) -> Option<Ctx> {
        if !self.inserts() {
            return None;
        }
        if at.prev.is("ON") && at.open.is_empty() && self.has(self.cur, &["VALUES"]) {
            return Some(only(if self.schema.dialect == Dialect::MySql { &["DUPLICATE KEY UPDATE"] } else { &["CONFLICT"] }));
        }
        (at.prev.is("UPDATE") && self.was(2, &["KEY"])).then(|| self.target(at))
    }

    fn in_parens(&self, at: &Around) -> Option<Ctx> {
        let o = *at.open.last()?;
        let before = self.toks[..o].last();
        let led_by = |w: &[&str]| before.is_some_and(|t| t.any(w));
        let outer = at.open.len().checked_sub(2).map_or(0, |i| at.open[i] + 1);
        // A list rather than a query.
        let is_list = !self.toks.get(o + 1).is_some_and(|t| o + 1 < self.cur && t.any(&["SELECT", "WITH"]));
        if is_list && let Some(c) = self.in_window(at, o).or_else(|| self.in_list(at, o, outer)) {
            return Some(c);
        }
        if led_by(&["CAST", "TRY_CAST"]) && at.prev.is("AS") {
            return Some(Ctx::Type);
        }
        let query = led_by(&["AS", "FROM", "JOIN", "EXISTS", "IN"]) || (led_by(&[","]) && matches!(self.clause((outer, o), o), "FROM" | "JOIN"));
        (at.prev.s == "(" && query).then_some(Ctx::Start)
    }

    /// `OVER (|)`.
    fn in_window(&self, at: &Around, o: usize) -> Option<Ctx> {
        if !self.toks[..o].last().is_some_and(|t| t.is("OVER")) {
            return None;
        }
        if at.prev.s == "(" {
            return Some(only(&["PARTITION BY", "ORDER BY"]));
        }
        let behind_value = !at.prev.any(&["BY", ",", "PARTITION", "ORDER"]) && (at.prev.t != T::Punct || at.prev.s == ")");
        behind_value.then(|| only(&["ORDER BY", "DESC", "ASC", "ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW", "NULLS LAST"]))
    }

    /// In the list that opens at `o`, itself inside what starts at `outer`.
    fn in_list(&self, at: &Around, o: usize, outer: usize) -> Option<Ctx> {
        let create = self.verb("CREATE");
        let led_by = |w: &[&str]| self.toks[..o].last().is_some_and(|t| t.any(w));
        if led_by(&["CONFLICT"]) && self.inserts() {
            return Some(self.target(at));
        }
        // PRIMARY KEY (, FOREIGN KEY (, UNIQUE (
        if led_by(&["KEY", "UNIQUE"]) {
            if self.verb("ALTER") {
                return Some(self.path(2, o).map_or(Ctx::Nothing, |(path, ..)| Ctx::Columns(path)));
            }
            if create && at.open.len() > 1 {
                return Some(Ctx::Names(self.defined((outer, o))));
            }
        }
        if led_by(&["USING"]) && self.clause((outer, o), o) == "USING" {
            return Some(Ctx::Columns(vec![]));
        }
        if let Some((path, lead)) = self.named_before(o, outer)
            && (lead.any(&["INTO", "REFERENCES"]) || (lead.is("ON") && create))
        {
            return Some(if at.prev.s == "(" || at.prev.s == "," { Ctx::Columns(path) } else { Ctx::Nothing });
        }
        // CREATE INDEX i ON t USING gin (...)
        if create
            && !self.partial_index()
            && let Some(on) = self.toks[..o].iter().position(|t| t.is("ON")).filter(|_| self.has(o, &["INDEX"]))
            && let Some((path, ..)) = self.path(on + 1, o)
        {
            return Some(Ctx::Columns(path));
        }
        (create && at.open.len() == 1 && self.has(o, &["TABLE"]) && !self.has(o, &["AS"])).then(|| self.in_definition(at))
    }

    /// Names of the columns a CREATE TABLE defines in `r`.
    fn defined(&self, r: Range) -> Vec<String> {
        let own = self.flat(r);
        let first = own.iter().enumerate().filter(|(n, _)| *n == 0 || self.toks[own[n - 1]].s == ",").map(|(_, i)| &self.toks[*i]);
        first.filter(|t| !t.any(&["PRIMARY", "FOREIGN", "UNIQUE", "CONSTRAINT", "CHECK"])).filter_map(Token::ident).collect()
    }

    /// The table named right before the `(` at `o`, and the word before it.
    fn named_before(&self, o: usize, outer: usize) -> Option<(Vec<String>, Token<'_>)> {
        let mut s = o;
        let mut path = vec![];
        while s > outer && matches!(self.toks[s - 1].t, T::Quoted | T::Word) {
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
    }

    /// In a column definition of CREATE TABLE: name, type, rules.
    fn in_definition(&self, at: &Around) -> Ctx {
        let prev = at.prev;
        if prev.is("REFERENCES") {
            return TABLE;
        }
        if prev.is("DEFAULT") {
            return Ctx::Operand("VALUES");
        }
        if prev.is("CONSTRAINT") {
            return Ctx::Nothing;
        }
        match self.flat(at.frame).into_iter().filter(|i| *i < self.cur).rev().take_while(|i| self.toks[*i].s != ",").count() {
            0 => only(words::TABLE_RULES),
            1 if !prev.any(&["PRIMARY", "FOREIGN", "UNIQUE", "CHECK"]) => Ctx::Type,
            _ => only(words::FOLLOW.iter().find(|(k, _)| prev.is(k)).map_or(words::COLUMN_RULES, |f| f.1)),
        }
    }

    /// Behind a word that only a few others can follow.
    fn behind_word(&self, at: &Around) -> Option<Ctx> {
        let prev = at.prev;
        if let Some((_, next)) = words::FOLLOW.iter().find(|(k, _)| prev.is(k)) {
            let call = prev.any(&["LEFT", "RIGHT"]) && !matches!(self.clause(self.branch(at.frame, self.cur), self.cur), "FROM" | "JOIN" | "ON" | "USING");
            let list_word = prev.any(&["INSERT", "DELETE", "TRUNCATE", "MERGE"]) && !self.verb(prev.s);
            if !call && !list_word {
                return Some(if prev.is("TRUNCATE") { TABLE } else { only(next) });
            }
        }
        (prev.is("EXPLAIN") || (prev.is("ANALYZE") && self.verb("EXPLAIN"))).then_some(Ctx::Start)
    }

    /// Statements that are not queries.
    fn outside_query(&self, at: &Around) -> Option<Ctx> {
        if !at.open.is_empty() {
            return None;
        }
        let prev = at.prev;
        if self.verb("ALTER") && self.cur > 2 && self.toks[1].is("TABLE") {
            return Some(self.in_alter_table(prev));
        }
        if let Some(c) = self.in_ddl(prev) {
            return Some(c);
        }
        if self.verb("GRANT") || self.verb("REVOKE") {
            return Some(if prev.any(&["ON", "TABLE"]) {
                TABLE
            } else if prev.any(&["TO", "FROM"]) {
                Ctx::Objects(&["user", "role", "login"])
            } else {
                only(words::PRIVILEGES)
            });
        }
        if self.cur == 1 {
            if prev.any(&["CALL", "EXEC", "EXECUTE"]) {
                return Some(Ctx::Objects(&["procedure", "function"]));
            }
            if prev.is("USE") {
                return Some(Ctx::Objects(&["database", "schema"]));
            }
            if prev.any(&["DESCRIBE", "DESC", "VACUUM", "ANALYZE", "REINDEX", "COPY"]) {
                return Some(TABLE);
            }
            if prev.is("SHOW") {
                return Some(if self.schema.dialect == Dialect::MySql { only(words::MYSQL_SHOW) } else { Ctx::Nothing });
            }
        }
        if prev.is("TABLE") {
            return Some(TABLE);
        }
        if self.verb("PRAGMA") && self.cur == 1 {
            return Some(only(&["table_info(", "foreign_key_list(", "index_list(", "foreign_keys", "journal_mode", "integrity_check", "database_list"]));
        }
        let unknown = ["SET", "PRAGMA", "COMMIT", "ROLLBACK", "SAVEPOINT", "DECLARE"].iter().any(|w| self.verb(w)) || (self.verb("SHOW") && !prev.is("FROM"));
        unknown.then_some(Ctx::Nothing)
    }

    fn in_alter_table(&self, prev: &Token) -> Ctx {
        let at = (2..self.cur).find(|i| !self.toks[*i].any(&["IF", "EXISTS", "ONLY"]));
        let Some((path, _, end)) = at.and_then(|at| self.path(at, self.cur)) else { return TABLE };
        let was = |n: usize, w: &[&str]| self.was(n, w);
        if self.cur == end || prev.s == "," {
            only(words::ALTER_TABLE)
        } else if prev.is("ADD") {
            only(&["COLUMN", "CONSTRAINT", "PRIMARY KEY (", "FOREIGN KEY (", "UNIQUE (", "CHECK ("])
        } else if prev.any(&["TO", "CONSTRAINT"]) || (prev.is("COLUMN") && was(2, &["ADD"])) {
            Ctx::Nothing
        } else if prev.any(&["COLUMN", "DROP", "RENAME", "MODIFY", "ALTER", "CHANGE"]) {
            Ctx::Columns(path)
        } else if prev.is("REFERENCES") {
            TABLE
        } else if prev.is("TYPE") || was(2, &["ADD", "MODIFY"]) || (was(2, &["COLUMN"]) && (was(3, &["ADD", "MODIFY"]) || (was(3, &["ALTER"]) && self.schema.dialect == Dialect::SqlServer))) {
            Ctx::Type
        } else if was(2, &["COLUMN", "ALTER"]) {
            only(if was(3, &["RENAME"]) { &["TO"] } else { &["TYPE", "SET NOT NULL", "DROP NOT NULL", "SET DEFAULT", "DROP DEFAULT"] })
        } else {
            only(words::COLUMN_RULES)
        }
    }

    /// CREATE, DROP and ALTER, up to the query a CREATE may end in.
    fn in_ddl(&self, prev: &Token) -> Option<Ctx> {
        let (verb, list) = [("CREATE", words::CREATE), ("DROP", words::DROP), ("ALTER", words::ALTER)].into_iter().find(|(v, _)| self.verb(v))?;
        if self.toks[1..self.cur].iter().all(|t| t.any(&["OR", "REPLACE", "TEMP", "TEMPORARY", "UNIQUE", "MATERIALIZED"])) {
            return Some(only(list));
        }
        if prev.is("ON") && self.has(self.cur, &["INDEX", "TRIGGER"]) {
            return Some(TABLE);
        }
        if verb != "CREATE" {
            let named = if prev.is("EXISTS") { self.toks[..self.cur].iter().rev().find(|t| !t.any(&["IF", "EXISTS"])) } else { Some(prev) };
            return Some(named.and_then(objects).unwrap_or_else(|| only(&["IF EXISTS", "CASCADE", "RESTRICT", "RENAME TO", "OWNER TO", "SET"])));
        }
        if prev.is("AS") {
            return Some(Ctx::Start);
        }
        if self.partial_index() || self.has(self.cur, &["SELECT", "INSERT", "UPDATE", "DELETE", "WITH"]) {
            return None;
        }
        let new_name = objects(prev).is_some() || prev.is("EXISTS");
        Some(if new_name { Ctx::Nothing } else { only(&["AS", "ON", "IF NOT EXISTS", "BEFORE", "AFTER", "FOR EACH ROW", "EXECUTE FUNCTION", "RETURNS", "LANGUAGE"]) })
    }

    /// The clause the cursor is in and the query it belongs to. An expression in parentheses belongs to the clause
    /// around it: the last value tells whether that is so.
    fn clause_around(&self, at: &Around) -> (&'static str, Range, bool) {
        for o in at.open.iter().rev() {
            let b = self.branch((o + 1, self.close(*o, self.toks.len())), self.cur);
            let c = self.clause(b, self.cur);
            if !c.is_empty() {
                return (c, b, Some(o) != at.open.last());
            }
        }
        let b = self.branch(at.top, self.cur);
        (self.clause(b, self.cur), b, !at.open.is_empty())
    }

    /// Queries and INSERT / UPDATE / DELETE.
    fn in_query(&self, at: &Around) -> Ctx {
        let prev = at.prev;
        let (clause, branch, in_parens) = self.clause_around(at);
        let next_table = prev.any(&["FROM", "JOIN", "INTO", "ONLY", "APPLY"])
            || (prev.is("UPDATE") && clause == "UPDATE")
            || (prev.is("USING") && (self.verb("MERGE") || self.verb("DELETE")))
            || (prev.s == "," && !in_parens && clause == "FROM");
        if next_table {
            return Ctx::Tables { join: prev.is("JOIN") };
        }
        if prev.is("WITH") && clause.is_empty() {
            return only(&["RECURSIVE"]);
        }
        if prev.any(&["AS", "RECURSIVE"]) {
            return Ctx::Nothing;
        }
        if clause.is_empty() {
            // Behind `WITH x AS (...)`, or a statement this does not know.
            return if prev.s == ")" && self.verb("WITH") { only(&["SELECT", "INSERT INTO", "UPDATE", "DELETE FROM", "AS"]) } else if prev.s == "(" { Ctx::Operand("") } else { only(&[]) };
        }
        if clause == "SET" && (prev.is("SET") || (prev.s == "," && !in_parens)) {
            return self.target(at);
        }
        if matches!(clause, "LIMIT" | "OFFSET" | "FETCH") {
            return if prev.t == T::Literal { only(&["OFFSET", "FOR UPDATE", "UNION ALL"]) } else { Ctx::Nothing };
        }
        if self.wants_value(prev) {
            return Ctx::Operand(clause);
        }
        if !in_parens && matches!(clause, "FROM" | "JOIN" | "UPDATE" | "INTO" | "USING") {
            // Behind a `)` that ends a subquery or a table function, its alias may be typed.
            let source = prev.s == ")" && !matches!(clause, "INTO") && (clause != "USING" || self.verb("MERGE"));
            let named = self.refs(branch).iter().find(|f| f.end == self.cur).map_or(!source, |f| f.aliased);
            return Ctx::AfterTable { named };
        }
        Ctx::AfterOperand(clause)
    }

    /// A value comes behind `prev`: an operator, or a word such as WHERE or AND.
    fn wants_value(&self, prev: &Token) -> bool {
        let top = |n: usize| self.was(n, &["TOP"]);
        // `SELECT *` is a whole value; `a *` is not.
        let star = prev.s == "*" && self.prev(2).is_none_or(|t| t.any(&["SELECT", ",", ".", "DISTINCT", "ALL", "("]) || (t.t == T::Literal && top(3)));
        (prev.t == T::Punct && !matches!(prev.s, ")" | "]") && !star)
            || prev.any(&[
                "SELECT", "WHERE", "PREWHERE", "AND", "OR", "NOT", "ON", "BY", "HAVING", "IN", "LIKE", "ILIKE", "REGEXP", "RLIKE", "GLOB", "BETWEEN", "WHEN", "THEN", "ELSE", "CASE", "DISTINCT", "ALL", "ANY", "SOME", "RETURNING",
                "VALUES",
            ])
            || (prev.t == T::Literal && top(2))
    }
}
