//! SQL autocomplete. [`complete`] reads the statement around the cursor (clause, tables in scope, aliases, CTEs,
//! subqueries) and offers what fits there: tables after FROM, columns of the tables in use, whole JOINs from the
//! foreign keys, functions, types and keywords. It never asks the database: tables whose columns it would need
//! are named in [`Completion::missing`] so the caller can load them.

mod candidates;
mod context;
mod joins;
mod statement;
mod suggest;
#[cfg(test)]
mod tests;
mod tokens;

use candidates::Build;
use datrix_core::{ColumnInfo, DbObject, Dialect, ForeignKey, TableInfo, TableRef};
use statement::{Cte, Range, Ref, Stmt};
use std::collections::{BTreeMap, BTreeSet};
use suggest::Suggest;
use tokens::{End, T, Token, lex, new_paragraph, word_char};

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
    pub columns: &'a BTreeMap<TableRef, Vec<ColumnInfo>>,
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
    pub missing: Vec<TableRef>,
    /// Foreign keys would add JOIN suggestions here.
    pub wants_fks: bool,
}

/// The word being typed, and what stands before it.
struct Typed<'a> {
    /// Every token before the word.
    toks: Vec<Token<'a>>,
    start: usize,
    end: usize,
    /// The opening quote when the name is quoted.
    quote: Option<char>,
    /// The word stands behind an empty line.
    paragraph: bool,
}

/// None where nothing can be offered: in strings, comments, numbers and parameters.
fn typed_word(text: &str, cursor: usize, d: Dialect) -> Option<Typed<'_>> {
    let (toks, end) = lex(text, 0, cursor, d);
    let mut w = Typed { toks, start: cursor, end: cursor, quote: None, paragraph: false };
    match end {
        End::Text => return None,
        End::Quoted(at) => {
            // `"Us|"`: the closing quote goes with the name.
            let open = text[at..].chars().next().unwrap_or('"');
            let close = if open == '[' { ']' } else { open };
            (w.quote, w.start) = (Some(open), at);
            let rest = &text[cursor..];
            let n = rest.find(|c: char| !word_char(c)).unwrap_or(rest.len());
            if rest[n..].starts_with(close) {
                w.end = cursor + n + 1;
            }
        }
        End::Code => {
            if let Some(t) = w.toks.last().filter(|t| t.at + t.s.len() == cursor) {
                match t.t {
                    T::Word if t.s.starts_with(['@', '#']) => return None,
                    T::Word => {
                        w.start = t.at;
                        w.end = cursor + text[cursor..].find(|c| !word_char(c)).unwrap_or(text.len() - cursor);
                        w.paragraph = w.toks.pop().is_some_and(|t| t.gap);
                    }
                    T::Quoted | T::Literal => return None,
                    T::Punct | T::Sep => {}
                }
            }
        }
    }
    Some(w)
}

/// Takes `a.b.` off the end of `toks`. None when something else than a name stands before the dot.
fn take_owner(toks: &mut Vec<Token>) -> Option<Vec<String>> {
    let mut owner = vec![];
    while toks.last().is_some_and(|t| t.s == ".") {
        owner.insert(0, toks.len().checked_sub(2).and_then(|i| toks[i].ident())?);
        toks.truncate(toks.len() - 2);
    }
    Some(owner)
}

/// The statement around the word: `toks` back to the last separator, and what follows the word up to the next one.
/// Also the index of the first token behind the cursor.
fn statement<'a>(text: &'a str, mut toks: Vec<Token<'a>>, word: std::ops::Range<usize>, d: Dialect) -> (Vec<Token<'a>>, usize) {
    // BEGIN and LOOP open a block of statements in a routine's body.
    let ends = |t: &Token| t.t == T::Sep || t.any(&["BEGIN", "LOOP"]);
    let cut = (0..toks.len()).rev().find(|i| ends(&toks[*i]) || new_paragraph(&toks[..*i], &toks[*i]));
    if let Some(i) = cut {
        toks.drain(..i + usize::from(ends(&toks[i])));
    }
    let cur = toks.len();
    for mut t in lex(text, word.end, text.len(), d).0 {
        // Right behind the typed word, that word is what stands before `t`, not the token in front of it.
        let before = if toks.len() == cur && !word.is_empty() { &[] } else { &toks[..] };
        if t.t == T::Sep || new_paragraph(before, &t) {
            break;
        }
        if toks.len() == cur && text[word.end..t.at].contains('\n') {
            t.gap = true; // on a later line: not the alias of a table typed here
        }
        toks.push(t);
    }
    (toks, cur)
}

/// What can be typed at byte `cursor` of `text`.
pub fn complete(text: &str, cursor: usize, schema: &Schema) -> Completion {
    let d = schema.dialect;
    let nothing = Completion { start: cursor, end: cursor, ..Default::default() };
    if !text.is_char_boundary(cursor) {
        return nothing;
    }
    let Some(Typed { mut toks, start, end, quote, paragraph }) = typed_word(text, cursor, d) else { return nothing };
    let typed = &text[start + usize::from(quote.is_some())..cursor];
    let Some(owner) = take_owner(&mut toks) else { return Completion { start, end, ..Default::default() } };
    let (toks, cur) = statement(text, toks, start..end, d);
    let st = Stmt { toks, cur, schema, missing: Default::default(), known: Default::default() };

    // Keywords follow the case the user writes in.
    let before = &st.toks[..cur];
    let stmt_upper = before.iter().rev().find(|t| t.any(super::sql_words::NOT_ALIAS)).or(before.first()).is_none_or(|t| !t.s.chars().any(char::is_lowercase));
    let own_case = quote.is_none() && typed.chars().any(char::is_alphabetic);
    let upper = if own_case { !typed.chars().any(char::is_lowercase) } else { stmt_upper };
    let paren = st.toks.get(cur).is_some_and(|t| t.s == "(");

    // What the query around the cursor can see: innermost first.
    let open = st.open();
    let mut frames: Vec<Range> = open.iter().rev().map(|o| (o + 1, st.close(*o, st.toks.len()))).collect();
    frames.push((0, st.toks.len()));
    // Outermost first, so an inner CTE of the same name wins (the search runs from the back).
    let ctes: Vec<Cte> = frames.iter().rev().flat_map(|r| st.ctes(*r)).filter(|c| !(c.body.0 <= cur && cur <= c.body.1) || (c.recursive && !c.cols.is_empty())).collect();
    let scope: Vec<Ref> = frames.iter().flat_map(|r| st.refs(st.branch(*r, cur))).collect();

    let b = Build { d, typed: typed.to_lowercase(), quote, upper, paren, found: vec![], schema };
    let mut s = Suggest { st: &st, open: &open, frames: &frames, ctes: &ctes, scope: &scope, typed, stmt_upper, b, res: Completion { start, end, ..Default::default() } };
    if owner.is_empty() {
        s.in_context(&st.context());
        if paragraph && open.is_empty() && cur > 0 {
            s.b.words(4, super::sql_words::START); // behind an empty line this may be the next statement
        }
    } else {
        s.behind_dot(&owner, matches!(st.context(), context::Ctx::Tables { .. }));
    }
    let Suggest { b, mut res, .. } = s;
    res.items = ranked(b.found, typed);
    // The only fit is what is typed already.
    if res.items.len() == 1 && res.items[0].insert.eq_ignore_ascii_case(&text[start..end]) {
        res.items.clear();
    }
    res.missing = st.missing.take().into_iter().collect();
    res
}

/// Best first, without doubles.
fn ranked(mut found: Vec<(u8, u8, Item)>, typed: &str) -> Vec<Item> {
    // Keywords and functions are listed most used first; of the names that fit, the shortest is the closest.
    let by_length = |i: &Item| !typed.is_empty() && !matches!(i.kind, Kind::Keyword | Kind::Function | Kind::Type);
    found.sort_by_key(|(rank, prio, i)| (*rank, *prio, if by_length(i) { i.label.len() } else { 0 }));
    let mut seen = BTreeSet::new();
    found.retain(|(_, _, i)| seen.insert((i.insert.to_lowercase(), i.kind == Kind::Column && i.label.contains('.'))));
    found.into_iter().map(|(_, _, i)| i).take(MAX).collect()
}
