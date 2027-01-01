//! The PivotTables of a document. What they show is in the cells already; this is what they are
//! made of, so that they can be refreshed, changed and saved. One with something the model has
//! no place for is left as cells, and counted.

use std::collections::HashMap;

use craft_xml::El;
use gridcraft_core::{CellRef, MAX_ROWS, RangeRef, Value, quote_sheet};
use gridcraft_model::{PivotDateGroup, PivotField, PivotFilter, PivotFunc, PivotLayout, PivotShowAs, PivotSort, PivotTable, PivotValue, Workbook};

use super::{address_list, area};
use crate::{LeftOut, ReadReport};

/// How many fields of one table are read.
const MAX_FIELDS: usize = 4096;

/// Adds the PivotTables to the sheets they are on. Whether all could be.
pub(super) fn read(parts: &[El], wb: &mut Workbook, sheets: &HashMap<String, String>, report: &mut ReadReport) -> bool {
    let mut left = 0;
    let all = parts.iter().filter(|e| e.name == "table:data-pilot-tables").flat_map(|e| e.children("table:data-pilot-table"));
    for (i, e) in all.enumerate() {
        match table(e, wb, sheets) {
            Some((si, pt)) => {
                if let Some(sheet) = wb.sheet_mut(si) {
                    sheet.pivots.push(PivotTable { id: i as u32 + 1, ..pt });
                }
            }
            None => left += 1,
        }
    }
    report.leave(LeftOut::PivotTables, left);
    left == 0
}

/// The sheet and the cells of an address such as `Data.A1:Data.C9`.
pub(super) fn place(address: &str, wb: &Workbook, sheets: &HashMap<String, String>) -> Option<(usize, RangeRef)> {
    let [address] = address_list(address)[..] else { return None };
    let (sheet, cells) = area(address)?;
    Some((wb.sheet_index(sheets.get(&sheet?)?)?, cells))
}

fn table(e: &El, wb: &Workbook, sheets: &HashMap<String, String>) -> Option<(usize, PivotTable)> {
    let list = e.children("table:source-cell-range").next()?;
    // A list filtered on its own, before the table.
    if list.children("table:filter").next().is_some() {
        return None;
    }
    let (from, source) = place(list.attr("table:cell-range-address")?, wb, sheets)?;
    let (si, shown) = place(e.attr("table:target-range-address")?, wb, sheets)?;
    let headers: Vec<Value> = {
        let sheet = wb.sheet(from)?;
        (source.start.col..=source.end.col).map(|c| sheet.value(CellRef::new(source.start.row, c)).scalar()).collect()
    };
    // The name of a column, if the list has it. A header that is no text is trusted.
    let known = |name: &str| {
        let found = headers.iter().any(|h| match h {
            Value::Text(t) => t.trim().eq_ignore_ascii_case(name.trim()),
            Value::Empty => false,
            _ => true,
        });
        found.then(|| name.to_string())
    };

    let mut pt = PivotTable {
        name: e.attr("table:name").filter(|n| !n.trim().is_empty())?.to_string(),
        source: source_text(&wb.sheet(from)?.name, source),
        // How it looks is in its cells.
        style: String::new(),
        ..PivotTable::default()
    };
    let totals = e.attr("table:grand-total").unwrap_or("both");
    pt.grand_totals_rows = matches!(totals, "both" | "column");
    pt.grand_totals_cols = matches!(totals, "both" | "row");

    let mut hidden = vec![];
    let mut values_at = None;
    let mut layouts = vec![];
    for f in e.children("table:data-pilot-field").take(MAX_FIELDS) {
        let role = f.attr("table:orientation").unwrap_or("hidden");
        if f.attr("table:is-data-layout-field") == Some("true") {
            match role {
                "row" => values_at = Some((true, pt.rows.len())),
                "column" => values_at = Some((false, pt.columns.len())),
                _ => {}
            }
            continue;
        }
        if role == "hidden" {
            continue;
        }
        let (column, group) = grouped(f)?;
        let name = known(column)?;
        // The items of a column of dates have names written as LibreOffice does, not as here.
        let dated = role != "data" && group == PivotDateGroup::None && dates(wb, from, source, column);
        match role {
            "data" => pt.values.push(value(f, name)?),
            "page" if dated && page(f).is_some() => return None,
            "page" => pt.filters.push(PivotFilter { selected: page(f), source_col: name, ..PivotFilter::default() }),
            "row" | "column" => {
                let (mut field, layout, shown) = axis(f, name, group)?;
                if dated {
                    if shown.is_some() || !field.collapsed_items.is_empty() {
                        return None;
                    }
                    field.item_captions.clear();
                    if !std::mem::take(&mut field.item_order).is_empty() {
                        field.sort = PivotSort::Asc;
                    }
                }
                if let Some(selected) = shown {
                    hidden.push(PivotFilter { source_col: field.source_col.clone(), selected: Some(selected), ..PivotFilter::default() });
                }
                if field.caption.is_none() {
                    // A field of dates grouped has a name of its own.
                    field.caption = f.attr("table:source-field-name").filter(|n| *n != column).map(str::to_string);
                }
                if role == "row" {
                    layouts.push(layout);
                    pt.rows.push(field);
                } else {
                    pt.columns.push(field);
                }
            }
            _ => return None,
        }
    }
    if pt.values.is_empty() && pt.rows.is_empty() && pt.columns.is_empty() {
        return None;
    }
    let pages = pt.filters.len() as u32;
    pt.filters.extend(hidden);
    // The first field of the rows says how they are laid out: the last has nothing under it.
    let (layout, top) = layouts.first().copied().unwrap_or((PivotLayout::Tabular, false));
    (pt.layout, pt.subtotals_top) = (layout, top);
    let outer = layouts.len().saturating_sub(1);
    if layouts.iter().take(outer).any(|l| *l != (layout, top)) {
        return None;
    }
    pt.subtotals = pt.rows.iter().chain(&pt.columns).any(|f| f.subtotal == Some(true));
    if pt.values.len() > 1 {
        match values_at {
            Some((true, at)) => {
                pt.values_on_rows = true;
                pt.values_position = Some(at).filter(|at| *at < pt.rows.len());
            }
            // Of the columns, they are always the last.
            Some((false, at)) if at < pt.columns.len() => return None,
            _ => {}
        }
    }

    // Over the table there may be a button, and the fields that filter it with a blank row.
    let button = e.attr("table:show-filter-button") != Some("false");
    let start = CellRef::new(shown.start.row + u32::from(button), shown.start.col);
    let over = if pages > 0 || button { pages + 1 } else { 0 };
    pt.anchor = CellRef::new(start.row + over, start.col);
    if pt.anchor.row > shown.end.row {
        return None;
    }
    pt.last_range = Some(RangeRef::new(start, shown.end));
    // What the report calls its totals.
    if pt.grand_totals_cols && !pt.rows.is_empty() {
        let name = wb.sheet(si)?.value(CellRef::new(shown.end.row, start.col)).scalar();
        pt.grand_total_caption = if let Value::Text(t) = name { Some(t.to_string()) } else { None };
    }
    Some((si, pt))
}

/// Whether the column of a list has numbers shown as dates.
fn dates(wb: &Workbook, sheet: usize, list: RangeRef, name: &str) -> bool {
    let Some(sheet) = wb.sheet(sheet) else { return false };
    let is = |c: &u32| matches!(sheet.value(CellRef::new(list.start.row, *c)).scalar(), Value::Text(t) if t.trim().eq_ignore_ascii_case(name.trim()));
    let Some(col) = (list.start.col..=list.end.col).find(is) else { return false };
    let column = RangeRef::new(CellRef::new(list.start.row + 1, col), CellRef::new(list.end.row.max(list.start.row + 1), col));
    let mut numbers = sheet.cells.iter_range(column).filter(|(_, c)| c.value.is_number()).take(1000);
    numbers.any(|(_, c)| is_date(wb.styles.get(c.style).num_fmt.as_str()))
}

/// Whether a format code shows a date, leaving out its colours, locales and quoted text.
fn is_date(code: &str) -> bool {
    let (mut quoted, mut bracket) = (false, false);
    code.chars().any(|c| {
        match c {
            '"' => quoted = !quoted,
            '[' if !quoted => bracket = true,
            ']' if !quoted => bracket = false,
            _ => return !quoted && !bracket && matches!(c, 'd' | 'D' | 'y' | 'Y'),
        }
        false
    })
}

/// A list as the source of a PivotTable. One down to the last row is whole columns.
fn source_text(sheet: &str, r: RangeRef) -> String {
    let col = gridcraft_core::col_to_letters;
    let sheet = quote_sheet(sheet);
    if r.start.row == 0 && r.end.row >= MAX_ROWS - 1 {
        return format!("{sheet}!${}:${}", col(r.start.col), col(r.end.col));
    }
    format!("{sheet}!${}${}:${}${}", col(r.start.col), r.start.row + 1, col(r.end.col), r.end.row + 1)
}

/// The column a field is of, and the dates it groups. `None` if it groups anything else.
fn grouped(f: &El) -> Option<(&str, PivotDateGroup)> {
    let name = f.attr("table:source-field-name")?;
    let Some(g) = f.children("table:data-pilot-groups").next() else { return Some((name, PivotDateGroup::None)) };
    let auto = |a| g.attr(a).is_none_or(|v| v == "auto");
    if g.children("table:data-pilot-group").next().is_some() || !auto("table:start") || !auto("table:end") {
        return None;
    }
    let group = match g.attr("table:grouped-by")? {
        "years" => PivotDateGroup::Years,
        "quarters" => PivotDateGroup::Quarters,
        "months" => PivotDateGroup::Months,
        "days" if g.attr("table:step").is_none_or(|s| matches!(s, "0" | "1")) => PivotDateGroup::Days,
        _ => return None,
    };
    Some((g.attr("table:source-field-name").unwrap_or(name), group))
}

fn value(f: &El, source_col: String) -> Option<PivotValue> {
    let (func, called) = match f.attr("table:function").unwrap_or("auto") {
        "auto" | "sum" => (PivotFunc::Sum, "Sum"),
        "count" => (PivotFunc::Count, "Count"),
        "countnums" => (PivotFunc::CountNumbers, "Count"),
        "average" => (PivotFunc::Average, "Average"),
        "max" => (PivotFunc::Max, "Max"),
        "min" => (PivotFunc::Min, "Min"),
        "product" => (PivotFunc::Product, "Product"),
        "stdev" => (PivotFunc::StdDev, "StDev"),
        "stdevp" => (PivotFunc::StdDevP, "StDevP"),
        "var" => (PivotFunc::Var, "Var"),
        "varp" => (PivotFunc::VarP, "VarP"),
        _ => return None,
    };
    let show_as = match f.children("table:data-pilot-field-reference").next().and_then(|r| r.attr("table:type")) {
        None | Some("none") => PivotShowAs::Normal,
        Some("total-percentage") => PivotShowAs::PercentOfGrandTotal,
        Some("column-percentage") => PivotShowAs::PercentOfColumnTotal,
        Some("row-percentage") => PivotShowAs::PercentOfRowTotal,
        Some(_) => return None,
    };
    let name = display_name(f).map_or_else(|| format!("{called} - {source_col}"), str::to_string);
    Some(PivotValue { name, source_col, func, show_as, number_format: None })
}

fn display_name(e: &El) -> Option<&str> {
    ["loext:display-name", "table:display-name", "tableooo:display-name"].iter().find_map(|a| e.attr(a)).filter(|n| !n.is_empty())
}

/// An item as the reports name it.
fn label(m: &El) -> String {
    match m.attr("table:name").unwrap_or_default() {
        "" => "(blank)".into(),
        name => name.to_string(),
    }
}

fn members<'a>(f: &'a El) -> impl Iterator<Item = &'a El> {
    let level = f.children("table:data-pilot-level");
    level.flat_map(|l| l.children("table:data-pilot-members")).flat_map(|m| m.children("table:data-pilot-member"))
}

/// The items a field lets through, if it hides any.
fn let_through(f: &El) -> Option<Vec<String>> {
    let shown = |m: &&El| m.attr("table:display") != Some("false");
    members(f).any(|m| !shown(&m)).then(|| members(f).filter(shown).map(label).collect())
}

fn page(f: &El) -> Option<Vec<String>> {
    match f.attr("table:selected-page") {
        Some(page) if f.attr("loext:ignore-selected-page") != Some("true") => Some(vec![page.to_string()]),
        _ => let_through(f),
    }
}

type Axis = (PivotField, (PivotLayout, bool), Option<Vec<String>>);

/// A field of the rows or the columns, how it is laid out and the items it shows if not all.
fn axis(f: &El, source_col: String, date_group: PivotDateGroup) -> Option<Axis> {
    let mut field = PivotField { source_col, date_group, sort: PivotSort::None, ..PivotField::default() };
    field.caption = display_name(f).map(str::to_string);
    let Some(level) = f.children("table:data-pilot-level").next() else {
        field.sort = PivotSort::Asc;
        field.subtotal = Some(false);
        return Some((field, (PivotLayout::Tabular, false), None));
    };
    let mut subtotals = level.children("table:data-pilot-subtotals").flat_map(|s| s.children("table:data-pilot-subtotal"));
    field.subtotal = Some(match (subtotals.next().and_then(|s| s.attr("table:function")), subtotals.next()) {
        (None | Some("none"), None) => false,
        (Some("auto"), None) => true,
        _ => return None,
    });
    field.repeat_labels = level.attr("calcext:repeat-item-labels").or(level.attr("loext:repeat-item-labels")) == Some("true");
    field.collapsed_items = members(f).filter(|m| m.attr("table:show-details") == Some("false")).map(label).collect();
    field.item_captions = members(f).filter_map(|m| Some((label(m), display_name(m)?.to_string()))).collect();
    let sort = level.children("table:data-pilot-sort-info").next();
    let direction = if sort.and_then(|s| s.attr("table:order")) == Some("descending") { PivotSort::Desc } else { PivotSort::Asc };
    match sort.and_then(|s| s.attr("table:sort-mode")) {
        Some("manual") if date_group == PivotDateGroup::None => field.item_order = members(f).map(label).collect(),
        Some("manual" | "none") => {}
        Some("data") => {
            field.sort = direction;
            field.sort_by = sort.and_then(|s| s.attr("table:data-field")).map(str::to_string);
        }
        _ => field.sort = direction,
    }
    let layout = match level.children("table:data-pilot-layout-info").next().and_then(|l| l.attr("table:layout-mode")) {
        Some("outline-subtotals-top") => (PivotLayout::Outline, true),
        Some("outline-subtotals-bottom") => (PivotLayout::Outline, false),
        Some("compact-layout") => (PivotLayout::Compact, true),
        _ => (PivotLayout::Tabular, false),
    };
    Some((field, layout, let_through(f)))
}
