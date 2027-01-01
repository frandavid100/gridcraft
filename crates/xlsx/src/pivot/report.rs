//! The value cells of a report as its file has them, for GETPIVOTDATA: a PivotTable that no longer
//! matches its source still answers with what it shows, as in Excel, until it is refreshed.

use gridcraft_core::{CellRef, DateSystem, Value, number_to_text};
use gridcraft_model::{PivotDataCell, PivotItemRef, PivotTable, Workbook};

use super::{El, HashMap, VALUES_FIELD, kept::same_report, serial_from_iso_ymd};
use crate::package::normalize;

/// Most value cells listed.
const MAX_CELLS: usize = 1_000_000;

/// A field of the cache: the name GETPIVOTDATA knows it by and its items.
pub(super) struct Field {
    pub(super) name: String,
    pub(super) items: Vec<(String, Value)>,
    /// The field whose items it puts in groups made by hand: an item says its group already.
    groups: Option<usize>,
}

/// A row or column of the report: its items, the value field and whether it shows data.
#[derive(Clone, Default)]
struct Line {
    items: Vec<PivotItemRef>,
    value: Option<usize>,
    blank: bool,
    /// It has the items of the first fields only.
    group: bool,
}

/// The value cells of the PivotTable `pt` of sheet `si` by the definition kept from its file.
/// `None` when it has none or it isn't the report's any more.
pub fn kept_report_cells(wb: &Workbook, si: usize, pt: &PivotTable) -> Option<Vec<PivotDataCell>> {
    let sheet = wb.sheet(si)?;
    let kept = sheet.preserved.as_deref()?.pivots.iter().find(|k| k.table.id == pt.id && same_report(k, pt))?;
    let (read, now) = (kept.table.last_range?, pt.last_range?);
    if (read.height(), read.width()) != (now.height(), now.width()) {
        return None;
    }
    let cache = normalize(&kept.cache);
    let cache = wb.preserved.as_deref()?.parts.iter().find(|p| normalize(&p.name) == cache)?;
    let fields = fields(&crate::xml::parse(&cache.data).ok()?, wb.date_system);
    let x = crate::xml::parse(&kept.part.data).ok()?;

    let at = x.child("location")?;
    let above = kept.table.anchor.row.checked_sub(read.start.row)?;
    let top = above.checked_add(at.attr_u32("firstDataRow")?)?;
    let left = at.attr_u32("firstDataCol")?;
    let rows = lines(&x, "rowFields", "rowItems", &fields)?;
    let cols = lines(&x, "colFields", "colItems", &fields)?;
    if u64::from(top) + rows.len() as u64 != u64::from(read.height()) || u64::from(left) + cols.len() as u64 != u64::from(read.width()) {
        return None;
    }
    let values: Vec<(String, String)> = x
        .child("dataFields")?
        .kids("dataField")
        .map(|d| {
            let field = d.attr_u32("fld").and_then(|i| fields.get(i as usize)).map(|f| f.name.clone()).unwrap_or_default();
            (d.attr("name").unwrap_or("").to_string(), field)
        })
        .collect();

    // A group without a subtotal has no values on its line. Any other blank cell, of items that no
    // record has together, is a value of the report, as in Excel.
    let filled = |row: u32, col: u32| !matches!(sheet.value(CellRef::new(now.start.row + row, now.start.col + col)), Value::Empty);
    let (height, width) = (rows.len() as u32, cols.len() as u32);
    let rows: Vec<_> = (top..).zip(rows).filter(|(row, l)| !l.blank && (!l.group || (left..left + width).any(|col| filled(*row, col)))).collect();
    let cols: Vec<_> = (left..).zip(cols).filter(|(col, l)| !l.blank && (!l.group || (top..top + height).any(|row| filled(row, *col)))).collect();

    let mut out = vec![];
    for (row, r) in &rows {
        for (col, c) in &cols {
            let (data_field, source_col) = values.get(r.value.or(c.value).unwrap_or(0))?.clone();
            if out.len() >= MAX_CELLS {
                return None;
            }
            out.push(PivotDataCell { data_field, source_col, items: r.items.iter().chain(&c.items).cloned().collect(), row: *row, col: *col });
        }
    }
    Some(out)
}

/// Whether the file says that the cache kept for `pt` has to be refreshed on open.
pub fn kept_cache_is_stale(wb: &Workbook, si: usize, pt: &PivotTable) -> bool {
    let cache = || {
        let kept = wb.sheet(si)?.preserved.as_deref()?.pivots.iter().find(|k| k.table.id == pt.id)?;
        let cache = normalize(&kept.cache);
        let part = wb.preserved.as_deref()?.parts.iter().find(|p| normalize(&p.name) == cache)?;
        Some(crate::xml::parse(&part.data).ok()?.flag("refreshOnLoad", false))
    };
    cache().unwrap_or(false)
}

pub(super) fn fields(cache: &El, dates: DateSystem) -> Vec<Field> {
    let all: Vec<&El> = cache.child("cacheFields").map(|f| f.kids("cacheField").collect()).unwrap_or_default();
    let name = |f: &El| f.attr("name").unwrap_or("").to_string();
    all.iter()
        .map(|f| {
            let group = f.child("fieldGroup").and_then(|g| Some((g, g.child("groupItems")?)));
            let Some((group, list)) = group else {
                let items = f.child("sharedItems").map(|s| s.children.iter().map(|e| item(e, dates)).collect()).unwrap_or_default();
                return Field { name: name(f), items, groups: None };
            };
            // Months, quarters and days are known by their number, years by themselves.
            let by = group.child("rangePr").and_then(|r| r.attr("groupBy")).unwrap_or("range");
            let items = list.children.iter().enumerate().map(|(i, e)| {
                let (label, value) = item(e, dates);
                let value = match by {
                    "range" => value,
                    "years" => label.trim().parse().map_or(value, Value::Number),
                    _ => Value::Number(i as f64),
                };
                (label, value)
            });
            // The groups of a date field that has several are fields of their own.
            let base_index = group.attr_u32("base").map(|b| b as usize);
            let base = base_index.and_then(|b| all.get(b));
            let groups = base_index.filter(|_| group.child("discretePr").is_some());
            let own = f.flag("databaseField", true) || by == "range";
            Field { name: base.filter(|_| !own).map_or_else(|| name(f), |b| name(b)), items: items.collect(), groups }
        })
        .collect()
}

pub(super) fn item(e: &El, dates: DateSystem) -> (String, Value) {
    let v = e.attr("v").unwrap_or("");
    let number = |n: f64| (number_to_text(n), Value::Number(n));
    let text = || (v.to_string(), Value::text(v));
    match e.name.as_str() {
        "m" => ("(blank)".into(), Value::text("(blank)")),
        "n" => v.trim().parse().ok().filter(|n: &f64| n.is_finite()).map_or_else(text, number),
        "b" => {
            let on = matches!(v.trim(), "1" | "true");
            (if on { "TRUE" } else { "FALSE" }.into(), Value::Bool(on))
        }
        "d" => crate::sheet_read::parse_iso_datetime_with(v, |y, m, d| serial_from_iso_ymd(dates, y, m, d)).map_or_else(text, number),
        _ => text(),
    }
}

/// The rows or columns of the report, in order.
fn lines(x: &El, axis: &str, list: &str, fields: &[Field]) -> Option<Vec<Line>> {
    let axis: Vec<&str> = x.child(axis).map(|a| a.kids("field").filter_map(|f| f.attr("x")).collect()).unwrap_or_default();
    let Some(list) = x.child(list) else { return Some(vec![Line::default()]) };
    // What each place of `axis` can have: the index in the cache of each item of its field.
    let pivot: Vec<&El> = x.child("pivotFields").map(|p| p.kids("pivotField").collect()).unwrap_or_default();
    let mut shown: HashMap<usize, Vec<Option<usize>>> = HashMap::new();
    for f in axis.iter().filter_map(|f| f.parse::<usize>().ok()) {
        let items = pivot.get(f)?.child("items").map(|i| i.kids("item").map(|i| i.attr_u32("x").map(|x| x as usize)).collect());
        shown.insert(f, items.unwrap_or_default());
    }
    let values = axis.contains(&VALUES_FIELD) || axis.contains(&"-2");
    // The items of the line above, which the next one can repeat.
    let mut last: Vec<usize> = vec![];
    list.kids("i")
        .map(|i| {
            last.truncate(i.attr_u32("r").unwrap_or(0) as usize);
            last.extend(i.kids("x").map(|x| x.attr_u32("v").unwrap_or(0) as usize));
            let mut line = Line { value: values.then(|| i.attr_u32("i").unwrap_or(0) as usize), ..Line::default() };
            match i.attr("t") {
                Some("blank") => line.blank = true,
                Some("grand") => {}
                _ => {
                    line.group = last.len() < axis.len();
                    for (place, v) in axis.iter().zip(&last) {
                        let Ok(f) = place.parse::<usize>() else {
                            line.value = Some(*v);
                            continue;
                        };
                        let Some(field) = fields.get(f) else { continue };
                        if field.groups.is_some_and(|base| axis.iter().zip(&last).any(|(a, _)| a.parse() == Ok(base))) {
                            continue;
                        }
                        let (label, value) = field.items.get((*shown.get(&f)?.get(*v)?)?)?.clone();
                        line.items.push(PivotItemRef { field: field.name.clone(), label, value });
                    }
                }
            }
            Some(line)
        })
        .collect()
}
