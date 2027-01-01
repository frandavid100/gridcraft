//! What stands beside a sheet's cells and is no formatting: how it is shown (`settings.xml`), its
//! protection, its filter and where its links lead.

use std::collections::HashMap;

use craft_xml::El;
use gridcraft_core::{CellRef, MAX_COLS, MAX_ROWS, RangeRef};
use gridcraft_model::{
    AutoFilter, FilterCriterion, Hyperlink, PasswordHash, Sheet, SheetProtection, Table, TableColumn, TotalsFn, Visibility, Workbook,
};

use super::area;
use super::content::Link;
use super::formula::sheet_part;
use crate::{LeftOut, ReadReport};

fn get<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

/// The `config:config-item`s of a set or map entry.
struct Items<'a>(HashMap<&'a str, String>);

impl<'a> Items<'a> {
    fn of(e: &'a El) -> Items<'a> {
        Items(e.children("config:config-item").filter_map(|i| Some((i.attr("config:name")?, i.text().into_owned()))).collect())
    }

    fn text(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    fn number(&self, name: &str) -> Option<u32> {
        self.text(name)?.trim().parse().ok()
    }

    fn flag(&self, name: &str) -> Option<bool> {
        self.text(name)?.trim().parse().ok()
    }
}

/// How the document was last shown: the active sheet, and each sheet's frozen panes, cell, zoom
/// and grid. `sheets` has the name the sheets got, by the file's.
pub(super) fn settings(root: &El, wb: &mut Workbook, sheets: &HashMap<String, String>) {
    let named = |e: &&El, name: &str| e.attr("config:name") == Some(name);
    let sets = || root.elements().filter(|e| e.name == "office:settings").flat_map(|e| e.children("config:config-item-set"));
    // What the document says for all its sheets stands for one that was never on screen.
    let common = sets().find(|e| named(e, "ooo:configuration-settings")).map(Items::of);
    if let Some(all) = &common {
        for si in 0..wb.sheets.len() {
            let Some(sheet) = wb.sheet_mut(si) else { continue };
            sheet.show_gridlines = all.flag("ShowGrid").unwrap_or(true);
            sheet.show_headings = all.flag("HasColumnRowHeaders").unwrap_or(true);
            sheet.show_zeros = all.flag("ShowZeroValues").unwrap_or(true);
            sheet.show_outline_symbols = all.flag("IsOutlineSymbolsSet").unwrap_or(true);
        }
    }
    let Some(view) = sets()
        .filter(|e| named(e, "ooo:view-settings"))
        .flat_map(|e| e.children("config:config-item-map-indexed"))
        .find(|e| named(e, "Views"))
        .and_then(|e| e.child("config:config-item-map-entry"))
    else {
        return;
    };
    let all = Items::of(view);
    let entries =
        view.children("config:config-item-map-named").filter(|e| named(e, "Tables")).flat_map(|e| e.children("config:config-item-map-entry"));
    for e in entries {
        let Some(si) = e.attr("config:name").and_then(|n| sheets.get(n)).and_then(|n| wb.sheet_index(n)) else { continue };
        let Some(sheet) = wb.sheet_mut(si) else { continue };
        let own = Items::of(e);
        // Hidden for all the document or for this sheet.
        sheet.show_gridlines = [&own, &all].iter().all(|i| i.flag("ShowGrid") != Some(false));
        sheet.show_headings = all.flag("HasColumnRowHeaders").unwrap_or(true);
        sheet.show_zeros = all.flag("ShowZeroValues").unwrap_or(true);
        sheet.show_outline_symbols = all.flag("IsOutlineSymbolsSet").unwrap_or(true);
        // Zoom types other than a percentage fit the window or the page.
        let zoom = |i: &Items<'_>| i.number("ZoomValue").filter(|_| i.number("ZoomType").unwrap_or(0) == 0);
        if let Some(z) = zoom(&own).or_else(|| zoom(&all)) {
            sheet.zoom = z.clamp(10, 400) as u16;
        }
        let col = |name: &str| own.number(name).unwrap_or(0).min(MAX_COLS - 1);
        let row = |name: &str| own.number(name).unwrap_or(0).min(MAX_ROWS - 1);
        sheet.view_active = CellRef::new(row("CursorPositionY"), col("CursorPositionX"));
        // Split mode 2 is a frozen one, in rows and columns.
        let frozen = |mode: &str| own.number(mode) == Some(2);
        let cols = if frozen("HorizontalSplitMode") { col("HorizontalSplitPosition") } else { 0 };
        let rows = if frozen("VerticalSplitMode") { row("VerticalSplitPosition") } else { 0 };
        if (rows, cols) != (0, 0) {
            sheet.freeze = Some((rows, cols));
        }
        // What scrolls is right of and below the frozen panes. Without a split the lower half is
        // the only one; of a split that is not frozen, which is not shown, the first pane counts.
        let mode = |name: &str| own.number(name).unwrap_or(0);
        sheet.view_top_left = CellRef::new(
            row(if mode("VerticalSplitMode") == 1 { "PositionTop" } else { "PositionBottom" }).max(rows),
            col(if mode("HorizontalSplitMode") == 2 { "PositionRight" } else { "PositionLeft" }).max(cols),
        );
    }
    let active = all.text("ActiveTable").and_then(|n| sheets.get(n)).and_then(|n| wb.sheet_index(n));
    if let Some(si) = active.filter(|si| wb.sheet(*si).is_some_and(|s| s.visibility == Visibility::Visible)) {
        wb.set_active_sheet(si);
    }
}

/// The password an element is protected with. Excel's own hash can be told from its digest, and
/// ODF's digest is one the model checks; what else a file may hold can't be checked.
fn password(attrs: &[(String, String)], report: &mut ReadReport) -> Option<PasswordHash> {
    let key = get(attrs, "table:protection-key").filter(|k| !k.is_empty())?;
    let digest = |name: &str| get(attrs, name).unwrap_or_default().rsplit(['#', '/']).next().unwrap_or_default().to_ascii_lowercase();
    let first = digest("table:protection-key-digest-algorithm");
    let second = [digest("loext:protection-key-digest-algorithm-2"), digest("table:protection-key-digest-algorithm-2")];
    let found = match first.as_str() {
        "sha256" => Some(PasswordHash::Sha256Digest(key.into())),
        "legacy-hash-excel" if second.iter().any(|d| d == "sha1") => PasswordHash::legacy_of_sha1(key),
        _ => None,
    };
    if found.is_none() {
        report.leave(LeftOut::Passwords, 1);
    }
    found
}

/// The protection a table element states, with what stays allowed in `table-protection`.
pub(super) fn protection(attrs: &[(String, String)], parts: &[El], report: &mut ReadReport) -> Option<SheetProtection> {
    if get(attrs, "table:protected") != Some("true") {
        return None;
    }
    let password = password(attrs, report);
    let options = parts.iter().find(|e| matches!(e.name.as_str(), "loext:table-protection" | "table:table-protection"));
    let allowed = |name: &str| options.is_some_and(|o| ["loext", "table"].iter().any(|ns| o.attr(&format!("{ns}:{name}")) == Some("true")));
    Some(SheetProtection {
        password,
        select_locked: options.is_none() || allowed("select-protected-cells"),
        select_unlocked: options.is_none() || allowed("select-unprotected-cells"),
        insert_columns: allowed("insert-columns"),
        insert_rows: allowed("insert-rows"),
        delete_columns: allowed("delete-columns"),
        delete_rows: allowed("delete-rows"),
        autofilter: allowed("use-autofilter"),
        ..SheetProtection::default()
    })
}

/// The protection of the workbook's structure, from the attributes of `office:spreadsheet`.
pub(super) fn structure(attrs: &[(String, String)], wb: &mut Workbook, report: &mut ReadReport) {
    if get(attrs, "table:structure-protected") == Some("true") {
        wb.protected_structure = true;
        wb.structure_password = password(attrs, report);
    }
}

/// The database ranges with filter buttons: a sheet's filter, and its tables where one has a name
/// and a header a table can have. `named` tells the names that formulas use, which mean the range
/// with its header row and so can't be a table's.
pub(super) fn filters(parts: &[El], wb: &mut Workbook, sheets: &HashMap<String, String>, named: impl Fn(&str) -> bool, report: &mut ReadReport) {
    let ranges = parts.iter().filter(|e| e.name == "table:database-ranges").flat_map(|e| e.children("table:database-range"));
    for r in ranges.filter(|r| r.attr("table:display-filter-buttons") == Some("true")) {
        let Some((Some(sheet), range)) = r.attr("table:target-range-address").and_then(area) else { continue };
        let Some(si) = sheets.get(&sheet).and_then(|n| wb.sheet_index(n)) else { continue };
        let name = &super::formula::name(r.attr("table:name").unwrap_or_default());
        let criteria = r.child("table:filter").map(|f| criteria(f, report)).unwrap_or_default();
        let table = (!name.starts_with("__Anonymous_Sheet_DB__") && !named(name)).then(|| table(wb, si, name, range, &criteria)).flatten();
        let Some(sheet) = wb.sheet_mut(si) else { continue };
        let taken = |r: &RangeRef| r.intersects(&range);
        if sheet.tables.iter().any(|t| taken(&t.range)) || sheet.autofilter.as_ref().is_some_and(|a| taken(&a.range)) {
            continue;
        }
        if let Some(t) = table {
            sheet.tables.push(t);
        } else if sheet.autofilter.is_none() {
            sheet.autofilter = Some(AutoFilter { range, criteria });
        } else {
            report.leave(LeftOut::Filters, 1);
        }
    }
}

/// The table a database range stands for, when its first row has a different text in each column.
fn table(wb: &Workbook, si: usize, name: &str, range: RangeRef, filter: &[(u32, FilterCriterion)]) -> Option<Table> {
    let sheet = wb.sheet(si)?;
    let used = wb.names.iter().any(|n| n.name.eq_ignore_ascii_case(name));
    if used || wb.table(name).is_some() || range.start.row >= range.end.row || range.end.col - range.start.col > 1000 || !is_table_name(name) {
        return None;
    }
    let mut columns: Vec<TableColumn> = vec![];
    let mut seen = std::collections::HashSet::new();
    for c in range.start.col..=range.end.col {
        let cell = sheet.cell(CellRef::new(range.start.row, c))?;
        let gridcraft_core::Value::Text(text) = &cell.value else { return None };
        if text.trim().is_empty() || text.chars().count() > 255 || cell.formula.is_some() || !seen.insert(text.to_lowercase()) {
            return None;
        }
        columns.push(TableColumn {
            name: text.to_string(),
            totals: TotalsFn::None,
            totals_label: None,
            formula: None,
            unique_name: None,
            query_field_id: None,
            xml: None,
        });
    }
    let merged = sheet.merges.iter().any(|m| m.intersects(&range));
    let id = wb.sheets.iter().flat_map(|s| &s.tables).map(|t| t.id).max().unwrap_or(0) + 1;
    (!merged).then(|| Table {
        id,
        name: name.to_string(),
        range,
        header_row: true,
        totals_row: false,
        columns,
        // The cells have the look of the table.
        style: String::new(),
        banded_rows: false,
        banded_cols: false,
        first_col: false,
        last_col: false,
        filter_button: true,
        filter: filter.to_vec(),
        table_type: None,
        connection_id: None,
        query_table: None,
    })
}

fn is_table_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && name.chars().count() <= 255
        && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'))
        && CellRef::parse(name).is_none()
}

/// The criteria of a `table:filter`, by column. Those that join columns with "or", and the ones
/// Excel has no filter for, are left out: the rows they hide stay hidden.
fn criteria(filter: &El, report: &mut ReadReport) -> Vec<(u32, FilterCriterion)> {
    let mut out: Vec<(u32, FilterCriterion)> = vec![];
    let mut left = 0u32;
    // A filter of one condition has it with nothing around; otherwise the conditions of each
    // column, or several columns' conditions, stand in "and" and "or".
    let mut groups: Vec<(bool, Vec<&El>)> = vec![];
    fn walk<'a>(e: &'a El, and: bool, groups: &mut Vec<(bool, Vec<&'a El>)>) {
        let own: Vec<&El> = e.children("table:filter-condition").collect();
        if !own.is_empty() {
            groups.push((and, own));
        }
        for g in e.elements() {
            match g.name.as_str() {
                "table:filter-and" => walk(g, true, groups),
                "table:filter-or" => walk(g, false, groups),
                _ => {}
            }
        }
    }
    walk(filter, true, &mut groups);
    for (and, conditions) in groups {
        let mut columns: Vec<(u32, Vec<&El>)> = vec![];
        for c in conditions {
            let Some(n) = c.attr_u32("table:field-number") else { continue };
            match columns.iter_mut().find(|(col, _)| *col == n) {
                Some((_, list)) => list.push(c),
                None => columns.push((n, vec![c])),
            }
        }
        if !and && columns.len() > 1 {
            left += 1;
            continue;
        }
        for (col, conditions) in columns {
            match criterion(&conditions, and).filter(|_| !out.iter().any(|(c, _)| *c == col)) {
                Some(c) => out.push((col, c)),
                None => left += 1,
            }
        }
    }
    out.sort_by_key(|(c, _)| *c);
    report.leave(LeftOut::Filters, left);
    out
}

fn criterion(conditions: &[&El], and: bool) -> Option<FilterCriterion> {
    let value = |c: &El| c.attr("table:value").unwrap_or_default().to_string();
    let op = |c: &El| c.attr("table:operator").unwrap_or("=").to_ascii_lowercase();
    let equal = |c: &&El| matches!(op(c).as_str(), "=" | "empty");
    let colored = conditions.iter().any(|c| matches!(c.attr("table:data-type"), Some("background-color" | "text-color")));
    if colored {
        let [c] = conditions else { return None };
        let color = gridcraft_model::Color::Rgb(craft_odf::units::rgb(c.attr("table:value")?)?);
        let fill = c.attr("table:data-type") == Some("background-color");
        return Some(if fill { FilterCriterion::FillColor(color) } else { FilterCriterion::FontColor(color) });
    }
    if conditions.iter().all(equal) && (conditions.len() == 1 || !and) {
        let mut values = vec![];
        let mut blanks = false;
        for c in conditions {
            let items: Vec<String> = c.children("table:filter-set-item").filter_map(|i| i.attr("table:value")).map(str::to_string).collect();
            for v in if items.is_empty() { vec![value(c)] } else { items } {
                if v.is_empty() || op(c) == "empty" { blanks = true } else { values.push(v) }
            }
        }
        return Some(FilterCriterion::Values { values, blanks, identities: vec![] });
    }
    if let [c] = conditions {
        let (bottom, percent) = match op(c).as_str() {
            "top values" => (false, false),
            "bottom values" => (true, false),
            "top percent" => (false, true),
            "bottom percent" => (true, true),
            _ => return Some(FilterCriterion::Custom { a: comparison(c)?, b: None, and: true }),
        };
        return Some(FilterCriterion::Top10 { bottom, percent, count: value(c).parse::<f64>().ok()?.clamp(1.0, 1e9) as u32 });
    }
    let [a, b] = conditions else { return None };
    Some(FilterCriterion::Custom { a: comparison(a)?, b: Some(comparison(b)?), and })
}

/// A condition as Excel's operator and value: texts within a text are patterns there.
fn comparison(c: &El) -> Option<(String, String)> {
    let value = c.attr("table:value").unwrap_or_default();
    let literal = || value.replace('~', "~~").replace('*', "~*").replace('?', "~?");
    let (op, value) = match c.attr("table:operator").unwrap_or("=").to_ascii_lowercase().as_str() {
        op @ ("=" | "<" | ">" | "<=" | ">=") => (op.to_string(), value.to_string()),
        "!=" => ("<>".into(), value.to_string()),
        "empty" => ("=".into(), String::new()),
        "!empty" => ("<>".into(), String::new()),
        "contains" => ("=".into(), format!("*{}*", literal())),
        "!contains" => ("<>".into(), format!("*{}*", literal())),
        "begins" | "begins-with" => ("=".into(), format!("{}*", literal())),
        "!begins" | "does-not-begin-with" => ("<>".into(), format!("{}*", literal())),
        "ends" | "ends-with" => ("=".into(), format!("*{}", literal())),
        "!ends" | "does-not-end-with" => ("<>".into(), format!("*{}", literal())),
        _ => return None,
    };
    Some((op, value))
}

/// Puts a sheet's links on their cells.
pub(super) fn links(links: Vec<Link>, sheets: &HashMap<String, String>, sheet: &mut Sheet) {
    for l in links {
        let Some((target, external)) = target(&l.href, sheets) else { continue };
        for at in l.range.iter() {
            sheet.hyperlinks.insert(at, Hyperlink { target: target.clone(), tooltip: l.title.clone(), external, auto_pasted: false });
        }
    }
}

/// Where a link leads, as the model has it, and whether out of the workbook.
pub(super) fn target(href: &str, sheets: &HashMap<String, String>) -> Option<(String, bool)> {
    let href = href.trim();
    let Some(place) = href.strip_prefix('#') else {
        // The document is a folder to its own links.
        let href = href.strip_prefix("../").unwrap_or(href);
        return (!href.is_empty()).then(|| (href.to_string(), true));
    };
    let decoded = percent_decoded(place);
    let place = decoded.trim_start_matches('$');
    let quoted = |name: &str| gridcraft_core::addr::quote_sheet(name);
    // A place is a cell or range of a sheet, a sheet, or a name. A sheet's name may have dots, and
    // stands here without quotes all the same.
    let mut dotted = place.match_indices('.').map(|(i, _)| i).filter_map(|i| Some((place.get(..i)?, place.get(i..)?)));
    if let Some((sheet, cells)) = dotted.rfind(|(s, _)| sheets.contains_key(*s))
        && let (Some(name), Some((_, range))) = (sheets.get(sheet), area(cells))
    {
        return Some((format!("{}!{}", quoted(name), range.a1()), false));
    }
    if let Some((Some(sheet), _)) = sheet_part(place)
        && let Some((_, range)) = area(place)
    {
        let name = sheets.get(&sheet).cloned().unwrap_or(sheet);
        return Some((format!("{}!{}", quoted(&name), range.a1()), false));
    }
    if let Some(name) = sheets.get(place.trim_matches('\'')) {
        return Some((format!("{}!A1", quoted(name)), false));
    }
    (!place.is_empty()).then(|| (place.to_string(), false))
}

fn percent_decoded(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let mut rest = s.as_bytes();
    while let Some((&b, tail)) = rest.split_first() {
        let hex = |b: Option<&u8>| b.and_then(|b| char::from(*b).to_digit(16));
        if b == b'%'
            && let (Some(h), Some(l)) = (hex(tail.first()), hex(tail.get(1)))
        {
            out.push((h * 16 + l) as u8);
            rest = tail.get(2..).unwrap_or_default();
        } else {
            out.push(b);
            rest = tail;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}
