//! PivotTables: reading the source list, grouping and aggregating, laying out the report and
//! writing it onto the sheet as static, styled cells.
//!
//! Behaviour follows Excel's documented PivotTable model (rows/columns/values/filters areas,
//! Compact/Outline/Tabular layouts, subtotals, grand totals, show-values-as); the code and the
//! look (our own palette) are original.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use gridcraft_core::date::datetime_from_serial;
pub use gridcraft_core::quote_sheet;
use gridcraft_core::{CellError, CellRef, MAX_COLS, MAX_ROWS, RangeRef, Value, number_to_text, split_sheet};
use gridcraft_model::{
    BorderLine, BorderStyle, Cell, Chart, Color, DefinedName, Fill, HAlign, NumFmt, PIVOT_MONTHS, PIVOT_QUARTERS, PivotDataCell, PivotDateGroup,
    PivotField, PivotFilter, PivotFunc, PivotGroupBy, PivotItemRef, PivotLayout, PivotLookup, PivotShape, PivotShowAs, PivotSort, PivotTable,
    PivotValue, PivotWords, Series, Sheet, Style, StyleId, Workbook,
};

use crate::pivot_calc::CalcSet;

mod charts;
mod compute;
mod groups;
mod items;
mod keep;
mod output;

use charts::rebind_charts;
pub use charts::{chart_link, chart_series, clear_output, links_to, parse_chart_link};
use compute::compute_from;
pub use compute::{NOT_A_VALUE_CELL, detail_cells, detail_records};
pub use items::{distinct_labels, func_caption, item_label};
#[cfg(test)]
use output::data_cols_exceed_sheet;
pub use output::{CellKind, OutCell, Output, RowKind};
use output::{cell_style, look};
/// Largest source block read (cells).
pub const MAX_SOURCE_CELLS: u64 = 10_000_000;
/// Largest report written (cells).
pub const MAX_OUTPUT_CELLS: u64 = 2_000_000;
/// Most fields in the Rows plus Columns areas.
pub const MAX_AXIS_FIELDS: usize = 32;
/// Most fields in the Values area.
pub const MAX_VALUE_FIELDS: usize = 256;
/// Most report value cells a report may have (every one is indexed for GETPIVOTDATA; bigger
/// reports are rejected).
pub const MAX_INDEXED_CELLS: usize = 1_000_000;

// ---------------------------------------------------------------- source

/// The source list: header names, per-column number formats and the records.
#[derive(Clone, Debug)]
pub struct Source {
    pub sheet: usize,
    pub range: RangeRef,
    pub headers: Vec<String>,
    pub formats: Vec<String>,
    /// Every non-blank value in the column is a number.
    pub numeric: Vec<bool>,
    /// Numeric with a date number format.
    pub dates: Vec<bool>,
    pub rows: Vec<Vec<Value>>,
    /// The sheet row of each record. Like Excel, a blank row among the others is a record of
    /// blanks, and the blank rows at the end of the range are a single one.
    pub record_rows: Vec<u32>,
    /// The column that each of those after the range groups (see [`groups`]).
    grouped: Vec<usize>,
    /// Of the columns that group numbers: the names of their groups, in order.
    stretches: HashMap<usize, Vec<String>>,
}

impl Source {
    /// Takes out the columns that the source doesn't have (see [`groups`]).
    fn without_groups(mut self) -> Source {
        let own = self.range.width() as usize;
        self.rows.iter_mut().for_each(|r| r.truncate(own));
        self.headers.truncate(own);
        self.formats.truncate(own);
        self.numeric.truncate(own);
        self.dates.truncate(own);
        self.grouped.clear();
        self.stretches.clear();
        self
    }
    /// The column named `name`: the exact header (case-insensitive) first, then, when exactly one
    /// header matches it without its leading and trailing spaces, that one (so `Region` finds
    /// `Region `).
    pub fn col(&self, name: &str) -> Option<usize> {
        self.headers.iter().position(|h| h.eq_ignore_ascii_case(name)).or_else(|| {
            let mut found = self.headers.iter().enumerate().filter(|(_, h)| h.trim().to_lowercase() == name.trim().to_lowercase());
            match (found.next(), found.next()) {
                (Some((i, _)), None) => Some(i),
                _ => None,
            }
        })
    }
    /// Per record: the column's cell is a number whose own format is a date (Excel caches such
    /// a number as `<d>` and sorts it after errors), and no cell of the column holds that number
    /// with a non-date format: a number in any General cell is a number item, whatever the row
    /// order or report filter. Looks up each distinct style once.
    pub fn date_cells(&self, wb: &Workbook, col: usize) -> Vec<bool> {
        if let Some(&base) = col.checked_sub(self.range.width() as usize).and_then(|g| self.grouped.get(g)) {
            let dates = self.date_cells(wb, base);
            return dates.into_iter().zip(&self.rows).map(|(d, rec)| d && rec.get(col) == rec.get(base)).collect();
        }
        let (Some(sh), Ok(off)) = (wb.sheet(self.sheet), u32::try_from(col)) else {
            return vec![false; self.rows.len()];
        };
        let c = self.range.start.col + off;
        let mut memo: HashMap<StyleId, bool> = HashMap::new();
        let mut dates: Vec<bool> = self
            .rows
            .iter()
            .zip(&self.record_rows)
            .map(|(rec, &row)| {
                rec.get(col).is_some_and(Value::is_number)
                    && *memo
                        .entry(sh.style_id(CellRef::new(row, c)))
                        .or_insert_with_key(|id| crate::display::number_format(wb.styles.get(*id).num_fmt.as_str()).is_date())
            })
            .collect();
        if !dates.contains(&true) {
            return dates;
        }
        let number = |rec: &Vec<Value>| match rec.get(col) {
            Some(Value::Number(n)) => Some(n.to_bits()),
            _ => None,
        };
        let general: HashSet<u64> = dates.iter().zip(&self.rows).filter(|(d, _)| !**d).filter_map(|(_, rec)| number(rec)).collect();
        if !general.is_empty() {
            for (d, rec) in dates.iter_mut().zip(&self.rows) {
                if *d && number(rec).is_some_and(|n| general.contains(&n)) {
                    *d = false;
                }
            }
        }
        dates
    }
}

/// Absolute reference text for a range on a sheet: `Sheet1!$A$1:$E$20`.
pub fn range_text(sheet_name: &str, r: RangeRef) -> String {
    let abs = |c: CellRef| format!("${}${}", gridcraft_core::col_to_letters(c.col), c.row as u64 + 1);
    format!("{}!{}:{}", quote_sheet(sheet_name), abs(r.start), abs(r.end))
}

/// Resolves source text (range, table name or defined name) to (sheet, range including header).
pub fn resolve_source(wb: &Workbook, text: &str, default_sheet: usize) -> Result<(usize, RangeRef), String> {
    resolve_source_with_names(wb, text, default_sheet, |_| {})
}

/// Resolves a source and visits the names followed along the supported alias chain.
pub(crate) fn resolve_source_with_names(
    wb: &Workbook,
    text: &str,
    default_sheet: usize,
    mut visit: impl FnMut(&DefinedName),
) -> Result<(usize, RangeRef), String> {
    resolve_inner(wb, text, default_sheet, 0, &mut visit)
}

fn resolve_inner(
    wb: &Workbook,
    text: &str,
    default_sheet: usize,
    depth: u32,
    visit: &mut impl FnMut(&DefinedName),
) -> Result<(usize, RangeRef), String> {
    const INVALID: &str = "The reference isn't valid.";
    let t = text.trim().trim_start_matches('=').trim();
    if t.is_empty() || depth > 4 {
        return Err(INVALID.into());
    }
    if let Some((si, ti)) = wb.table(t)
        && let Some(tb) = wb.sheet(si).and_then(|s| s.tables.get(ti))
    {
        if !tb.header_row {
            return Err("The table needs a header row to be used as a PivotTable source.".into());
        }
        let end_row = tb.range.end.row.saturating_sub(tb.totals_row as u32).max(tb.range.start.row);
        return Ok((si, RangeRef::new(tb.range.start, CellRef::new(end_row, tb.range.end.col))));
    }
    let (sheet, body) = split_sheet(t);
    if let Some(r) = RangeRef::parse(body) {
        let si = match sheet {
            Some(n) => wb.sheet_index(&n).ok_or_else(|| INVALID.to_string())?,
            None => default_sheet,
        };
        let sh = wb.sheet(si).ok_or_else(|| INVALID.to_string())?;
        let r = if r.is_full_cols() || r.is_full_rows() {
            // One row past the last used one, for the blank record whole columns end with.
            let used = sh.used_range().ok_or_else(|| INVALID.to_string())?;
            let past = CellRef::new((used.end.row + 1).min(MAX_ROWS - 1), used.end.col);
            r.intersection(&RangeRef::new(used.start, past)).ok_or_else(|| INVALID.to_string())?
        } else {
            r
        };
        return Ok((si, r));
    }
    if sheet.is_none()
        && let Some(n) = wb.name(t, default_sheet)
    {
        visit(n);
        return resolve_inner(wb, &n.formula, default_sheet, depth + 1, visit);
    }
    Err(INVALID.into())
}

const FIELD_NAME_ERR: &str =
    "The PivotTable field name is not valid. To create a PivotTable, you must use data that is organized as a list with labeled columns.";

/// The text of a source header. A refresh names the fields by it and the XLSX writer matches the
/// cached names by it, so both must read the same: the value as the cell shows it, also while the
/// sheet shows formulas. Excel names the field by the header as it is, spaces included.
pub fn header_text(wb: &Workbook, sheet: &Sheet, c: CellRef) -> String {
    crate::display::value_text_as(wb, &sheet.value(c), wb.styles.get(sheet.style_id(c)).num_fmt.as_str())
}

/// Reads the source list.
pub fn read_source(wb: &Workbook, text: &str, default_sheet: usize) -> Result<Source, String> {
    let (si, r) = resolve_source(wb, text, default_sheet)?;
    let sh = wb.sheet(si).ok_or("The reference isn't valid.")?;
    if r.count() > MAX_SOURCE_CELLS {
        return Err("The source range is too large for a PivotTable.".into());
    }
    let mut headers: Vec<String> = Vec::new();
    // Names taken so far (lower-case), and the next suffix to try for each repeated header, so
    // that thousands of equal headers don't take cubic time.
    let mut taken: HashSet<String> = HashSet::new();
    let mut next_suffix: HashMap<String, usize> = HashMap::new();
    let mut formats = Vec::new();
    for c in r.start.col..=r.end.col {
        let h = header_text(wb, sh, CellRef::new(r.start.row, c));
        if h.trim().is_empty() {
            return Err(FIELD_NAME_ERR.into());
        }
        let key = h.to_ascii_lowercase();
        let mut n = h.clone();
        let mut k = next_suffix.get(&key).copied().unwrap_or(2);
        while taken.contains(&n.to_ascii_lowercase()) {
            n = format!("{h}{k}");
            k += 1;
        }
        next_suffix.insert(key, k);
        taken.insert(n.to_ascii_lowercase());
        headers.push(n);
        let fmt = if r.end.row > r.start.row {
            wb.styles.get(sh.style_id(CellRef::new(r.start.row + 1, c))).num_fmt.as_str().to_string()
        } else {
            "General".into()
        };
        formats.push(fmt);
    }
    let w = headers.len();
    let mut rows = Vec::new();
    let mut record_rows = Vec::new();
    let mut numeric = vec![true; w];
    let mut any = vec![false; w];
    if r.end.row > r.start.row {
        // The blank rows after the last record read.
        let mut blank: Vec<u32> = Vec::new();
        for row in r.start.row + 1..=r.end.row {
            let rec: Vec<Value> = (r.start.col..=r.end.col).map(|c| sh.value(CellRef::new(row, c)).scalar()).collect();
            if rec.iter().all(Value::is_empty) {
                blank.push(row);
                continue;
            }
            for row in blank.drain(..) {
                record_rows.push(row);
                rows.push(vec![Value::Empty; w]);
            }
            for (i, v) in rec.iter().enumerate() {
                if !v.is_empty() {
                    if let Some(a) = any.get_mut(i) {
                        *a = true;
                    }
                    if !v.is_number()
                        && let Some(n) = numeric.get_mut(i)
                    {
                        *n = false;
                    }
                }
            }
            record_rows.push(row);
            rows.push(rec);
        }
        if let Some(&row) = blank.first() {
            record_rows.push(row);
            rows.push(vec![Value::Empty; w]);
        }
    }
    for (n, a) in numeric.iter_mut().zip(any.iter()) {
        *n = *n && *a;
    }
    let dates = numeric.iter().zip(formats.iter()).map(|(n, f)| *n && crate::display::parsed(f).is_date()).collect();
    Ok(Source { sheet: si, range: r, headers, formats, numeric, dates, rows, record_rows, grouped: vec![], stretches: HashMap::new() })
}

/// Reads the source list of `pt`, and after its columns one for each field that groups another.
fn read_source_of(wb: &Workbook, pt: &PivotTable, default_sheet: usize) -> Result<Source, String> {
    let mut src = read_source(wb, &pt.source, default_sheet)?;
    groups::add(&mut src, &pt.groups)?;
    Ok(src)
}

/// Computes a PivotTable report from the workbook.
pub fn compute(wb: &Workbook, pt: &PivotTable, pivot_sheet: usize) -> Result<Output, String> {
    let src = read_source_of(wb, pt, pivot_sheet)?;
    compute_from(wb, pt, &src, None)
}

/// Recomputes a pivot and writes its report. With `replace` false, refuses when the target area
/// holds other data. Returns the written area.
pub fn refresh(wb: &mut Workbook, sheet: usize, idx: usize, replace: bool) -> Result<RangeRef, String> {
    let pt = wb.sheet(sheet).and_then(|s| s.pivots.get(idx)).cloned().ok_or("There's no such PivotTable.")?;
    if let Some(what) = &pt.not_modelled {
        return Err(format!("This PivotTable can't be refreshed here because it uses {what}. It stays as it is."));
    }
    if !pt.groups.is_empty() {
        // Only the file's own parts have the groups, and a definition that changed is written anew.
        let read = wb.sheet(sheet).and_then(|s| s.preserved.as_deref()).and_then(|p| p.pivots.iter().find(|k| k.table.id == pt.id));
        if !read.is_some_and(|k| pt.same_report(&k.table)) {
            return Err("This PivotTable can't be changed here because it uses grouped items. It can only be refreshed.".into());
        }
    }
    let src = read_source_of(wb, &pt, sheet)?;
    let out = compute_from(wb, &pt, &src, None)?;
    // The headers as read, a repeated one not numbered, so a save can tell a numbered copy from a
    // header that ends in a number.
    let header_texts: Vec<String> = wb
        .sheet(src.sheet)
        .map(|sh| (src.range.start.col..=src.range.end.col).map(|c| header_text(wb, sh, CellRef::new(src.range.start.row, c))).collect())
        .unwrap_or_else(|| src.headers.clone());
    let h = out.height().max(1);
    let w = out.width.max(1);
    let k = out.body_offset;
    let origin_row = if pt.anchor.row >= k { pt.anchor.row - k } else { pt.anchor.row };
    let origin = CellRef::new(origin_row, pt.anchor.col);
    let end_row = origin.row as u64 + h as u64 - 1;
    let end_col = origin.col as u64 + w as u64 - 1;
    if end_row >= MAX_ROWS as u64 || end_col >= MAX_COLS as u64 {
        return Err("The PivotTable report will not fit on the sheet. Choose a different location.".into());
    }
    let area = RangeRef::new(origin, CellRef::new(end_row as u32, end_col as u32));
    let sh = wb.sheet(sheet).ok_or("There's no such sheet.")?;
    for (j, other) in sh.pivots.iter().enumerate() {
        if j != idx && other.last_range.is_some_and(|r| r.intersects(&area)) {
            return Err("A PivotTable report cannot overlap another PivotTable report.".into());
        }
    }
    if sh.is_protected() {
        return Err("The cell or chart you're trying to change is on a protected sheet.".into());
    }
    if let Ok((ssi, sr)) = resolve_source(wb, &pt.source, sheet)
        && ssi == sheet
        && sr.intersects(&area)
    {
        return Err("The PivotTable report can't overlap its source data. Choose a different location.".into());
    }
    if sh.tables.iter().any(|t| t.range.intersects(&area)) {
        return Err("A PivotTable report cannot overlap a table.".into());
    }
    if !replace {
        for (c, cell) in sh.cells.iter_range(area) {
            if cell.has_content() && !pt.last_range.is_some_and(|r| r.contains(c)) {
                return Err(format!(
                    "There's already data in {}!{}. Do you want to replace it? (Run again with replace: true to overwrite.)",
                    quote_sheet(&sh.name),
                    c.a1()
                ));
            }
        }
        if let Some(c) = sh.spill.keys().find(|c| area.contains(**c) && !pt.last_range.is_some_and(|r| r.contains(**c))) {
            return Err(format!(
                "There's already data in {}!{}. Do you want to replace it? (Run again with replace: true to overwrite.)",
                quote_sheet(&sh.name),
                c.a1()
            ));
        }
    }
    // Styles first (the style table is workbook-wide). A report that came in a file keeps its look.
    let kept = keep::Kept::new(wb, sh, &pt);
    let same_rows = kept.as_ref().map(|k| k.rows(&out)).unwrap_or_default();
    let old_cols = kept.as_ref().map(|k| k.columns(&out)).unwrap_or_default();
    let known = kept.as_ref().map(|k| k.known(&out)).unwrap_or_default();
    let mut styles: Vec<Option<Vec<(StyleId, Option<Style>)>>> = Vec::new();
    for (ri, row) in out.grid.iter().enumerate() {
        styles.push(kept.as_ref().and_then(|k| Some((k, k.row(wb, &out, ri, same_rows.get(ri).copied().flatten())?))).map(|(k, (at, same))| {
            let of = |(ci, oc): (usize, &OutCell)| {
                let filter = out.row_kinds.get(ri) == Some(&RowKind::Filter);
                let col = if filter { ci as u32 } else { old_cols.get(ci).copied().unwrap_or(0) };
                k.style(wb, CellRef::new(at.row, at.col + col), same, oc, known.get(ci) != Some(&false))
            };
            row.iter().enumerate().map(of).collect()
        }));
    }
    let keeps = kept.is_some();
    let lk = look(&pt.style);
    let header_last = out.row_kinds.iter().rposition(|k| *k == RowKind::Header);
    let mut cache: HashMap<Style, StyleId> = HashMap::new();
    let mut cells: Vec<(CellRef, Cell)> = Vec::new();
    for (ri, row) in out.grid.iter().enumerate() {
        let rk = out.row_kinds.get(ri).copied().unwrap_or(RowKind::Blank);
        if rk == RowKind::Blank {
            continue;
        }
        for (ci, oc) in row.iter().enumerate() {
            if rk == RowKind::Filter && oc.value.is_empty() {
                continue;
            }
            if rk == RowKind::Placeholder && oc.value.is_empty() {
                continue;
            }
            let flag = match rk {
                RowKind::Header => Some(ri) == header_last,
                RowKind::Filter => ci == 0,
                _ => false,
            };
            let old = styles.get(ri).and_then(Option::as_ref).and_then(|r| r.get(ci));
            let st = match old {
                Some((_, Some(st))) => st.clone(),
                Some((id, None)) => wb.styles.get(*id).clone(),
                // The report had nothing like it: a plain cell.
                None if keeps => Style::default(),
                None => cell_style(&lk, rk, oc, flag),
            };
            let id = match (old, cache.get(&st)) {
                (Some((id, None)), _) | (_, Some(id)) => *id,
                _ => {
                    let id = wb.styles.intern(st.clone());
                    cache.insert(st, id);
                    id
                }
            };
            // An empty cell is stored when it doesn't look like its row or column.
            let at = CellRef::new(origin.row + ri as u32, origin.col + ci as u32);
            let plain = if keeps { wb.sheet(sheet).map(|s| s.inherited_style_id(at)).unwrap_or_default() } else { StyleId::default() };
            if oc.value.is_empty() && id == plain {
                continue;
            }
            cells.push((
                CellRef::new(origin.row + ri as u32, origin.col + ci as u32),
                Cell { value: oc.value.clone(), formula: None, style: id, py: None, rich: None },
            ));
        }
    }
    // Column widths that fit the labels.
    let mut widths: HashMap<u32, f32> = HashMap::new();
    for (c, cell) in &cells {
        if cell.value.is_empty() {
            continue;
        }
        let st = wb.styles.get(cell.style);
        let text = crate::display::format(&cell.value, st.num_fmt.as_str(), wb).text;
        let wpt = crate::cmd::format::approx_text_width(&text, st.font.size, st.font.bold) + st.align.indent as f32 * 9.0 + 14.0;
        let e = widths.entry(c.col).or_insert(0.0);
        *e = e.max(wpt.min(320.0));
    }
    let shm = wb.sheet_mut(sheet).ok_or("There's no such sheet.")?;
    for old in
        pt.last_range.into_iter().flat_map(|old| keep::replaced(old, pt.anchor)).chain(keep::replaced(area, CellRef::new(origin.row + k, origin.col)))
    {
        shm.take_cells(old);
    }
    for (c, cell) in cells {
        if cell.value.is_empty() {
            shm.cells.keep(c, cell);
        } else {
            shm.set_cell(c, cell);
        }
    }
    for (col, wpt) in widths {
        if wpt > shm.col_width(col) && !shm.is_col_hidden(col) {
            shm.cols.entry(col).or_default().set_size(Some(wpt));
        }
    }
    if let Some(p) = shm.pivots.get_mut(idx) {
        p.last_range = Some(area);
        p.shape = keeps.then(|| PivotShape {
            header_rows: out.row_kinds.iter().filter(|k| **k == RowKind::Header).count() as u32,
            label_cols: out.label_cols,
            grand_row: out.row_kinds.last() == Some(&RowKind::Grand),
            grand_col: out.grand_col,
            values: p.values.clone(),
        });
        p.cache_fields = header_texts;
    }
    let sheet_name = shm.name.clone();
    rebind_charts(wb, &sheet_name, &pt.name, origin, &out);
    // The index of the new report; its lookup hash is built on the first GETPIVOTDATA.
    if let Some(p) = wb.sheet_mut(sheet).and_then(|s| s.pivots.get_mut(idx)) {
        let index = PivotLookup::default();
        index.set_cells(out.data);
        p.data_index = index;
    }
    Ok(area)
}

/// The value cells of a PivotTable's report, for GETPIVOTDATA when a refresh did not set the
/// index (a workbook just opened from XLSX): what the file says each row and column of the report
/// is, whatever its source has now, or else what [`index_from_source`] finds.
pub fn index_cells(wb: &Workbook, sheet: usize, pt: &PivotTable) -> Result<Vec<PivotDataCell>, String> {
    // A cache to refresh on open can have been saved after a refresh here, which leaves the file's
    // list of rows and columns as it was: the source knows better, if it still gives the report.
    let source_first = gridcraft_xlsx::kept_cache_is_stale(wb, sheet, pt);
    if source_first && let Ok(cells) = index_from_source(wb, sheet, pt) {
        return Ok(cells);
    }
    gridcraft_xlsx::kept_report_cells(wb, sheet, pt).map_or_else(|| index_from_source(wb, sheet, pt), Ok)
}

/// The value cells of a report without its file's definition. The positions must describe the
/// report as it is stored on the sheet, not as the current source would render it: the source is
/// recomputed only to learn the layout, and the result is accepted when every label and header
/// cell of that layout equals the stored cell at the same place. A source changed since the last
/// refresh gives a different layout, so there is no trustworthy index and the lookup fails until a
/// refresh.
pub fn index_from_source(wb: &Workbook, sheet: usize, pt: &PivotTable) -> Result<Vec<PivotDataCell>, String> {
    const STALE: &str = "The stored report no longer matches the source. Refresh the PivotTable.";
    let report = pt.last_range.ok_or("The PivotTable has no report.")?;
    let out = compute(wb, pt, sheet)?;
    let sh = wb.sheet(sheet).ok_or("There's no such sheet.")?;
    let rows = u64::from(report.end.row) - u64::from(report.start.row) + 1;
    let cols = u64::from(report.end.col) - u64::from(report.start.col) + 1;
    if rows != u64::from(out.height().max(1)) || cols != u64::from(out.width.max(1)) {
        return Err(STALE.into());
    }
    let labels = [CellKind::Header, CellKind::RowLabel, CellKind::ColLabel, CellKind::Filter];
    for (r, row) in out.grid.iter().enumerate() {
        for (c, oc) in row.iter().enumerate() {
            if labels.contains(&oc.kind) && sh.value(CellRef::new(report.start.row + r as u32, report.start.col + c as u32)) != oc.value {
                return Err(STALE.into());
            }
        }
    }
    Ok(out.data)
}

#[cfg(test)]
mod fit_tests {
    use super::data_cols_exceed_sheet;

    #[test]
    fn column_budget_counts_value_fields_and_grand_total() {
        assert!(!data_cols_exceed_sheet(64, true, 128));
        assert!(data_cols_exceed_sheet(64, true, 256));
        assert!(!data_cols_exceed_sheet(64, false, 256));
        assert!(!data_cols_exceed_sheet(16_384, false, 0));
        assert!(data_cols_exceed_sheet(16_385, false, 0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(headers: &[&str]) -> Source {
        Source {
            sheet: 0,
            range: RangeRef::parse("A1:C2").unwrap(),
            headers: headers.iter().map(|h| h.to_string()).collect(),
            formats: vec![],
            numeric: vec![],
            dates: vec![],
            rows: vec![],
            record_rows: vec![],
            grouped: vec![],
            stretches: HashMap::new(),
        }
    }

    #[test]
    fn column_lookup_trims_and_compares_case_for_every_script() {
        let s = source(&["RÉGION ", "Sales", "Qty"]);
        assert_eq!(s.col("RÉGION "), Some(0));
        assert_eq!(s.col("région"), Some(0), "non-ASCII case differs and the header has a trailing space");
        assert_eq!(s.col("sales"), Some(1));
        // Two headers that match once trimmed are ambiguous: neither is picked.
        assert_eq!(source(&["Region ", " Region"]).col("Region"), None);
    }
}
