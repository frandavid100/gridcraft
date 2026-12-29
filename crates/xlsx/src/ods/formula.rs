//! OpenFormula (ODF 1.3 Part 4) → the model's formula text.
//!
//! `table:formula` holds OpenFormula: `of:=SUM([.A1:.B2];['Other sheet'.C3])`. [`Translator`]
//! reads it into pieces, writes each reference, function and array constant the way the model
//! spells it, and lets the model's own parser have the last word: what it returns is a formula
//! the engine calculates, or [`Untranslated`], for which the cell keeps its saved result.
//!
//! What differs from the model's syntax and is translated here:
//! - references are bracketed, with `.` between sheet and cell, and may point to whole columns
//!   (`[.A:.A]`, or `[.A1:.A1048576]`, which office suites write for the same thing), to several
//!   sheets, to another document (`['file:///…'#$Sheet1.A1]`) or to nothing any more (`#REF!`);
//! - `;` separates arguments, `~` is the union and `!` the intersection of references;
//! - array constants separate columns with `;` and rows with `|`;
//! - functions Excel has and ODF does not are prefixed (`COM.MICROSOFT.`), and a few names stand
//!   for another function than in Excel (`FDIST` is Excel's `F.DIST`, `LEGACY.FDIST` its `FDIST`).

use std::collections::HashMap;

use gridcraft_core::{CellError, MAX_COLS, MAX_ROWS};
use gridcraft_formula::{Anchor, BinOp, Expr, RefKind, Reference, SheetSel, UnOp};
use gridcraft_model::Formula;

/// Why a formula is not translated. The cell keeps its saved result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Untranslated {
    /// Another formula language, or syntax with no equivalent.
    Syntax,
    /// A reference past the last row or column of a sheet.
    OutsideGrid,
}

/// The last column (AMJ) of the sheets of LibreOffice before 7.4: a range from A to it is a row.
pub(super) const OLD_LAST_COL: u32 = 1023;

/// Functions whose OpenFormula name is not the one Excel uses for the same calculation.
const RENAMED: &[(&str, &str)] = &[
    ("LEGACY.NORMSDIST", "NORMSDIST"),
    ("LEGACY.NORMSINV", "NORMSINV"),
    ("LEGACY.TDIST", "TDIST"),
    ("LEGACY.FDIST", "FDIST"),
    ("LEGACY.FINV", "FINV"),
    ("LEGACY.CHIDIST", "CHIDIST"),
    ("LEGACY.CHIINV", "CHIINV"),
    ("LEGACY.CHITEST", "CHITEST"),
    ("CHISQDIST", "CHISQ.DIST"),
    ("CHISQINV", "CHISQ.INV"),
    ("FDIST", "F.DIST"),
    ("FINV", "F.INV"),
    ("FORMULA", "FORMULATEXT"),
    ("SKEWP", "SKEW.P"),
    ("USDOLLAR", "DOLLAR"),
];

/// Prefixes of functions that are not ODF's own.
const PREFIXES: &[&str] = &["COM.MICROSOFT.", "ORG.OPENOFFICE.", "ORG.LIBREOFFICE."];

/// Translates the formulas of one document.
pub(super) struct Translator<'a> {
    /// Sheet names as the file has them → as the workbook has them.
    pub sheets: &'a HashMap<String, String>,
    pub is_function: fn(&str) -> bool,
    /// Addresses of other documents referred to, in the order of their numbers from 1.
    pub documents: Vec<String>,
    /// The sheets of those documents referred to, with the document's number.
    pub document_sheets: Vec<(usize, String)>,
}

/// A piece of a formula: its text in the model's syntax, and what it is.
#[derive(Clone, Debug, PartialEq)]
enum Piece {
    /// A reference, number, string, name or error value.
    Operand(String),
    /// A function name; its `(` follows as part of it.
    Call(String),
    Open,
    Close,
    /// An operator, separator or brace.
    Other(&'static str),
    Union,
}

impl Piece {
    fn text(&self) -> String {
        match self {
            Piece::Operand(s) => s.clone(),
            Piece::Call(s) => format!("{s}("),
            Piece::Open => "(".into(),
            Piece::Close => ")".into(),
            Piece::Other(s) => (*s).into(),
            Piece::Union => ",".into(),
        }
    }
}

/// `COM.MICROSOFT.XLOOKUP` → (`COM.MICROSOFT.`, `XLOOKUP`), in any case.
fn split_prefix(name: &str) -> (&str, &str) {
    PREFIXES
        .iter()
        .find_map(|p| {
            let (head, tail) = name.split_at_checked(p.len())?;
            (head.eq_ignore_ascii_case(p) && !tail.is_empty()).then_some((head, tail))
        })
        .unwrap_or(("", name))
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.' | '\\' | '?')
}

impl Translator<'_> {
    /// The formula in `text`, a `table:formula` or `table:expression` value.
    pub fn formula(&mut self, text: &str) -> Result<Formula, Untranslated> {
        let text = text.trim();
        // MS Office may write Excel's own syntax, under its own prefix.
        if let Some(body) = text.strip_prefix("msoxl:") {
            return checked(Formula::new(&crate::fmla::from_file(body.trim_start_matches('='))));
        }
        let body = text.strip_prefix("of:").or_else(|| text.strip_prefix("oooc:")).unwrap_or(text);
        // An expression (a name's definition, a condition) may come without its `=`.
        let body = body.strip_prefix('=').unwrap_or(body);
        let mut pieces = self.pieces(body)?;
        group_unions(&mut pieces);
        let mut out = String::with_capacity(body.len());
        for p in &pieces {
            out.push_str(&p.text());
        }
        let f = checked(Formula::new(&out))?;
        let differs = pieces.iter().any(|p| matches!(p, Piece::Call(n) if DIFFERENT.contains(&n.as_str())));
        Ok(match f.expr() {
            Some(e) if differs => Formula::from_expr(e.map(&mut call)),
            _ => f,
        })
    }

    fn pieces(&mut self, body: &str) -> Result<Vec<Piece>, Untranslated> {
        let mut out = Vec::new();
        let mut braces = 0usize;
        let mut depth = 0usize;
        let mut rest = body;
        while let Some(c) = rest.chars().next() {
            let after = |n: usize| rest.get(n..).unwrap_or("");
            let (piece, tail) = match c {
                c if c.is_whitespace() => {
                    rest = after(c.len_utf8());
                    continue;
                }
                '"' => {
                    let end = quoted_end(rest, '"').ok_or(Untranslated::Syntax)?;
                    (Piece::Operand(rest.get(..end).unwrap_or("").to_string()), after(end))
                }
                '[' => {
                    let end = bracket_end(rest).ok_or(Untranslated::Syntax)?;
                    (Piece::Operand(self.reference(rest.get(1..end - 1).unwrap_or(""))?), after(end))
                }
                '#' => {
                    let (e, len) = error_at(rest).ok_or(Untranslated::Syntax)?;
                    (Piece::Operand(e.as_str().to_string()), after(len))
                }
                '0'..='9' => {
                    let end = number_end(rest);
                    (Piece::Operand(rest.get(..end).unwrap_or("").to_string()), after(end))
                }
                '.' if after(1).starts_with(|c: char| c.is_ascii_digit()) => {
                    let end = number_end(rest);
                    (Piece::Operand(format!("0{}", rest.get(..end).unwrap_or(""))), after(end))
                }
                '\'' => {
                    let end = quoted_end(rest, '\'').ok_or(Untranslated::Syntax)?;
                    self.sheet_name(&unquote(rest.get(..end).unwrap_or("")), after(end)).ok_or(Untranslated::Syntax)?
                }
                '$' => {
                    let tail = after(1);
                    if tail.starts_with('\'') {
                        rest = tail;
                        continue;
                    }
                    // An address without its brackets, which LibreOffice writes for a cell past
                    // the last column it had: `[.$F$5]:$EWF$162`.
                    let end = tail.find(|c: char| !(c.is_ascii_alphanumeric() || c == '$')).unwrap_or(tail.len()) + 1;
                    let word = rest.get(..end).unwrap_or("");
                    if out.last() != Some(&Piece::Other(":")) || Address::parse(word).is_none() {
                        return Err(Untranslated::Syntax);
                    }
                    (Piece::Operand(word.to_ascii_uppercase()), after(end))
                }
                c if is_name_char(c) => {
                    let end = rest.find(|c: char| !is_name_char(c)).unwrap_or(rest.len());
                    let word = rest.get(..end).unwrap_or("");
                    let tail = after(end);
                    let sheet = word.split_once('.').filter(|(s, _)| self.sheets.contains_key(*s));
                    if let Some(args) = tail.trim_start().strip_prefix('(') {
                        depth += 1;
                        (Piece::Call(self.function(word)), args)
                    } else if tail.starts_with('!') && !tail.get(1..).unwrap_or("").trim_start().starts_with(['[', '(']) {
                        self.sheet_name(word, tail).ok_or(Untranslated::Syntax)?
                    } else if let Some((sheet, _)) = sheet {
                        self.sheet_name(sheet, after(sheet.len())).ok_or(Untranslated::Syntax)?
                    } else {
                        (Piece::Operand(name(word)), tail)
                    }
                }
                '(' => {
                    depth += 1;
                    (Piece::Open, after(1))
                }
                ')' => {
                    depth = depth.saturating_sub(1);
                    (Piece::Close, after(1))
                }
                '~' => (Piece::Union, after(1)),
                // `!#REF!`, what is left of a name whose sheet was deleted.
                '!' if out.is_empty() => {
                    rest = after(1);
                    continue;
                }
                '!' => (Piece::Other(" "), after(1)),
                // LibreOffice lists the ranges of a name with it.
                ';' if depth == 0 && braces == 0 => (Piece::Union, after(1)),
                ';' => (Piece::Other(","), after(1)),
                '|' if braces > 0 => (Piece::Other(";"), after(1)),
                '{' => {
                    braces += 1;
                    (Piece::Other("{"), after(1))
                }
                '}' => {
                    braces = braces.saturating_sub(1);
                    (Piece::Other("}"), after(1))
                }
                '<' if after(1).starts_with('>') => (Piece::Other("<>"), after(2)),
                '<' if after(1).starts_with('=') => (Piece::Other("<="), after(2)),
                '>' if after(1).starts_with('=') => (Piece::Other(">="), after(2)),
                _ => {
                    let op = ["+", "-", "*", "/", "^", "&", "=", "<", ">", "%", ":"].into_iter().find(|o| rest.starts_with(o));
                    (Piece::Other(op.ok_or(Untranslated::Syntax)?), after(1))
                }
            };
            out.push(piece);
            rest = tail;
        }
        Ok(out)
    }

    /// What follows a sheet name outside brackets: `.name`, a name of that sheet, or Excel's `!`,
    /// which LibreOffice keeps in what it could not read when it opened the original workbook
    /// (`'Old sheet'!#ref!`).
    fn sheet_name<'s>(&self, sheet: &str, tail: &'s str) -> Option<(Piece, &'s str)> {
        let rest = tail.strip_prefix(['.', '!'])?;
        if rest.get(..5).is_some_and(|e| e.eq_ignore_ascii_case("#REF!")) {
            return Some((Piece::Operand(CellError::Ref.as_str().into()), rest.get(5..)?));
        }
        let end = rest.find(|c: char| !is_name_char(c) && c != '$').unwrap_or(rest.len());
        let word = rest.get(..end).filter(|w| !w.is_empty())?;
        let address = Address::parse(word).is_some_and(|a| a.row.is_some() && a.col.is_some_and(|(c, _)| c < MAX_COLS));
        let word = if address && tail.starts_with('!') { word.to_ascii_uppercase() } else { name(word) };
        let sheet = self.sheets.get(sheet).map_or(sheet, String::as_str);
        Some((Piece::Operand(format!("'{}'!{word}", sheet.replace('\'', "''"))), rest.get(end..)?))
    }

    /// A function's name in the model. One the engine does not have keeps its prefix, which says
    /// whose it is; the engine then keeps the cell's saved result.
    fn function(&self, name: &str) -> String {
        let upper = name.to_ascii_uppercase();
        if let Some((_, n)) = RENAMED.iter().find(|(o, _)| *o == upper) {
            return (*n).to_string();
        }
        let (prefix, bare) = split_prefix(&upper);
        // `ORG.OPENOFFICE.ERRORTYPE` and the like are not Excel functions of a similar name.
        if prefix.is_empty() || prefix == "COM.MICROSOFT." || (self.is_function)(bare) { bare.to_string() } else { upper.clone() }
    }

    /// The inside of a `[…]`.
    fn reference(&mut self, inner: &str) -> Result<String, Untranslated> {
        let mut s = inner.trim();
        let mut document = None;
        if s.starts_with('\'')
            && let Some(end) = quoted_end(s, '\'')
            && let Some(tail) = s.get(end..).and_then(|t| t.strip_prefix('#'))
        {
            document = Some(self.document(&unquote(s.get(..end).unwrap_or(""))));
            s = tail;
        }
        let Some((sheet, first, tail)) = self.address(s)? else { return Ok(CellError::Ref.as_str().into()) };
        let second = match tail.strip_prefix(':') {
            Some(t) => match self.address(t)? {
                Some((sheet, a, "")) => Some((sheet, a)),
                Some(_) => return Err(Untranslated::Syntax),
                None => return Ok(CellError::Ref.as_str().into()),
            },
            None if tail.is_empty() => None,
            None => return Err(Untranslated::Syntax),
        };
        let mut named = |n: String| match document {
            Some(d) => {
                let text = format!("[{d}]{n}");
                if !self.document_sheets.iter().any(|(i, s)| *i == d && *s == n) {
                    self.document_sheets.push((d, n));
                }
                text
            }
            None => n,
        };
        let sheet = match (sheet, second.as_ref().and_then(|(s, _)| s.clone())) {
            (Some(a), Some(b)) if a != b && document.is_none() => SheetSel::Span(a, b),
            (Some(a), _) => SheetSel::Named(named(a)),
            (None, None) if document.is_none() => SheetSel::Current,
            _ => return Err(Untranslated::Syntax),
        };
        let kind = kind_of(first, second.map(|(_, a)| a)).ok_or(Untranslated::Syntax)?;
        Ok(gridcraft_formula::print(&Expr::Ref(Reference { sheet, kind })))
    }

    /// The number of another document, from 1.
    fn document(&mut self, address: &str) -> usize {
        match self.documents.iter().position(|d| d == address) {
            Some(i) => i + 1,
            None => {
                self.documents.push(address.to_string());
                self.documents.len()
            }
        }
    }

    /// One end of a reference, `$'Sheet'.$A$1`: its sheet, its address, and what follows. `None`
    /// for an end that no longer exists (`#REF!`).
    #[allow(clippy::type_complexity)]
    fn address<'s>(&self, s: &'s str) -> Result<Option<(Option<String>, Address, &'s str)>, Untranslated> {
        let (sheet, rest) = sheet_part(s).ok_or(Untranslated::Syntax)?;
        if sheet.as_deref().is_some_and(|n| n.starts_with("#REF!")) {
            return Ok(None);
        }
        let end = rest.find(':').unwrap_or(rest.len());
        let (text, tail) = rest.split_at(end);
        if text.contains("#REF!") {
            return Ok(None);
        }
        let a = Address::parse(text).ok_or(Untranslated::Syntax)?;
        if a.row.is_some_and(|(r, _)| r >= MAX_ROWS) || a.col.is_some_and(|(c, _)| c >= MAX_COLS) {
            return Err(Untranslated::OutsideGrid);
        }
        let sheet = sheet.map(|n| self.sheets.get(&n).cloned().unwrap_or(n));
        Ok(Some((sheet, a, tail)))
    }
}

/// A formula the model's parser accepts.
fn checked(f: Formula) -> Result<Formula, Untranslated> {
    if f.expr.is_some() { Ok(f) } else { Err(Untranslated::Syntax) }
}

/// Functions whose arguments mean something else than in the model ([`call`]).
const DIFFERENT: &[&str] = &["CEILING", "FLOOR", "CHISQ.DIST", "F.DIST", "LOGNORMDIST", "BETADIST", "DCOUNT", "DCOUNTA", "SUMPRODUCT"];

/// A call with the arguments the model's function takes for the same result.
fn call(e: Expr) -> Expr {
    let Expr::Call(n, mut args) = e else { return e };
    let name = match (n.as_str(), args.as_slice()) {
        // ODF rounds negative numbers as Excel's `.MATH` functions do.
        ("CEILING" | "FLOOR", a) if !matches!(a, [_, Expr::Number(_)]) => format!("{n}.MATH"),
        // The distribution is the cumulative one unless the formula says otherwise.
        ("CHISQ.DIST", [_, _]) | ("F.DIST", [_, _, _]) => {
            args.push(Expr::Bool(true));
            n
        }
        ("LOGNORMDIST", [_]) => {
            args.extend([Expr::Number(0.0), Expr::Number(1.0)]);
            n
        }
        ("LOGNORMDIST", [_, _]) => {
            args.push(Expr::Number(1.0));
            n
        }
        ("LOGNORMDIST", [_, _, _, _]) => "LOGNORM.DIST".into(),
        ("BETADIST", [_, _, _, _, _, _]) => {
            args[3..].rotate_right(1);
            "BETA.DIST".into()
        }
        // The field 0 counts the records that match, as none does in Excel.
        ("DCOUNT" | "DCOUNTA", [_, Expr::Number(field), _]) if *field == 0.0 => {
            args[1] = Expr::Missing;
            n
        }
        // It counts what is true as 1, and Excel's as nothing.
        ("SUMPRODUCT", _) => {
            args = args.into_iter().map(|a| if logical(&a) { number_of(a) } else { a }).collect();
            n
        }
        _ => n,
    };
    Expr::Call(name, args)
}

/// Whether `e` gives only TRUE, FALSE and errors.
fn logical(e: &Expr) -> bool {
    match e {
        Expr::Paren(e) => logical(e),
        Expr::Binary(op, ..) => matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge),
        Expr::Call(n, _) => {
            matches!(n.as_str(), "ISNUMBER" | "ISTEXT" | "ISBLANK" | "ISERROR" | "ISERR" | "ISNA" | "ISLOGICAL" | "ISNONTEXT" | "NOT" | "EXACT")
        }
        _ => false,
    }
}

/// `--e`.
fn number_of(e: Expr) -> Expr {
    let e = if matches!(e, Expr::Binary(..)) { Expr::Paren(Box::new(e)) } else { e };
    let minus = |e| Expr::Unary(UnOp::Neg, Box::new(e));
    minus(minus(e))
}

/// A defined name as the workbook has it. Excel's grid has more columns than LibreOffice's used
/// to, so a name such as `FY2015` is a cell's address there: Excel puts a `_` before it.
pub(super) fn name(word: &str) -> String {
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let upper = word.to_ascii_uppercase();
    let cell = !word.contains('$') && Address::parse(word).is_some_and(|a| a.row.is_some() && a.col.is_some_and(|(c, _)| c < MAX_COLS));
    let numbered = match upper.strip_prefix('R') {
        Some(r) => r.split_once('C').map_or(digits(r), |(r, c)| digits(r) && digits(c)),
        None => upper.strip_prefix('C').is_some_and(digits),
    };
    if cell || numbered { format!("_{word}") } else { word.to_string() }
}

/// Puts each union chain (`a~b~c`) in parentheses, where the model reads `,` as the union, unless
/// it already is alone inside a pair.
fn group_unions(pieces: &mut Vec<Piece>) {
    let mut from = 0;
    while let Some(at) = pieces.iter().skip(from).position(|p| *p == Piece::Union).map(|i| i + from) {
        let Some(start) = operand_start(pieces, at) else { return };
        let mut end = at;
        while pieces.get(end) == Some(&Piece::Union) {
            let Some(e) = operand_end(pieces, end + 1) else { return };
            end = e;
        }
        let alone = start.checked_sub(1).and_then(|i| pieces.get(i)) == Some(&Piece::Open) && pieces.get(end) == Some(&Piece::Close);
        if alone {
            from = end;
        } else {
            pieces.insert(end, Piece::Close);
            pieces.insert(start, Piece::Open);
            from = end + 2;
        }
    }
}

/// Where the operand that ends just before `at` starts.
fn operand_start(pieces: &[Piece], at: usize) -> Option<usize> {
    let mut i = at;
    let mut depth = 0usize;
    loop {
        i = i.checked_sub(1)?;
        match pieces.get(i)? {
            Piece::Close => depth += 1,
            Piece::Open | Piece::Call(_) => depth = depth.checked_sub(1)?,
            _ => {}
        }
        // An intersection binds tighter than a union, as does a range.
        let joined = matches!(i.checked_sub(1).and_then(|p| pieces.get(p)), Some(Piece::Other(" " | ":")));
        if depth == 0 && !joined && !matches!(pieces.get(i)?, Piece::Other(_)) {
            return Some(i);
        }
    }
}

/// Where the operand that starts at `at` ends (past its last piece).
fn operand_end(pieces: &[Piece], at: usize) -> Option<usize> {
    let mut i = at;
    let mut depth = 0usize;
    loop {
        match pieces.get(i)? {
            Piece::Open | Piece::Call(_) => depth += 1,
            Piece::Close => depth = depth.checked_sub(1)?,
            _ => {}
        }
        i += 1;
        let joined = matches!(pieces.get(i - 1), Some(Piece::Other(_))) || matches!(pieces.get(i), Some(Piece::Other(" " | ":")));
        if depth == 0 && !joined {
            return Some(i);
        }
    }
}

/// `$A$1`, `$A` (a whole column) or `1` (a whole row): 0-based, with whether each is absolute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Address {
    pub col: Option<(u32, bool)>,
    pub row: Option<(u32, bool)>,
}

impl Address {
    pub fn parse(s: &str) -> Option<Address> {
        let (col_abs, s) = s.strip_prefix('$').map_or((false, s), |s| (true, s));
        let letters = s.bytes().take_while(u8::is_ascii_alphabetic).count();
        if letters == 0 {
            return Some(Address { col: None, row: Some((row_number(s)?, col_abs)) });
        }
        let (l, rest) = s.split_at(letters);
        if letters > 6 {
            return None;
        }
        let col = l.bytes().fold(0u32, |n, b| n.saturating_mul(26).saturating_add(u32::from(b.to_ascii_uppercase() - b'A') + 1)) - 1;
        let row = if rest.is_empty() {
            None
        } else {
            let (abs, digits) = rest.strip_prefix('$').map_or((false, rest), |r| (true, r));
            Some((row_number(digits)?, abs))
        };
        Some(Address { col: Some((col, col_abs)), row })
    }
}

/// A row as written (from 1) → from 0.
fn row_number(s: &str) -> Option<u32> {
    if s.is_empty() || s.len() > 9 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u32>().ok()?.checked_sub(1)
}

fn kind_of(first: Address, second: Option<Address>) -> Option<RefKind> {
    let anchor = |a: Address| {
        let ((col, col_abs), (row, row_abs)) = (a.col?, a.row?);
        Some(Anchor { row, col, row_abs, col_abs })
    };
    let Some(second) = second else {
        // A single whole column or row.
        return match (first.col, first.row) {
            (Some((c, abs)), None) => Some(RefKind::Cols(c, abs, c, abs)),
            (None, Some((r, abs))) => Some(RefKind::Rows(r, abs, r, abs)),
            _ => anchor(first).map(RefKind::Cell),
        };
    };
    match (first.col, first.row, second.col, second.row) {
        (Some((a, x)), None, Some((b, y)), None) => return Some(RefKind::Cols(a, x, b, y)),
        (None, Some((a, x)), None, Some((b, y))) => return Some(RefKind::Rows(a, x, b, y)),
        _ => {}
    }
    let (a, b) = (anchor(first)?, anchor(second)?);
    Some(if a.row == 0 && b.row == MAX_ROWS - 1 {
        RefKind::Cols(a.col, a.col_abs, b.col, b.col_abs)
    } else if a.col == 0 && (b.col == MAX_COLS - 1 || b.col == OLD_LAST_COL) {
        RefKind::Rows(a.row, a.row_abs, b.row, b.row_abs)
    } else {
        RefKind::Range(a, b)
    })
}

/// The sheet of an address (`$'a b'.`, `Sheet1.` or `.`) and what follows it.
pub(super) fn sheet_part(s: &str) -> Option<(Option<String>, &str)> {
    let t = s.strip_prefix('$').unwrap_or(s);
    if t.starts_with('\'') {
        let end = quoted_end(t, '\'')?;
        return Some((Some(unquote(t.get(..end)?)), t.get(end..)?.strip_prefix('.')?));
    }
    // The last dot before a range's colon: an unquoted name has none itself, but be lenient.
    let (name, rest) = t.split_once('.')?;
    Some(if name.is_empty() { (None, rest) } else { (Some(name.to_string()), rest) })
}

fn unquote(s: &str) -> String {
    s.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')).unwrap_or(s).replace("''", "'")
}

/// The end of the quoted text `s` starts with, past its closing quote. A doubled quote is one.
fn quoted_end(s: &str, quote: char) -> Option<usize> {
    let mut chars = s.char_indices().skip(1).peekable();
    while let Some((i, c)) = chars.next() {
        if c == quote {
            if chars.peek().is_some_and(|(_, n)| *n == quote) {
                chars.next();
            } else {
                return Some(i + 1);
            }
        }
    }
    None
}

/// The end of the `[…]` that `s` starts with, past its bracket; quoted names may hold brackets.
fn bracket_end(s: &str) -> Option<usize> {
    let mut quoted = false;
    for (i, c) in s.char_indices() {
        match c {
            '\'' => quoted = !quoted,
            ']' if !quoted => return Some(i + 1),
            _ => {}
        }
    }
    None
}

fn number_end(s: &str) -> usize {
    let b = s.as_bytes();
    let digits = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let mut end = digits(0);
    if b.get(end) == Some(&b'.') {
        end = digits(end + 1);
    }
    if matches!(b.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(b.get(end + 1), Some(b'+' | b'-')));
        let exp = digits(end + 1 + sign);
        if exp > end + 1 + sign {
            end = exp;
        }
    }
    end
}

/// The error value `s` starts with and its length, in any case: in rules LibreOffice writes `#ref!`.
fn error_at(s: &str) -> Option<(CellError, usize)> {
    let starts = |e: &&CellError| s.get(..e.as_str().len()).is_some_and(|t| t.eq_ignore_ascii_case(e.as_str()));
    CellError::ALL.iter().find(starts).map(|e| (*e, e.as_str().len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tr(text: &str) -> Option<String> {
        let sheets = HashMap::from([("Datos: 2024".to_string(), "Datos 2024".to_string())]);
        let known = |n: &str| !matches!(n, "EASTERSUNDAY" | "REGEX");
        let mut t = Translator { sheets: &sheets, is_function: known, documents: vec![], document_sheets: vec![] };
        t.formula(text).ok().map(|f| f.text)
    }

    #[track_caller]
    fn same(text: &str, expected: &str) {
        assert_eq!(tr(text).as_deref(), Some(expected), "{text}");
    }

    #[test]
    fn references() {
        same("of:=[.A1]", "A1");
        same("of:=SUM([.$A$1:.B2])", "SUM($A$1:B2)");
        same("oooc:=SUM([.A1:.B2];1)", "SUM(A1:B2,1)");
        same("of:=['Sheet 2'.A1]+[$Hoja1.$B$2]", "'Sheet 2'!A1+Hoja1!$B$2");
        same("of:=['O''Brien.s'.A1]", "'O''Brien.s'!A1");
        same("of:=['a]b'.A1]", "'a]b'!A1");
        same("of:=[Año.A1]", "Año!A1");
        // The sheet was renamed when it was read.
        same("of:=['Datos: 2024'.A1]", "'Datos 2024'!A1");
        // The second end may repeat the sheet, or name the last of several.
        same("of:=SUM([$Hoja1.$A$1:$Hoja1.$A$9])", "SUM(Hoja1!$A$1:$A$9)");
        same("of:=SUM([Hoja1.A1:Hoja3.A9])", "SUM(Hoja1:Hoja3!A1:A9)");
    }

    #[test]
    fn whole_columns_and_rows() {
        same("of:=SUM([.A:.A])", "SUM(A:A)");
        same("of:=SUM([.$2:.3])", "SUM($2:3)");
        same("of:=SUM([$Hoja1.$A$1:.$B$1048576])", "SUM(Hoja1!$A:$B)");
        same("of:=SUM([.A1:.XFD2])", "SUM(1:2)");
        same("of:=SUM([.$A1:.$AMJ2])", "SUM(1:2)");
        same("of:=SUM([.$F$5]:$ewf$162)", "SUM($F$5:$EWF$162)");
        assert_eq!(tr("of:=[.A1048577]"), None);
        assert_eq!(tr("of:=[.XFE1]"), None);
    }

    #[test]
    fn deleted_references_are_errors() {
        for text in ["of:=[.#REF!]", "of:=[.$A$#REF!]", "of:=[#REF!.A1]", "of:=[$#REF!.$A$1:.$B$2]", "of:=[.A1:.#REF!]", "of:=#REF!"] {
            same(text, "#REF!");
        }
        same("of:=IFERROR(#N/A;1)", "IFERROR(#N/A,1)");
    }

    #[test]
    fn unions_and_intersections() {
        same("of:=SUM([.A1]~[.B2:.B3]~[.C1])", "SUM((A1,B2:B3,C1))");
        same("of:=RANK([.A1];([.A1:.A3]~[.C1:.C3]);1)", "RANK(A1,(A1:A3,C1:C3),1)");
        same("of:=SUM([.A1:.B9]![.B2:.C3])", "SUM(A1:B9 B2:C3)");
        same("of:=SUM(OFFSET([.A1];1;1)~[.B1];2)", "SUM((OFFSET(A1,1,1),B1),2)");
    }

    /// What LibreOffice writes for the parts of an Excel formula it could not read.
    #[test]
    fn sheets_outside_brackets() {
        same("of:='old sheet'!#ref!+1", "#REF!+1");
        same("!#REF!", "#REF!");
        same("of:=IF([.J27]=summary!#ref!;\"\";1)", "IF(J27=#REF!,\"\",1)");
        same("of:=SUM('a-b:c'!d7)", "SUM('a-b:c'!D7)");
        same("of:='Datos: 2024'.tasa*2", "'Datos 2024'!tasa*2");
        same("of:=$'Datos: 2024'.tasa", "'Datos 2024'!tasa");
        same("[$Hoja1.$A$1:.$B$2];[$Hoja1.$D$1]", "(Hoja1!$A$1:$B$2,Hoja1!$D$1)");
    }

    #[test]
    fn values_and_operators() {
        same("of:=IF([.A1]<>\"a;b\"\"c\";1.5E3;.5)", "IF(A1<>\"a;b\"\"c\",1500,0.5)");
        same("of:=-[.A1]^2*10%", "-A1^2*10%");
        same("of:=[.A1] & \" \" & [.B1]", "A1&\" \"&B1");
        same("of:=SUM({1;2|3;-4})", "SUM({1,2;3,-4})");
        same("of:=IF([.A1];;2)", "IF(A1,,2)");
        same("of:=Precio*(1+IVA)", "Precio*(1+IVA)");
    }

    #[test]
    fn functions() {
        same("of:=COM.MICROSOFT.XLOOKUP(1;[.A1];[.B1])", "XLOOKUP(1,A1,B1)");
        same("of:=com.microsoft.concat([.A1] ; [.B1])", "CONCAT(A1,B1)");
        same("of:=LEGACY.FDIST(1;2;3)", "FDIST(1,2,3)");
        same("of:=FDIST(1;2;3;TRUE())", "F.DIST(1,2,3,TRUE())");
        same("of:=ORG.OPENOFFICE.CONVERT(1;\"m\";\"km\")", "CONVERT(1,\"m\",\"km\")");
        // Not in the engine: the name says whose it is.
        same("of:=ORG.OPENOFFICE.EASTERSUNDAY(2020)", "ORG.OPENOFFICE.EASTERSUNDAY(2020)");
        same("of:=CEILING([.A1];5)", "CEILING(A1,5)");
        same("of:=CEILING([.A1];[.B1])", "CEILING.MATH(A1,B1)");
        same("of:=FLOOR([.A1];5;1)", "FLOOR.MATH(A1,5,1)");
    }

    #[test]
    fn other_documents() {
        let sheets = HashMap::new();
        let mut t = Translator { sheets: &sheets, is_function: |_| true, documents: vec![], document_sheets: vec![] };
        let mut tr = |s: &str| t.formula(s).map(|f| f.text);
        assert_eq!(tr("of:=['file:///C:/b.xlsx'#$Hoja1.$A$1]").as_deref(), Ok("'[1]Hoja1'!$A$1"));
        assert_eq!(
            tr("of:=SUM(['file:///C:/c.ods'#$'a b'.A1:.B2])+['file:///C:/b.xlsx'#$Hoja2.A1]").as_deref(),
            Ok("SUM('[2]a b'!A1:B2)+'[1]Hoja2'!A1")
        );
        assert_eq!(t.documents, ["file:///C:/b.xlsx", "file:///C:/c.ods"]);
    }

    #[test]
    fn what_cannot_be_read_is_refused() {
        for text in ["of:=SUM(", "of:=\"a", "of:=[.A1", "of:=[A1B]", "of:=1$2", "of:=", "xyz:=1"] {
            assert_eq!(tr(text), None, "{text}");
        }
        same("msoxl:=SUM(A1:A9)", "SUM(A1:A9)");
    }
}
