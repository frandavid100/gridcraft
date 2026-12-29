//! Review › Compare: the differences between the open workbook and another copy of it, sheet by
//! sheet and cell by cell.
//!
//! Sheets match by name and cells by position. A formula is compared as a formula, not by its
//! result, so changing a number doesn't mark every cell that depends on it. Formats, comments,
//! charts, PivotTables, sizes and defined names are not compared ([`NOT_COMPARED`]).

use std::collections::HashMap;
use std::sync::Arc;

use gridcraft_core::{CellRef, RangeRef, Value};
use gridcraft_model::{Cell, Sheet, Workbook};
use serde::Serialize;

/// The workbook a document is being compared with, as its file holds it: it is never recalculated
/// or changed.
#[derive(Clone, Debug)]
pub struct Compare {
    pub name: String,
    pub other: Arc<Workbook>,
    /// What was rejected: no longer listed and never accepted.
    pub rejected: Vec<Rejected>,
}

/// A difference to leave out of the list. Its place is the open workbook's.
#[derive(Clone, Debug, PartialEq)]
pub enum Rejected {
    /// A sheet, by its name.
    Sheet(String),
    /// Cells of a sheet, by its name.
    Cells(String, RangeRef),
}

impl Compare {
    pub fn new(name: String, other: Workbook) -> Compare {
        Compare { name, other: Arc::new(other), rejected: vec![] }
    }

    pub fn reject(&mut self, change: &Change) {
        self.rejected.push(match (change.what, change.range) {
            (What::Cells, Some(range)) => Rejected::Cells(change.name.to_lowercase(), range),
            _ => Rejected::Sheet(change.name.to_lowercase()),
        });
    }

    /// The rejected cells of a sheet.
    fn rejected_in(&self, sheet: &str) -> Vec<RangeRef> {
        let sheet = sheet.to_lowercase();
        self.rejected.iter().filter_map(|r| if let Rejected::Cells(name, range) = r { (*name == sheet).then_some(*range) } else { None }).collect()
    }

    fn rejected_sheet(&self, sheet: &str) -> bool {
        self.rejected.contains(&Rejected::Sheet(sheet.to_lowercase()))
    }
}

/// What [`diff`] leaves out, for the caller to say so.
pub const NOT_COMPARED: [&str; 6] = ["formats", "comments", "charts", "pivotTables", "sizes", "names"];

/// Most differences listed.
pub const MAX_CHANGES: usize = 2000;
/// Most characters of a cell's text or formula in the list.
const MAX_TEXT: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeKind {
    /// Only in the compared file.
    Inserted,
    /// Only in the open workbook.
    Deleted,
    /// In both, different.
    Changed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum What {
    Sheet,
    Cells,
}

/// What a cell holds: the text it shows, and its formula unless it has none or its sheet hides it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Side {
    pub text: String,
    pub formula: Option<String>,
}

/// One difference, told from the open workbook.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub kind: ChangeKind,
    pub what: What,
    /// Index in the open workbook; for a sheet only the file has, where it would go.
    pub sheet: usize,
    /// The sheet's name.
    pub name: String,
    /// The cells: neighbours with the same kind of change go together.
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "a1")]
    pub range: Option<RangeRef>,
    /// Which side has it alone: `book` (the open workbook) or `file` (the compared one). Absent
    /// when both have it and differ.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub only_in: Option<&'static str>,
    /// The first cell of `range` in the compared file, when it holds something there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<Side>,
    /// The first cell of `range` in the open workbook, when it holds something there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub now: Option<Side>,
}

fn a1<S: serde::Serializer>(r: &Option<RangeRef>, s: S) -> Result<S::Ok, S::Error> {
    s.collect_str(&r.map(|r| r.to_string()).unwrap_or_default())
}

fn only_in(kind: ChangeKind) -> Option<&'static str> {
    match kind {
        ChangeKind::Inserted => Some("file"),
        ChangeKind::Deleted => Some("book"),
        ChangeKind::Changed => None,
    }
}

/// The differences of `now`, the open workbook, against the one `c` holds, in sheet order and
/// without the rejected ones; and whether there were more than [`MAX_CHANGES`].
pub fn diff(now: &Workbook, c: &Compare) -> (Vec<Change>, bool) {
    diff_up_to(now, c, MAX_CHANGES)
}

/// Every difference, however many.
pub fn all(now: &Workbook, c: &Compare) -> Vec<Change> {
    diff_up_to(now, c, usize::MAX).0
}

/// [`diff`] with at most `max` differences.
fn diff_up_to(now: &Workbook, c: &Compare, max: usize) -> (Vec<Change>, bool) {
    let before: &Workbook = &c.other;
    let mut out = vec![];
    // Excel's sheet names are unique whatever their case.
    let place: HashMap<String, usize> = now.sheets.iter().enumerate().map(|(i, s)| (s.name.to_lowercase(), i)).collect();
    let mut matched: HashMap<usize, &Sheet> = HashMap::new();
    // Where a sheet only the file has would go: after the open one that matches the sheet before.
    let mut at = 0;
    for sheet in &before.sheets {
        if let Some(i) = place.get(&sheet.name.to_lowercase()) {
            matched.insert(*i, sheet);
            at = i + 1;
        } else if !c.rejected_sheet(&sheet.name) {
            out.push(whole_sheet(ChangeKind::Inserted, at, sheet));
        }
    }
    let mut truncated = false;
    for (i, sheet) in now.sheets.iter().enumerate() {
        match matched.get(&i) {
            None if c.rejected_sheet(&sheet.name) => {}
            None => out.push(whole_sheet(ChangeKind::Deleted, i, sheet)),
            Some(other) => {
                let rejected = c.rejected_in(&sheet.name);
                truncated |= !cells((now, i, sheet), (before, other), &rejected, max.saturating_sub(out.len()), &mut out);
            }
        }
    }
    // A sheet that would go at an open one's place goes before it.
    out.sort_by_key(|c| (c.sheet, c.kind != ChangeKind::Inserted || c.what != What::Sheet));
    truncated |= out.len() > max;
    out.truncate(max);
    (out, truncated)
}

fn whole_sheet(kind: ChangeKind, at: usize, sheet: &Sheet) -> Change {
    Change { kind, what: What::Sheet, sheet: at, name: sheet.name.clone(), range: None, only_in: only_in(kind), before: None, now: None }
}

/// Adds the cells that differ between sheet `i` of the open workbook and its match, neighbours
/// together, except the `rejected` ones. `false` when there are more than `room`.
fn cells(
    (now, i, sheet): (&Workbook, usize, &Sheet),
    (before, other): (&Workbook, &Sheet),
    rejected: &[RangeRef],
    room: usize,
    out: &mut Vec<Change>,
) -> bool {
    let mut groups = Groups::default();
    let mut whole = true;
    for (c, kind) in differing(sheet, other).filter(|(c, _)| !rejected.iter().any(|r| r.contains(*c))) {
        if !groups.add(c, kind, room) {
            whole = false;
            break;
        }
    }
    groups.end_row(room);
    whole &= groups.done.len() <= room;
    groups.done.truncate(room);
    out.extend(groups.done.into_iter().map(|(range, kind)| Change {
        kind,
        what: What::Cells,
        sheet: i,
        name: sheet.name.clone(),
        range: Some(range),
        only_in: only_in(kind),
        before: side(before, other, range.start),
        now: side(now, sheet, range.start),
    }));
    whole
}

/// Cells of one kind joined into rectangles: first along a row, then with the row above when both
/// span the same columns.
#[derive(Default)]
struct Groups {
    done: Vec<(RangeRef, ChangeKind)>,
    /// The run being read, and those of the row being read, still to be joined to the row above.
    row: Vec<(RangeRef, ChangeKind)>,
    /// Rectangles that reach the last row joined, by their columns and kind.
    open: HashMap<(u32, u32, ChangeKind), usize>,
}

impl Groups {
    /// Adds a cell, given in reading order. `false` when there are more than `room` rectangles.
    fn add(&mut self, c: CellRef, kind: ChangeKind, room: usize) -> bool {
        if self.row.last().is_some_and(|(r, _)| r.start.row != c.row) {
            self.end_row(room);
        }
        match self.row.last_mut() {
            Some((r, k)) if *k == kind && r.end.col + 1 == c.col => r.end.col = c.col,
            _ => self.row.push((RangeRef::new(c, c), kind)),
        }
        self.done.len() <= room && self.row.len() <= room.saturating_add(1)
    }

    fn end_row(&mut self, room: usize) {
        let mut open = HashMap::with_capacity(self.row.len());
        for (r, kind) in self.row.drain(..) {
            let key = (r.start.col, r.end.col, kind);
            let above = self.open.get(&key).copied().filter(|i| self.done.get(*i).is_some_and(|(a, _)| a.end.row + 1 == r.start.row));
            let i = above.unwrap_or(self.done.len());
            if let Some((a, _)) = self.done.get_mut(i) {
                a.end.row = r.end.row;
            } else if self.done.len() <= room {
                // One more than there is room for says that the list was cut.
                self.done.push((r, kind));
            } else {
                break;
            }
            open.insert(key, i);
        }
        self.open = open;
    }
}

/// The cells that differ, in reading order. Those an array formula fills are part of its cell: a
/// workbook as its file holds it has their saved values, a calculated one works them out.
fn differing<'a>(now: &'a Sheet, before: &'a Sheet) -> impl Iterator<Item = (CellRef, ChangeKind)> + 'a {
    let arrays: Vec<(CellRef, RangeRef)> = [now, before].into_iter().flat_map(filled).collect();
    let content = |(c, cell): (CellRef, &'a Cell)| Some((c, Content::of(cell)?));
    let mut a = now.cells.iter().filter_map(content).peekable();
    let mut b = before.cells.iter().filter_map(content).peekable();
    std::iter::from_fn(move || {
        loop {
            let next = match (a.peek(), b.peek()) {
                (Some((x, _)), Some((y, _))) => (*x).min(*y),
                (Some((x, _)), None) => *x,
                (None, Some((y, _))) => *y,
                (None, None) => return None,
            };
            let x = a.next_if(|(c, _)| *c == next).map(|p| p.1);
            let y = b.next_if(|(c, _)| *c == next).map(|p| p.1);
            if x == y {
                continue;
            }
            let of_array =
                |v: &Content<'_>| matches!(v, Content::Constant(_)) && arrays.iter().any(|(anchor, r)| *anchor != next && r.contains(next));
            let kind = match (x.filter(|v| !of_array(v)), y.filter(|v| !of_array(v))) {
                (Some(_), Some(_)) => ChangeKind::Changed,
                (Some(_), None) => ChangeKind::Deleted,
                (None, Some(_)) => ChangeKind::Inserted,
                (None, None) => continue,
            };
            return Some((next, kind));
        }
    })
}

/// The ranges array formulas fill, with their first cell.
fn filled(sheet: &Sheet) -> Vec<(CellRef, RangeRef)> {
    let arrays = sheet.cells.iter().filter_map(|(c, cell)| Some((c, cell.formula.as_ref()?.array?)));
    // The filled ranges are of the last calculation: one whose formula has gone since fills nothing.
    let spilled =
        sheet.spill_ranges.iter().map(|(c, r)| (*c, *r)).filter(|(c, _)| sheet.cell(*c).is_some_and(|x| x.formula.is_some() || x.py.is_some()));
    let mut out: Vec<_> = arrays.chain(spilled).filter(|(_, r)| !r.is_single()).collect();
    out.sort_unstable_by_key(|(c, _)| *c);
    out.dedup();
    out
}

/// What a cell was given, as opposed to what it works out or how it looks.
enum Content<'a> {
    Constant(&'a Value),
    Formula(&'a gridcraft_model::Formula),
    Python(&'a gridcraft_model::PyCode),
}

impl<'a> Content<'a> {
    /// `None` for an empty cell, which can still have a format.
    fn of(cell: &'a Cell) -> Option<Content<'a>> {
        if let Some(f) = &cell.formula {
            return Some(Content::Formula(f));
        }
        if let Some(py) = &cell.py {
            return Some(Content::Python(py));
        }
        let blank = cell.value.is_empty() || cell.value.as_text().is_some_and(str::is_empty);
        (!blank).then_some(Content::Constant(&cell.value))
    }
}

impl PartialEq for Content<'_> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Content::Constant(a), Content::Constant(b)) => a == b,
            // Two files can write one formula with other spaces or case.
            (Content::Formula(a), Content::Formula(b)) => a.text == b.text || (a.expr.is_some() && a.expr == b.expr),
            (Content::Python(a), Content::Python(b)) => a == b,
            _ => false,
        }
    }
}

fn side(wb: &Workbook, sheet: &Sheet, c: CellRef) -> Option<Side> {
    let content = Content::of(sheet.cell(c)?)?;
    let clip = |t: &str| t.chars().take(MAX_TEXT).collect::<String>();
    let formula = match content {
        Content::Constant(_) => None,
        _ if crate::display::formula_hidden(wb, sheet, c) => None,
        Content::Formula(f) => Some(clip(&format!("={}", f.text.trim_start_matches('=')))),
        Content::Python(_) => Some(clip(&crate::display::edit_text(wb, sheet, c))),
    };
    let code = &wb.styles.get(sheet.style_id(c)).num_fmt;
    Some(Side { text: clip(&crate::display::value_text_as(wb, &sheet.value(c), code.as_str())), formula })
}

mod accept;
#[cfg(test)]
mod tests;

pub(crate) use accept::{accept, accept_all};
