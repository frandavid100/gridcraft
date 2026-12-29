//! Cells.

use std::sync::Arc;

use gridcraft_core::{RangeRef, Value};
use gridcraft_formula::Expr;
use serde::{Deserialize, Serialize};

use crate::python::PyCode;
use crate::style::{Font, StyleId};

/// A parsed formula. `text` is the canonical formula text without the leading `=`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "SavedFormula")]
pub struct Formula {
    pub text: String,
    #[serde(skip)]
    pub expr: Option<Arc<Expr>>,
    /// Legacy array formula (Ctrl+Shift+Enter) covering this range; the formula lives in the
    /// top-left cell.
    pub array: Option<RangeRef>,
    /// Read from a file that marks this formula as a dynamic-array formula (cell metadata `cm`).
    /// The writer keeps the mark, so a formula Excel evaluates as an array is never saved as a
    /// legacy formula (which Excel evaluates with implicit intersection). Formulas entered or
    /// rewritten in GridCraft start without it, and the writer decides from their shape.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dynamic: bool,
}

impl Formula {
    /// Parses `text` (with or without `=`). Unparseable formulas keep their text and evaluate to
    /// `#NAME?`.
    pub fn new(text: &str) -> Formula {
        let body = text.strip_prefix('=').unwrap_or(text);
        match gridcraft_formula::parse(body) {
            Ok(e) => Formula { text: gridcraft_formula::print(&e), expr: Some(Arc::new(e)), array: None, dynamic: false },
            Err(_) => Formula { text: body.to_string(), expr: None, array: None, dynamic: false },
        }
    }
    pub fn from_expr(e: Expr) -> Formula {
        Formula { text: gridcraft_formula::print(&e), expr: Some(Arc::new(e)), array: None, dynamic: false }
    }
    /// The parsed expression, re-parsing when no tree is cached.
    pub fn expr(&self) -> Option<Expr> {
        self.expr.as_deref().cloned().or_else(|| gridcraft_formula::parse(&self.text).ok())
    }
    /// The parsed expression without copying it (re-parses when no tree is cached).
    pub fn expr_arc(&self) -> Option<Arc<Expr>> {
        self.expr.clone().or_else(|| gridcraft_formula::parse(&self.text).ok().map(Arc::new))
    }
    /// Runs `f` on the parsed expression, borrowing the cached tree or, when none is cached,
    /// a freshly parsed one that is dropped afterwards. Unlike [`expr`](Self::expr) it never copies
    /// the tree, and unlike [`expr_arc`](Self::expr_arc) it needs no reference count or `Arc`
    /// allocation. `None` when the text does not parse.
    pub fn with_expr<R>(&self, f: impl FnOnce(&Expr) -> R) -> Option<R> {
        match &self.expr {
            Some(e) => Some(f(e)),
            None => gridcraft_formula::parse(&self.text).ok().map(|e| f(&e)),
        }
    }
}

/// A formula as a saved workbook holds it: the tree is not saved. Reading one parses its text
/// once and caches the tree, so a workbook opened from JSON does not parse every formula again on
/// each recalculation. The text is kept as saved, and text that doesn't parse caches nothing, as
/// [`Formula::new`] does.
#[derive(Deserialize)]
struct SavedFormula {
    text: String,
    array: Option<RangeRef>,
    #[serde(default)]
    dynamic: bool,
}

impl From<SavedFormula> for Formula {
    fn from(f: SavedFormula) -> Formula {
        let expr = gridcraft_formula::parse(&f.text).ok().map(Arc::new);
        Formula { text: f.text, expr, array: f.array, dynamic: f.dynamic }
    }
}

/// A static picture stored as cell content, independent of floating drawing anchors.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CellPicture {
    /// Encoded PNG/JPEG bytes, base64 in JSON. Sheet entries share the payload through Arc.
    #[serde(with = "crate::b64")]
    pub data: Vec<u8>,
    pub mime: String,
    pub alt: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Cell {
    /// Constant value, or the cached result of the formula or Python code.
    pub value: Value,
    pub formula: Option<Arc<Formula>>,
    pub style: StyleId,
    /// Python code, for a Python cell (which has no formula).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub py: Option<Arc<PyCode>>,
    /// Formatted runs of a text constant (rich text). They name the text they describe, so they
    /// apply only while the cell holds it: read them with [`rich_text`](Self::rich_text).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rich: Option<Arc<RichText>>,
}

/// The formatted runs of a text cell.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RichText {
    /// The text the runs describe.
    pub text: Arc<str>,
    pub runs: Vec<TextRun>,
}

/// A stretch of a cell's text with one font.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextRun {
    /// Characters (Unicode scalar values) in the run.
    pub len: u32,
    /// The run's font; `None` is the cell's own.
    pub font: Option<Font>,
    /// The run properties as the file wrote them (`<rPr>…</rPr>`), saved back while the font is
    /// the one read: they can leave a property out, which a [`Font`] cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Arc<str>>,
}

impl RichText {
    /// The runs when they add up to `text` and at least one has a font of its own.
    pub fn new(text: Arc<str>, runs: Vec<TextRun>) -> Option<RichText> {
        let len = runs.iter().try_fold(0u32, |n, r| n.checked_add(r.len))?;
        let fits = usize::try_from(len).is_ok_and(|n| n == text.chars().count());
        (fits && runs.iter().any(|r| r.len > 0 && r.font.is_some())).then_some(RichText { text, runs })
    }

    /// The text cut into its runs. Runs from a damaged model that don't add up give the whole text
    /// in the cell's font.
    pub fn spans(&self) -> Vec<(&str, &TextRun)> {
        let mut out = Vec::with_capacity(self.runs.len());
        let mut rest: &str = &self.text;
        for r in &self.runs {
            let cut = rest.char_indices().nth(r.len as usize).map_or(rest.len(), |(i, _)| i);
            let (head, tail) = rest.split_at(cut);
            if !head.is_empty() {
                out.push((head, r));
            }
            rest = tail;
        }
        out
    }

    /// The runs after the cell's font changed from `old` to `new`: what changed for the cell changes
    /// for every run, and what a run has of its own otherwise stays.
    pub fn restyled(&self, old: &Font, new: &Font) -> RichText {
        let mut out = self.clone();
        for run in &mut out.runs {
            let Some(f) = &mut run.font else { continue };
            let before = f.clone();
            macro_rules! follow {
                ($($field:ident),*) => { $(if old.$field != new.$field { f.$field = new.$field.clone(); })* };
            }
            follow!(size, bold, italic, underline, strike, color, vert, outline, shadow, condense, extend);
            if old.name != new.name {
                follow!(name);
                (f.charset, f.family, f.minor) = (new.charset, new.family, new.minor);
            }
            if *f != before {
                run.source = None;
            }
        }
        out
    }

    /// The runs after the text was edited in place to `text`: what is left of it keeps its fonts,
    /// and what was typed takes the font of the character before it. `None` when no run is left.
    pub fn edited(&self, text: &Arc<str>) -> Option<RichText> {
        let (old, new): (Vec<char>, Vec<char>) = (self.text.chars().collect(), text.chars().collect());
        let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
        let tail = old.iter().rev().zip(new.iter().rev()).take(old.len().min(new.len()) - head).take_while(|(a, b)| a == b).count();
        let typed = new.len() - head - tail;
        let (cut_from, cut_to) = (head, old.len() - tail);
        // The run the typed characters join: the one that holds the character before them.
        let joins = head.saturating_sub(1);
        let mut runs = Vec::with_capacity(self.runs.len());
        let mut at = 0usize;
        for r in &self.runs {
            let (start, end) = (at, at + r.len as usize);
            at = end;
            let removed = end.min(cut_to).saturating_sub(start.max(cut_from));
            let added = if (start..end).contains(&joins) { typed } else { 0 };
            let len = u32::try_from(end - start - removed + added).ok()?;
            if len > 0 {
                runs.push(TextRun { len, ..r.clone() });
            }
        }
        RichText::new(text.clone(), runs)
    }
}

impl Cell {
    /// The formatted runs of the text the cell holds, if it has any.
    pub fn rich_text(&self) -> Option<&Arc<RichText>> {
        let rich = self.rich.as_ref()?;
        match &self.value {
            Value::Text(t) if self.formula.is_none() && self.py.is_none() && (Arc::ptr_eq(t, &rich.text) || *t == rich.text) => Some(rich),
            _ => None,
        }
    }
    pub fn value(v: Value) -> Cell {
        Cell { value: v, formula: None, style: StyleId::DEFAULT, py: None, rich: None }
    }
    pub fn formula(f: Formula) -> Cell {
        Cell { value: Value::Empty, formula: Some(Arc::new(f)), style: StyleId::DEFAULT, py: None, rich: None }
    }
    /// A value cell with this style.
    pub fn styled(v: Value, style: StyleId) -> Cell {
        Cell { value: v, formula: None, style, py: None, rich: None }
    }
    /// No value, no formula, no Python code and the default style: storing it is pointless.
    pub fn is_blank(&self) -> bool {
        self.value.is_empty() && self.formula.is_none() && self.style == StyleId::DEFAULT && self.py.is_none()
    }
    /// Whether the cell holds content (a value, a formula or Python code), formats aside.
    pub fn has_content(&self) -> bool {
        !self.value.is_empty() || self.formula.is_some() || self.py.is_some()
    }
    /// Removes the content (value, formula and Python code), keeping the style.
    pub fn clear_content(&mut self) {
        self.value = Value::Empty;
        self.formula = None;
        self.py = None;
        self.rich = None;
    }
    /// What the formula bar shows: a formula, a Python cell's code, or the value.
    pub fn input_text(&self) -> String {
        if let Some(py) = &self.py {
            return py.code.clone();
        }
        if let Some(f) = &self.formula {
            return format!("={}", f.text);
        }
        match &self.value {
            Value::Text(t) => {
                // Text that would parse as something else is shown with its apostrophe by Excel
                // only when entered that way; we show it plainly.
                t.to_string()
            }
            v => v.display(),
        }
    }
    /// What the formula bar shows when not editing: [`input_text`](Self::input_text), with a
    /// legacy array formula in braces (`{=A1:A2*2}`).
    pub fn bar_text(&self) -> String {
        match &self.formula {
            Some(f) if f.array.is_some() => format!("{{={}}}", f.text),
            _ => self.input_text(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gridcraft_core::CellRef;

    fn red() -> Font {
        Font { bold: true, color: crate::Color::Rgb(0xFF0000), ..Font::default() }
    }

    fn rich(text: &str, runs: &[(u32, Option<Font>)]) -> Option<RichText> {
        let runs = runs.iter().map(|(len, font)| TextRun { len: *len, font: font.clone(), source: font.as_ref().map(|_| "<rPr/>".into()) }).collect();
        RichText::new(text.into(), runs)
    }

    fn shown(r: &RichText) -> Vec<(&str, bool)> {
        r.spans().into_iter().map(|(t, run)| (t, run.font.is_some())).collect()
    }

    #[test]
    fn rich_text_runs_describe_their_text() {
        // Lengths count characters, not bytes.
        let r = rich("Año nuevo", &[(3, None), (6, Some(red()))]).unwrap();
        assert_eq!(shown(&r), [("Año", false), (" nuevo", true)]);
        assert!(rich("Año", &[(2, Some(red()))]).is_none());
        assert!(rich("Año", &[(3, None)]).is_none());
        assert!(rich("Año", &[(u32::MAX, Some(red())), (4, None)]).is_none());
        // They apply only while the cell holds that text.
        let mut c = Cell { rich: Some(Arc::new(r)), ..Cell::value(Value::text("Año nuevo")) };
        assert!(c.rich_text().is_some());
        c.value = Value::text("Año viejo");
        assert!(c.rich_text().is_none());
    }

    #[test]
    fn rich_text_follows_edits_in_place() {
        let r = rich("one two three", &[(4, None), (3, Some(red())), (6, None)]).unwrap();
        let after = |t: &str| r.edited(&t.into()).map(|r| shown(&r).into_iter().map(|(t, f)| (t.to_string(), f)).collect::<Vec<_>>());
        let is = |t: &[(&str, bool)]| Some(t.iter().map(|(t, f)| (t.to_string(), *f)).collect::<Vec<_>>());
        assert_eq!(after("one two three four"), is(&[("one ", false), ("two", true), (" three four", false)]));
        assert_eq!(after("one twofold three"), is(&[("one ", false), ("twofold", true), (" three", false)]));
        assert_eq!(after("so one two three"), is(&[("so one ", false), ("two", true), (" three", false)]));
        assert_eq!(after("o"), None);
        assert_eq!(after(""), None);
        assert_eq!(after("one two three"), is(&[("one ", false), ("two", true), (" three", false)]));
    }

    #[test]
    fn rich_text_takes_what_changes_in_the_cell_font() {
        let r = rich("one two", &[(4, None), (3, Some(red()))]).unwrap();
        let cell = Font::default();
        let after = r.restyled(&cell, &Font { italic: true, ..cell.clone() });
        assert_eq!(after.runs[1].font, Some(Font { italic: true, ..red() }));
        assert!(after.runs[1].source.is_none(), "the file's properties no longer say it");
        assert_eq!(r.restyled(&cell, &cell), r);
    }

    #[test]
    fn formulas_read_from_json_keep_their_text_and_cache_the_tree() -> Result<(), serde_json::Error> {
        let mut array = Formula::new("=A1:B2*2");
        array.array = Some(RangeRef::new(CellRef::new(0, 2), CellRef::new(1, 3)));
        array.dynamic = true;
        for f in [Formula::new("=SUM(A1:A3)+'My Sheet'!B2"), Formula::new("=LET(x,A1*2,x+1)"), array] {
            let back: Formula = serde_json::from_str(&serde_json::to_string(&f)?)?;
            assert!(back.expr.is_some(), "{}: the tree is cached after reading", f.text);
            assert_eq!(back, f);
        }
        // Saved text is kept as written, even when the canonical print differs, and its tree is
        // the one the text parses to.
        let back: Formula = serde_json::from_str(r#"{"text": "sum( a1 , 2 )", "array": null}"#)?;
        assert_eq!(back.text, "sum( a1 , 2 )");
        assert!(!back.dynamic);
        assert_eq!(back.expr.as_deref(), gridcraft_formula::parse("sum( a1 , 2 )").ok().as_ref());
        assert!(back.expr.is_some());
        // Text that doesn't parse caches nothing, as `Formula::new` does.
        let bad = Formula::new("=SUM(");
        let back: Formula = serde_json::from_str(&serde_json::to_string(&bad)?)?;
        assert_eq!(back, bad);
        assert!(back.expr.is_none());
        Ok(())
    }

    #[test]
    fn a_workbook_read_from_json_has_every_formula_tree() -> Result<(), Box<dyn std::error::Error>> {
        let mut wb = crate::Workbook::new();
        let mut array = Formula::new("=A1:A3*2");
        array.array = Some(RangeRef::new(CellRef::new(0, 3), CellRef::new(2, 3)));
        let sheet = wb.sheet_mut(0).ok_or("no sheet")?;
        sheet.cells.set(CellRef::new(0, 0), Cell::value(Value::Number(1.0)));
        sheet.cells.set(CellRef::new(0, 1), Cell::formula(Formula::new("=SUM(A1:A3)")));
        sheet.cells.set(CellRef::new(1, 1), Cell::formula(Formula::new("=IF(A1>0,\"yes\",\"no\")")));
        sheet.cells.set(CellRef::new(2, 1), Cell::formula(Formula::new("=SUM(")));
        sheet.cells.set(CellRef::new(0, 3), Cell::formula(array));
        let json = serde_json::to_string(&wb)?;
        let back: crate::Workbook = serde_json::from_str(&json)?;
        let (before, after) = (wb.sheet(0).ok_or("no sheet")?, back.sheet(0).ok_or("no sheet")?);
        let mut formulas = 0;
        for (c, cell) in before.cells.iter() {
            let (Some(f), Some(read)) = (&cell.formula, after.cell(c).and_then(|cell| cell.formula.as_ref())) else { continue };
            assert_eq!(read, f, "{c:?}: text, tree and flags as saved");
            assert_eq!(read.expr.is_some(), gridcraft_formula::parse(&f.text).is_ok(), "{c:?}: every formula that parses has its tree");
            formulas += 1;
        }
        assert_eq!(formulas, 4);
        Ok(())
    }
}
