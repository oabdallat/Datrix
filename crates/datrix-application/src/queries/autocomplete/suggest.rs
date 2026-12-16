//! What to offer in each place the cursor can be.

use super::candidates::{Build, fit, quoted};
use super::context::Ctx;
use super::joins::{alias, conditions};
use super::statement::{Col, Cte, Range, Ref, Stmt, last, same};
use super::tokens::{T, Token};
use super::{Completion, Kind};
use crate::queries::sql_words as words;
use datrix_core::{Dialect, TableRef};
use std::collections::BTreeSet;

pub(super) struct Suggest<'a> {
    pub(super) st: &'a Stmt<'a>,
    /// Open parentheses around the cursor, outermost first.
    pub(super) open: &'a [usize],
    /// The queries around the cursor, innermost first.
    pub(super) frames: &'a [Range],
    pub(super) ctes: &'a [Cte],
    /// Tables the query can see.
    pub(super) scope: &'a [Ref],
    pub(super) typed: &'a str,
    /// The statement is written in upper case.
    pub(super) stmt_upper: bool,
    pub(super) b: Build<'a>,
    pub(super) res: Completion,
}

impl<'a> Suggest<'a> {
    /// Behind `a.`: columns of that table or alias, else the tables of that schema.
    pub(super) fn behind_dot(&mut self, owner: &[String], wants_table: bool) {
        let (st, scope, b) = (self.st, self.scope, &mut self.b);
        let one = owner.len() == 1;
        let hit = scope
            .iter()
            .find(|f| one && same(&f.shown, &owner[0]))
            .or_else(|| scope.iter().find(|f| f.path.len() == owner.len() && f.path.iter().zip(owner).all(|(a, b)| same(a, b))))
            // `excluded.` in an upsert is the row that was to be inserted.
            .or_else(|| scope.last().filter(|_| one && same(&owner[0], "excluded")));
        if !wants_table {
            let cte = Ref { path: owner.to_vec(), ..Default::default() };
            for c in st.cols(hit.unwrap_or(&cte), self.ctes, 0) {
                b.column(0, &c, "", false);
            }
        }
        if b.found.is_empty() && hit.is_none() {
            let s = owner.last().map(String::as_str).unwrap_or_default();
            b.tables(1, Some(s));
            if !wants_table {
                for o in st.schema.objects.iter().filter(|o| matches!(o.kind.as_str(), "function" | "procedure") && o.schema.eq_ignore_ascii_case(s)) {
                    let name = o.name.split('(').next().unwrap_or(&o.name);
                    let insert = format!("{}{}", b.name(name), if b.paren { "" } else { "(" });
                    b.push(fit(name, &b.typed), 2, Kind::Routine, &o.name, insert, &o.kind);
                }
            }
        }
        (self.res.preselect, self.res.auto) = (true, true);
    }

    pub(super) fn in_context(&mut self, ctx: &Ctx) {
        self.res.preselect = !self.typed.is_empty();
        self.res.auto = matches!(ctx, Ctx::Tables { .. } | Ctx::Columns(_) | Ctx::Names(_) | Ctx::Type | Ctx::Objects(_));
        match ctx {
            Ctx::Nothing => {}
            Ctx::Start => self.start(),
            Ctx::Tables { join } => self.tables(*join),
            Ctx::AfterTable { named } => self.after_table(*named),
            Ctx::Operand(clause) => self.operand(clause),
            Ctx::AfterOperand(clause) => self.after_operand(clause),
            Ctx::Columns(path) => self.columns(path),
            Ctx::Names(names) => {
                for n in names {
                    self.b.column(0, &Col { name: n.clone(), ty: String::new(), pk: false }, "", false);
                }
            }
            Ctx::Type => {
                self.b.types(0);
                // `int` or `varchar` is a whole type: Enter must not turn it into another one.
                self.res.preselect &= !words::is_type(self.b.d, self.typed);
            }
            Ctx::Objects(kinds) => self.objects(kinds),
            Ctx::Words(list) => self.words(list),
        }
    }

    /// Columns and names of the tables in scope.
    fn scope_cols(&mut self, prio: u8) {
        let b = &mut self.b;
        let all: Vec<(&Ref, Vec<Col>)> = self.scope.iter().map(|f| (f, self.st.cols(f, self.ctes, 0))).collect();
        for (f, cols) in &all {
            for c in cols {
                let shared = all.iter().filter(|(_, o)| o.iter().any(|x| x.name.eq_ignore_ascii_case(&c.name))).count() > 1;
                b.column(prio, c, &f.shown, shared);
            }
        }
        for f in self.scope {
            let what = if f.sub.is_some() { "subquery".to_string() } else { f.path.join(".") };
            let shown = f.shown.trim_matches(['"', '`', '[', ']']).to_string();
            b.push(fit(&shown, &b.typed).filter(|_| b.quote.is_none() || f.shown != shown), prio + 1, Kind::Alias, &shown, format!("{}.", f.shown), &what);
        }
    }

    /// Tables before the cursor that are real ones, for the JOIN suggestions.
    fn real_tables(&self) -> Vec<(&'a Ref, &'a TableRef)> {
        let st = self.st;
        self.scope.iter().filter(|f| f.end <= st.cur && f.sub.is_none()).filter_map(|f| Some((f, &st.table(&f.path)?.name))).collect()
    }

    fn start(&mut self) {
        if self.open.is_empty() {
            self.b.words(0, words::START);
            self.b.words(1, words::start_extra(self.b.d));
            return;
        }
        self.b.words(0, &["SELECT", "WITH", "VALUES"]);
        if self.st.was(2, &["IN", "EXISTS"]) {
            self.scope_cols(2);
        }
    }

    fn tables(&mut self, join: bool) {
        let st = self.st;
        self.res.wants_fks = join;
        // Not where the table typed here has its alias or condition already.
        let bare = st.toks.get(st.cur).is_none_or(|t| !t.any(&["ON", "USING", "AS"]) && (t.gap || !matches!(t.t, T::Word) || t.any(words::NOT_ALIAS)));
        if join && bare && self.b.quote.is_none() {
            self.whole_joins();
        }
        let b = &mut self.b;
        for c in self.ctes {
            let insert = b.name(&c.name);
            b.push(fit(&c.name, &b.typed), 1, Kind::Alias, &c.name, insert, "WITH query");
        }
        b.tables(1, None);
        b.schemas(2);
        if st.was(1, &["FROM", "JOIN", ","]) && !self.typed.is_empty() {
            b.words(5, &["LATERAL", "SELECT"]);
        }
        if st.was(1, &["TABLE"]) {
            b.words(5, &["IF EXISTS"]);
        }
    }

    /// `JOIN |`: every related table with its condition.
    fn whole_joins(&mut self) {
        let (st, d, scope) = (self.st, self.b.d, self.scope);
        for (f, table) in self.real_tables() {
            let related = |k: &'a datrix_core::ForeignKey| if k.table == *table { Some(&k.ref_table) } else if k.ref_table == *table { Some(&k.table) } else { None };
            let others: BTreeSet<&TableRef> = st.schema.fks.iter().filter_map(related).collect();
            for o in others {
                let name = o.parts().map(|p| quoted(d, p)).collect::<Vec<_>>().join(".");
                // Follow the statement's own style: aliases where it uses them (a self-join needs one).
                let a = (f.aliased || scope.iter().any(|f| same(&f.shown, &o.name))).then(|| alias(d, &o.name, scope));
                let shown = a.clone().unwrap_or_else(|| quoted(d, &o.name));
                for cond in conditions(st, d, (o, &shown), (table, &f.shown)) {
                    let on = if self.stmt_upper { "ON" } else { "on" };
                    let cond = if self.stmt_upper { cond } else { cond.replace(" AND ", " and ") };
                    let text = format!("{name}{} {on} {cond}", a.as_ref().map(|a| format!(" {a}")).unwrap_or_default());
                    self.b.push(fit(&o.to_string(), &self.b.typed), 0, Kind::Join, &text, text.clone(), "foreign key");
                }
            }
        }
    }

    /// `ON |`: how the last table relates to the ones before it.
    fn join_conditions(&mut self) {
        let mut tables = self.real_tables();
        tables.sort_by_key(|(f, _)| f.end);
        let Some(((f, table), rest)) = tables.split_last() else { return };
        for (g, other) in rest.iter().rev() {
            for cond in conditions(self.st, self.b.d, (table, &f.shown), (other, &g.shown)) {
                self.b.push(fit(&cond, &self.b.typed), 0, Kind::Join, &cond, cond.clone(), "join condition");
            }
        }
    }

    fn after_table(&mut self, named: bool) {
        let (st, b) = (self.st, &mut self.b);
        self.res.preselect &= named;
        match st.clause(st.branch(self.frames[0], st.cur), st.cur) {
            "UPDATE" => b.words(0, &["SET"]),
            "INTO" => {
                if let Some(f) = self.scope.iter().filter(|f| f.end <= st.cur).max_by_key(|f| f.end) {
                    let cols = st.cols(f, self.ctes, 0);
                    if !cols.is_empty() && !b.paren && self.typed.is_empty() {
                        let values = if b.upper { "VALUES" } else { "values" };
                        let text = format!("({}) {values} (", names(b.d, &cols));
                        b.push(Some(1), 0, Kind::Join, &text, text.clone(), "every column");
                    }
                }
                b.words(1, &["VALUES", "SELECT", "DEFAULT VALUES", "RETURNING"]);
            }
            clause => {
                b.words(if clause == "JOIN" { 0 } else { 4 }, &["ON", "USING ("]);
                b.words(1, &["WHERE"]);
                b.words(2, words::JOINS);
                b.words(3, &["GROUP BY", "ORDER BY", "HAVING"]);
                b.words(3, words::limit(b.d));
                b.words(4, &["AS", "SET", "UNION", "UNION ALL", "EXCEPT", "INTERSECT", "FOR UPDATE", "CROSS JOIN LATERAL"]);
            }
        }
    }

    fn operand(&mut self, clause: &str) {
        let st = self.st;
        if clause == "ON" {
            self.res.wants_fks = true;
            if self.b.quote.is_none() && st.was(1, &["ON", "AND"]) {
                self.join_conditions();
            }
        }
        if clause != "VALUES" {
            self.scope_cols(1);
        }
        if matches!(clause, "ORDER" | "GROUP") {
            self.select_names();
        }
        if self.scope.is_empty() && clause == "SELECT" && !self.typed.is_empty() {
            // No FROM yet: columns of the tables seen so far.
            for (t, cols) in st.schema.columns {
                for c in cols {
                    self.b.column(3, &Col { name: c.name.clone(), ty: c.data_type.clone(), pk: c.primary_key }, &t.to_string(), false);
                }
            }
        }
        let b = &mut self.b;
        let keyword = st.prev(1).is_some_and(|t| t.t == T::Word || t.s == ",");
        self.res.auto = keyword && !b.found.is_empty() && !matches!(clause, "VALUES" | "");
        if st.was(1, &["SELECT"]) {
            b.words(3, &["DISTINCT"]);
            if b.d == Dialect::SqlServer {
                b.words(3, &["TOP 100"]);
            }
        }
        if matches!(clause, "VALUES" | "SET") {
            b.words(1, &["DEFAULT"]);
        }
        b.functions(2);
        b.objects(2, &["function", "aggregate"]);
        b.words(3, words::OPERAND);
        if st.was(1, &["("]) {
            b.words(3, &["SELECT", "DISTINCT"]);
        }
        if st.was(1, &["CASE"]) {
            b.words(0, &["WHEN"]);
        }
    }

    /// Names given in the select list, for ORDER BY and GROUP BY.
    fn select_names(&mut self) {
        let (st, b) = (self.st, &mut self.b);
        let known = b.found.len();
        for c in st.outputs(st.branch(self.frames[0], st.cur), self.ctes, 0) {
            if !b.found[..known].iter().any(|(_, _, i)| last(&i.label).eq_ignore_ascii_case(&c.name)) {
                b.column(0, &c, "", false);
            }
        }
    }

    fn after_operand(&mut self, clause: &str) {
        let (st, b) = (self.st, &mut self.b);
        let next_clauses: &[&str] = match clause {
            "SELECT" => &["FROM", "AS", "INTO", "OVER (", "FILTER (WHERE"],
            "WHERE" | "PREWHERE" => &["GROUP BY", "ORDER BY", "UNION", "UNION ALL", "RETURNING"],
            "ON" | "JOIN" | "USING" => &["WHERE", "JOIN", "LEFT JOIN", "INNER JOIN", "RIGHT JOIN", "FULL JOIN", "CROSS JOIN", "GROUP BY", "ORDER BY", "SET", "DO NOTHING", "DO UPDATE SET"],
            "GROUP" => &["HAVING", "ORDER BY", "WITH ROLLUP"],
            "HAVING" => &["ORDER BY"],
            "ORDER" => &["DESC", "ASC", "NULLS LAST", "NULLS FIRST"],
            "SET" => &["WHERE", "FROM", "RETURNING"],
            "VALUES" if b.d == Dialect::MySql => &["ON DUPLICATE KEY UPDATE"],
            "VALUES" => &["RETURNING", "ON CONFLICT"],
            _ => &[],
        };
        let count = |w: &str| st.toks[..st.cur].iter().filter(|t| t.is(w)).count();
        let case = count("CASE") > count("END");
        if case {
            b.words(0, words::CASE);
        }
        let condition = matches!(clause, "WHERE" | "PREWHERE" | "ON" | "HAVING") || case;
        if condition {
            b.words(1, words::COMPARE);
            b.words(1, words::compare_extra(b.d));
        }
        b.words(if clause == "ORDER" || clause == "SELECT" { 0 } else { 2 }, next_clauses);
        if !matches!(clause, "SELECT" | "SET" | "VALUES" | "RETURNING") {
            b.words(3, words::limit(b.d));
        }
        if !condition && clause != "VALUES" {
            b.words(4, words::COMPARE);
        }
        // `SELECT total t|`: may be the start of an alias. Behind a `*` or inside an expression it is not.
        let star = st.prev(1).is_some_and(|t| t.s == "*");
        self.res.preselect &= star || case || !matches!(clause, "SELECT" | "RETURNING");
    }

    /// Columns of the table at `path`; of both sides of the join when it is empty (`USING (|)`).
    fn columns(&mut self, path: &[String]) {
        let (st, b) = (self.st, &mut self.b);
        let mut cols: Vec<Col> = if path.is_empty() {
            let all: Vec<Vec<Col>> = self.scope.iter().filter(|f| f.end <= st.cur).map(|f| st.cols(f, self.ctes, 0)).collect();
            let shared = |c: &&Col| all.iter().skip(1).any(|o| o.iter().any(|x| x.name.eq_ignore_ascii_case(&c.name)));
            all.first().into_iter().flatten().filter(shared).cloned().collect()
        } else {
            st.cols(&Ref { path: path.to_vec(), ..Default::default() }, self.ctes, 0)
        };
        // Not the ones already in the list.
        let from = self.open.last().map_or(st.cur, |o| *o);
        let used: Vec<String> = st.toks[from..st.cur].iter().filter_map(Token::ident).collect();
        cols.retain(|c| !used.iter().any(|u| u.eq_ignore_ascii_case(&c.name)));
        if !self.open.is_empty() && cols.len() > 1 && self.typed.is_empty() && b.quote.is_none() && !path.is_empty() {
            let list = names(b.d, &cols);
            b.push(Some(1), 0, Kind::Join, &list, list.clone(), "every column");
        }
        for c in &cols {
            b.column(1, c, &path.join("."), false);
        }
    }

    fn objects(&mut self, kinds: &[&str]) {
        let b = &mut self.b;
        if kinds.contains(&"view") {
            for (t, _) in self.st.schema.tables.iter().filter(|(t, sys)| t.is_view && !sys) {
                let insert = b.table(&t.name);
                let label = t.name.to_string();
                b.push(fit(&label, &b.typed), 0, Kind::View, &label, insert, "view");
            }
        }
        b.objects(0, kinds);
        b.words(5, &["IF EXISTS"]);
    }

    fn words(&mut self, list: &[&'static str]) {
        self.b.words(0, list);
        if list.is_empty() && !self.typed.is_empty() {
            // A statement this does not know: anything might fit.
            self.b.tables(1, None);
            self.b.words(2, words::RESERVED);
        }
        let new_column = list.first() == words::TABLE_RULES.first() && !self.open.is_empty();
        self.res.preselect &= !new_column;
    }
}

fn names(d: Dialect, cols: &[Col]) -> String {
    cols.iter().map(|c| quoted(d, &c.name)).collect::<Vec<_>>().join(", ")
}
