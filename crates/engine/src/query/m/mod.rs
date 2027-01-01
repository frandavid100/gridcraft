//! Power Query M: running the formulas Excel keeps its queries in (`QuerySource::M`).
//!
//! The language follows Microsoft's public Power Query M language specification and function
//! reference: a lexer and parser ([`parser::parse`]), an evaluator with lazy `let` and record
//! fields ([`eval::Ev`]), and the part of the standard library Excel's query editor writes
//! (sources, `Table.*`, and the scalar functions its steps use). Files are read, and results
//! loaded, as for the typed queries. A name that isn't known is an error that says so.

pub mod ast;
pub mod eval;
pub mod lexer;
pub mod library;
pub mod parser;
pub mod value;

use std::fmt::Write as _;
use std::rc::Rc;

use gridcraft_core::DateSystem;
use gridcraft_model::Workbook;
use gridcraft_model::query::{ColType, QuerySource};

use super::{EvalCx, QResult, QTable};
use ast::{Expr, ListItem, TypeExpr};
use lexer::{Tok, Token};
use value::{MTable, MValue};

/// Longest text value, in bytes.
pub const MAX_TEXT: usize = 64 * 1024 * 1024;

/// The table a formula gives. A list is a column, a record a row and any other value one cell.
pub fn table(cx: &mut EvalCx<'_>, formula: &str) -> QResult<QTable> {
    let mut ev = eval::Ev::new(cx);
    let t = ev.formula(formula).and_then(|v| {
        Ok(match v {
            MValue::Table(t) => return Ok(t),
            MValue::List(l) => {
                let mut t = MTable::new(vec!["Column1".into()]);
                for x in l.iter() {
                    t.push(vec![x.clone()])?;
                }
                Rc::new(t)
            }
            MValue::Record(r) => {
                let mut t = MTable::new(r.names.to_vec());
                t.push(r.values.clone())?;
                Rc::new(t)
            }
            MValue::Function(_) => return Err(value::MError::expr("The query is a function; it gives no data of its own.")),
            other => {
                let mut t = MTable::new(vec!["Column1".into()]);
                t.push(vec![other])?;
                Rc::new(t)
            }
        })
    });
    t.map(|t| to_qtable(&t, ev.sys)).map_err(|e| e.to_string())
}

/// A worksheet-valued table read into M.
pub fn from_qtable(t: &QTable, sys: DateSystem) -> MTable {
    let names: Vec<Rc<str>> = t.columns.iter().map(|c| Rc::from(c.as_str())).collect();
    let rows = t
        .rows
        .iter()
        .map(|r| r.iter().enumerate().map(|(i, v)| MValue::from_cell(v, t.types.get(i).copied().unwrap_or_default(), sys)).collect())
        .collect();
    MTable { names: names.into(), types: t.types.clone(), rows }
}

/// An M table as worksheet values; untyped columns holding only dates or times are typed so they
/// load with a date format.
pub fn to_qtable(t: &MTable, sys: DateSystem) -> QTable {
    let mut out = QTable::with_columns(t.names.iter().map(|n| n.to_string()).collect());
    for (i, ty) in t.types.iter().enumerate() {
        if let Some(slot) = out.types.get_mut(i) {
            *slot = if *ty == ColType::Any { inferred(t, i) } else { *ty };
        }
    }
    for r in &t.rows {
        out.push_row(r.iter().map(|v| v.to_cell(sys)).collect());
    }
    out
}

fn inferred(t: &MTable, col: usize) -> ColType {
    let mut kind: Option<ColType> = None;
    for v in t.rows.iter().filter_map(|r| r.get(col)).filter(|v| !v.is_null()).take(super::types::DETECT_ROWS) {
        let k = match v {
            MValue::Date(_) => ColType::Date,
            MValue::DateTime(_) | MValue::DateTimeZone(..) => ColType::DateTime,
            MValue::Time(_) => ColType::Time,
            _ => return ColType::Any,
        };
        kind = match kind {
            None => Some(k),
            Some(prev) if prev == k => Some(k),
            Some(ColType::Date | ColType::DateTime) if matches!(k, ColType::Date | ColType::DateTime) => Some(ColType::DateTime),
            Some(_) => return ColType::Any,
        };
    }
    kind.unwrap_or(ColType::Any)
}

/// The names a formula uses that are neither its own variables nor the library's: other queries,
/// or functions that aren't supported. None when it can't be read.
pub fn free_names(formula: &str) -> Vec<String> {
    let mut found = Vec::new();
    if let Ok(e) = parser::parse(formula) {
        walk(&e, &mut Vec::new(), &mut found, 0);
        found.sort();
        found.dedup();
    }
    found
}

/// Whether a formula reads the table `name` of its own workbook.
pub fn reads_table(formula: &str, name: &str) -> bool {
    let text = |t: &Token| matches!(&t.tok, Tok::Text(s) if s.eq_ignore_ascii_case(name));
    formula.contains("Excel.CurrentWorkbook") && lexer::lex(formula).is_ok_and(|t| t.iter().any(text))
}

/// The files and folders a formula names where it reads them, itself or through a query that only
/// holds the path (a parameter).
pub fn paths(wb: &Workbook, formula: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let tokens = lexer::lex(formula).unwrap_or_default();
    for w in tokens.windows(3) {
        let [Token { tok: Tok::Ident(f), .. }, Token { tok: Tok::P("("), .. }, arg] = w else { continue };
        if !matches!(f.as_str(), "File.Contents" | "Folder.Files") {
            continue;
        }
        let path = match &arg.tok {
            Tok::Text(t) => Some(t.clone()),
            Tok::Ident(n) | Tok::Quoted(n) => wb
                .queries
                .iter()
                .find(|q| q.name == *n)
                .and_then(|q| match &q.source {
                    QuerySource::M { formula } => lexer::lex(formula).ok()?.into_iter().next(),
                    _ => None,
                })
                .and_then(|t| if let Tok::Text(t) = t.tok { Some(t) } else { None }),
            _ => None,
        };
        out.extend(path.filter(|p| !out.contains(p)));
    }
    out
}

/// `path` with the file or folder `from` it is, or is in, replaced by `to`. Case and the kind of
/// slash don't matter in `from`, as they don't on Windows, where the workbook may come from.
pub fn moved_path(path: &str, from: &str, to: &str) -> Option<String> {
    let slash = |c: char| matches!(c, '/' | '\\');
    let (from, to) = (from.trim_end_matches(slash), to.trim_end_matches(slash));
    let mut rest = path.chars();
    for f in from.chars() {
        let c = rest.next()?;
        if !(slash(c) && slash(f)) && !c.to_lowercase().eq(f.to_lowercase()) {
            return None;
        }
    }
    let rest = rest.as_str();
    (!from.is_empty() && (rest.is_empty() || rest.starts_with(slash))).then(|| format!("{to}{}", rest.replace(slash, std::path::MAIN_SEPARATOR_STR)))
}

/// A formula with its texts that are the file or folder `from`, or in it, moved to `to`; `None`
/// when it has none.
pub fn relocated(formula: &str, from: &str, to: &str) -> Option<String> {
    let (mut out, mut done) = (String::new(), 0);
    for t in lexer::lex(formula).ok()? {
        if let Tok::Text(s) = &t.tok
            && let Some(new) = moved_path(s, from, to)
        {
            out.push_str(formula.get(done..t.start)?);
            // `#(` starts an escape, so a `#` is written as one.
            let _ = write!(out, "\"{}\"", new.replace('"', "\"\"").replace("#(", "#(#)("));
            done = t.end;
        }
    }
    out.push_str(formula.get(done..)?);
    (done > 0).then_some(out)
}

fn walk(e: &Expr, scope: &mut Vec<Rc<str>>, found: &mut Vec<String>, depth: usize) {
    if depth > 400 {
        return;
    }
    let d = depth + 1;
    match e {
        Expr::Ident(n) => {
            if !scope.iter().any(|s| s == n) && !library::known(n) && found.len() < 1_000 {
                found.push(n.to_string());
            }
        }
        Expr::List(items) => {
            for it in items {
                match it {
                    ListItem::One(x) => walk(x, scope, found, d),
                    ListItem::Range(a, b) => {
                        walk(a, scope, found, d);
                        walk(b, scope, found, d);
                    }
                }
            }
        }
        Expr::Record(fields) | Expr::Let(fields, _) => {
            let mark = scope.len();
            scope.extend(fields.iter().map(|(n, _)| n.clone()));
            for (_, x) in fields.iter() {
                walk(x, scope, found, d);
            }
            if let Expr::Let(_, body) = e {
                walk(body, scope, found, d);
            }
            scope.truncate(mark);
        }
        Expr::Func(def) => {
            let mark = scope.len();
            scope.extend(def.params.iter().map(|p| p.name.clone()));
            walk(&def.body, scope, found, d);
            scope.truncate(mark);
        }
        Expr::If(a, b, c) => {
            for x in [a, b, c] {
                walk(x, scope, found, d);
            }
        }
        Expr::Call(f, args) => {
            walk(f, scope, found, d);
            for x in args {
                walk(x, scope, found, d);
            }
        }
        Expr::Field { target, .. } | Expr::Project { target, .. } => {
            if let Some(t) = target {
                walk(t, scope, found, d);
            }
        }
        Expr::Item { target, key, .. } => {
            walk(target, scope, found, d);
            walk(key, scope, found, d);
        }
        Expr::Unary(_, x) | Expr::Error(x) => walk(x, scope, found, d),
        Expr::Binary(_, a, b) | Expr::Meta(a, b) => {
            walk(a, scope, found, d);
            walk(b, scope, found, d);
        }
        Expr::Try { body, otherwise, catch } => {
            walk(body, scope, found, d);
            if let Some(o) = otherwise {
                walk(o, scope, found, d);
            }
            if let Some(f) = catch {
                let mark = scope.len();
                scope.extend(f.params.iter().map(|p| p.name.clone()));
                walk(&f.body, scope, found, d);
                scope.truncate(mark);
            }
        }
        Expr::Type(t) => walk_type(t, scope, found, d),
        Expr::Is(x, t) | Expr::As(x, t) => {
            walk(x, scope, found, d);
            walk_type(t, scope, found, d);
        }
        Expr::Null | Expr::Bool(_) | Expr::Num(_) | Expr::Text(_) | Expr::NotImplemented => {}
    }
}

fn walk_type(t: &TypeExpr, scope: &mut Vec<Rc<str>>, found: &mut Vec<String>, depth: usize) {
    if depth > 400 {
        return;
    }
    match t {
        TypeExpr::Expr(e) | TypeExpr::TableOf(e) => walk(e, scope, found, depth + 1),
        TypeExpr::Nullable(x) | TypeExpr::List(x) => walk_type(x, scope, found, depth + 1),
        TypeExpr::Record(fs) | TypeExpr::Table(fs) => {
            for (_, x) in fs {
                walk_type(x, scope, found, depth + 1);
            }
        }
        TypeExpr::Prim(_) | TypeExpr::Function => {}
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod portuguese_tests;

#[cfg(test)]
mod record_to_table_tests;
