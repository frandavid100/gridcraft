//! The look of a report that came in a file: a refresh gives each new cell the style of the old
//! cell with its part in the report (same header, same item, same kind of row), as Excel keeps it.

use std::collections::HashMap;

use gridcraft_core::{CellRef, RangeRef, Value};
use gridcraft_model::{PivotShape, PivotTable, PivotValue, Sheet, Style, StyleId, Workbook};

use super::output::{CellKind, Output, RowKind, look};

/// Columns of a report filter: its name and what it shows. Beside them the sheet can have notes.
pub(super) const FILTER_COLS: u32 = 2;

/// Where the old cells of a report are that a refresh replaces.
pub(super) fn replaced(old: RangeRef, anchor: CellRef) -> Vec<RangeRef> {
    let body = RangeRef::new(CellRef::new(anchor.row.max(old.start.row), old.start.col), old.end);
    if anchor.row <= old.start.row {
        return vec![body];
    }
    // The row between the filters and the body isn't the report's.
    let last = anchor.row.saturating_sub(2).max(old.start.row);
    vec![RangeRef::new(old.start, CellRef::new(last, old.start.col.saturating_add(FILTER_COLS - 1))), body]
}

/// The style of each cell of a new report, by the old one on the sheet.
pub(super) struct Kept<'a> {
    sheet: &'a Sheet,
    anchor: CellRef,
    shape: &'a PivotShape,
    /// Rows and columns of the old report from its anchor, its filters and its columns.
    rows: u32,
    cols: u32,
    filters: u32,
    /// The names of each row below the headers and of each column of values.
    row_names: Vec<String>,
    col_names: Vec<String>,
    /// The column of values of each last header.
    last_headers: HashMap<String, u32>,
    /// The name of each value field, and whether the old report had it as it is.
    values: Vec<(&'a str, bool)>,
}

/// The names of each line of a report: those of its own and, for a level that it leaves empty, the
/// one above. `lines` has the cells of every line, outer levels first.
fn names(lines: impl Iterator<Item = Vec<Value>>) -> Vec<String> {
    let mut path: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for line in lines {
        path.resize(line.len(), String::new());
        if let Some(first) = line.iter().position(|v| !v.is_empty()) {
            for (name, v) in path.iter_mut().zip(&line).skip(first) {
                *name = v.display().to_lowercase();
            }
        }
        out.push(path.iter().filter(|n| !n.is_empty()).map(String::as_str).collect::<Vec<_>>().join("\u{1f}"));
    }
    out
}

/// The old line of each new one: of the lines of one name, the first is the first.
fn same_lines(old: &[String], new: &[String]) -> Vec<Option<u32>> {
    let mut places: HashMap<&str, (Vec<u32>, usize)> = HashMap::new();
    for (i, name) in (0..).zip(old) {
        places.entry(name).or_default().0.push(i);
    }
    new.iter()
        .map(|name| {
            let (found, next) = places.get_mut(name.as_str())?;
            let at = found.get(*next).or(found.last()).copied();
            *next += 1;
            at
        })
        .collect()
}

impl<'a> Kept<'a> {
    /// `None` when the report on the sheet has the look of its style, which a refresh gives again.
    pub(super) fn new(wb: &Workbook, sheet: &'a Sheet, pt: &'a PivotTable) -> Option<Kept<'a>> {
        let (shape, old, anchor) = (pt.shape.as_ref()?, pt.last_range?, pt.anchor);
        let rows = (old.end.row + 1).checked_sub(anchor.row)?;
        let cols = old.width();
        if shape.header_rows >= rows || shape.label_cols >= cols.max(1) + 1 {
            return None;
        }
        if shape.header_rows > 0 && wb.styles.get(sheet.style_id(anchor)).fill == gridcraft_model::Fill::solid(look(&pt.style).header_fill) {
            return None;
        }
        let at = |r: u32, c: u32| sheet.value(CellRef::new(anchor.row + r, anchor.col + c));
        let mut out = Kept {
            sheet,
            anchor,
            shape,
            rows,
            cols,
            filters: anchor.row.saturating_sub(old.start.row).saturating_sub(1),
            row_names: names((shape.header_rows..rows).map(|r| (0..shape.label_cols).map(|c| at(r, c)).collect())),
            col_names: names((shape.label_cols..cols).map(|c| (0..shape.header_rows).map(|r| at(r, c)).collect())),
            last_headers: HashMap::new(),
            values: pt
                .values
                .iter()
                .map(|v| (v.name.as_str(), shape.values.iter().any(|o| PivotValue { name: v.name.clone(), ..o.clone() } == *v)))
                .collect(),
        };
        let text = |v: Value| v.display().trim().to_lowercase();
        if let Some(r) = shape.header_rows.checked_sub(1) {
            for c in shape.label_cols..cols {
                out.last_headers.entry(text(at(r, c))).or_insert(c);
            }
        }
        Some(out)
    }

    fn old(&self, row: u32, col: u32) -> CellRef {
        CellRef::new(self.anchor.row + row, self.anchor.col + col)
    }

    /// The old column for each column of the new report.
    pub(super) fn columns(&self, out: &Output) -> Vec<u32> {
        let PivotShape { label_cols, grand_col, .. } = *self.shape;
        let heads: Vec<_> = out.grid.iter().zip(&out.row_kinds).filter(|(_, k)| **k == RowKind::Header).map(|(row, _)| row).collect();
        let last_value = (self.cols - 1).saturating_sub(u32::from(grand_col)).max(label_cols.min(self.cols - 1));
        let column = |c: u32| heads.iter().filter_map(|r| r.get(c as usize)).map(|o| o.value.clone()).collect();
        let same = same_lines(&self.col_names, &names((out.label_cols..out.width).map(column)));
        (0..out.width)
            .map(|c| {
                if c < out.label_cols {
                    return c.min(label_cols.saturating_sub(1));
                }
                if out.grand_col && c + 1 == out.width && grand_col {
                    return self.cols - 1;
                }
                let found = same.get((c - out.label_cols) as usize).copied().flatten().map(|i| label_cols + i).or_else(|| {
                    let last = heads.last()?.get(c as usize)?.value.display().trim().to_lowercase();
                    self.last_headers.get(&last).filter(|_| !last.is_empty()).copied()
                });
                found.unwrap_or_else(|| (label_cols + (c - out.label_cols)).min(last_value))
            })
            .collect()
    }

    /// For each row of the new report, the one below the old headers with its names.
    pub(super) fn rows(&self, out: &Output) -> Vec<Option<u32>> {
        let body = |k: &RowKind| matches!(k, RowKind::Item(_) | RowKind::Subtotal | RowKind::Grand);
        let Some(first) = out.row_kinds.iter().position(body) else { return Vec::new() };
        let labels = |row: &Vec<super::OutCell>| row.iter().take(out.label_cols as usize).map(|o| o.value.clone()).collect();
        let same = same_lines(&self.row_names, &names(out.grid.iter().skip(first).map(labels)));
        vec![None; first].into_iter().chain(same).collect()
    }

    /// The old row for row `r` of the new report, and whether it is of the same item. `None` for a
    /// row that isn't the report's or that the old one had nothing like.
    pub(super) fn row(&self, wb: &Workbook, out: &Output, r: usize, same: Option<u32>) -> Option<(CellRef, bool)> {
        let kind = out.row_kinds.get(r)?;
        let PivotShape { header_rows, label_cols, grand_row, .. } = *self.shape;
        let last = self.rows - 1;
        if let Some(row) = same {
            return Some((self.old(header_rows + row, 0), true));
        }
        let row = match kind {
            RowKind::Blank | RowKind::Placeholder => return None,
            RowKind::Filter => {
                let first = (self.anchor.row - self.filters.min(self.anchor.row)).saturating_sub(1);
                let row = first + u32::try_from(r).ok()?.min(self.filters.checked_sub(1)?);
                return Some((CellRef::new(row, self.anchor.col), true));
            }
            RowKind::Header => {
                let after = out.row_kinds.iter().skip(r + 1).filter(|k| **k == RowKind::Header).count() as u32;
                let row = header_rows.checked_sub(1)?.saturating_sub(after);
                return Some((self.old(row, 0), true));
            }
            RowKind::Grand if grand_row => last,
            RowKind::Item(_) | RowKind::Subtotal | RowKind::Grand => {
                let cells = out.grid.get(r)?;
                let labels = cells.get(..out.label_cols as usize)?;
                let (place, cell) = labels.iter().enumerate().find(|(_, o)| !o.value.is_empty())?;
                // One as deep: with its label in the same column and as far in.
                let body = header_rows..=last.saturating_sub(u32::from(grand_row)).max(header_rows);
                let like = |row: &u32| {
                    let first = (0..label_cols).find(|c| !self.sheet.value(self.old(*row, *c)).is_empty());
                    first == Some(place as u32)
                        && (label_cols > 1 || wb.styles.get(self.sheet.style_id(self.old(*row, place as u32))).align.indent == cell.indent)
                };
                let row = body.clone().find(like).unwrap_or(*body.start());
                return Some((self.old(row, 0), false));
            }
        };
        Some((self.old(row, 0), true))
    }

    /// For each column, whether the old report had its value as it is.
    pub(super) fn known(&self, out: &Output) -> Vec<bool> {
        let all = self.values.iter().all(|(_, had)| *had);
        let heads = out.row_kinds.iter().rposition(|k| *k == RowKind::Header).and_then(|r| out.grid.get(r));
        let of = |h: &super::OutCell| {
            let text = h.value.display();
            self.values.iter().find(|(name, _)| text.ends_with(name)).map_or(all, |(_, had)| *had)
        };
        if self.values.len() < 2 { vec![all; out.width as usize] } else { heads.into_iter().flatten().map(of).collect() }
    }

    /// The style of a new cell like the old one at `at`. `same` when that was of the same item.
    pub(super) fn style(&self, wb: &Workbook, at: CellRef, same: bool, cell: &super::OutCell, known: bool) -> (StyleId, Option<Style>) {
        let id = self.sheet.style_id(at);
        let old = wb.styles.get(id);
        let mut new = old.clone();
        let label = matches!(cell.kind, CellKind::RowLabel | CellKind::ColLabel);
        let format = if matches!(cell.kind, CellKind::Data | CellKind::Subtotal | CellKind::GrandTotal) && cell.value.is_number() {
            cell.num_fmt.as_ref().filter(|_| !known)
        } else {
            cell.num_fmt.as_ref().filter(|_| cell.value.is_number() && !self.sheet.value(at).is_number())
        };
        if let Some(format) = format {
            new.num_fmt = gridcraft_model::NumFmt::new(format);
        }
        if label && !same {
            new.align.indent = if self.shape.label_cols == 1 { cell.indent.min(15) } else { new.align.indent };
        }
        let changed = new != *old;
        (id, changed.then_some(new))
    }
}
