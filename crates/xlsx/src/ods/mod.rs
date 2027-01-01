//! OpenDocument Spreadsheet import (ODF 1.3), on `craft-odf` for the package.
//!
//! [`content`] streams `content.xml` into model sheets, [`formula`] translates OpenFormula into the
//! model's formulas and [`links`] keeps the links to other documents. What a file holds and is not
//! read is named in the [`ReadReport`]'s warnings, so that saving the workbook in another format
//! loses nothing without saying so.

mod chart;
mod content;
mod control;
pub(crate) mod crypt;
mod drawing;
mod figure;
mod formula;
mod lines;
pub(crate) mod links;
mod page;
mod pivot;
mod rules;
mod sparkline;
mod style;
mod view;

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use std::sync::Arc;

use craft_xml::El;
use gridcraft_core::{CellRef, MAX_COLS, MAX_ROWS, RangeRef, Value};
use gridcraft_formula::{Expr, RefKind, Reference};
use gridcraft_model::{Cell, DefinedName, Formula, Workbook};

use self::content::{Pending, Table};
use self::formula::{Translator, Untranslated};
use crate::package::{MAX_ENTRIES, MAX_PART, MAX_TOTAL};
use crate::read::SheetNames;
use crate::{FunctionInfo, IoError, LeftOut, ReadReport};

const MIME: &[u8] = b"application/vnd.oasis.opendocument.spreadsheet";
/// A template (`.ots`), the same inside.
const TEMPLATE_MIME: &[u8] = b"application/vnd.oasis.opendocument.spreadsheet-template";

/// Reads only the small, exact mimetype entry, including when the ZIP uses compression.
/// Looking at a filename or at arbitrary bytes inside the archive is not sufficient.
pub(crate) fn has_mimetype(bytes: &[u8]) -> bool {
    let Ok(mut zip) = zip::ZipArchive::new(Cursor::new(bytes)) else { return false };
    if zip.len() > MAX_ENTRIES {
        return false;
    }
    let Ok(mut file) = zip.by_name("mimetype") else { return false };
    if file.size() > TEMPLATE_MIME.len() as u64 {
        return false;
    }
    let mut value = Vec::new();
    (&mut file).take(TEMPLATE_MIME.len() as u64 + 1).read_to_end(&mut value).is_ok() && (value == MIME || value == TEMPLATE_MIME)
}

/// Imports an OpenDocument spreadsheet, with the default [`FunctionInfo`].
pub fn read_ods(bytes: &[u8]) -> Result<(Workbook, ReadReport), IoError> {
    read_ods_with(bytes, FunctionInfo::default())
}

/// Imports an OpenDocument spreadsheet: typed values, formulas, displayed text, merged cells and
/// defined names. Always inspect the returned warnings, which name what was left out. Saving to
/// ODS is not supported.
pub fn read_ods_with(bytes: &[u8], functions: FunctionInfo) -> Result<(Workbook, ReadReport), IoError> {
    if !has_mimetype(bytes) {
        return Err(IoError::Format("missing or invalid ODS mimetype".into()));
    }
    let limits = craft_odf::Limits { max_entry: MAX_PART, max_total: MAX_TOTAL, ..craft_odf::Limits::DEFAULT };
    let mut package = craft_odf::Package::open(bytes, &limits).map_err(package_error)?;
    if package.is_encrypted() {
        return Err(IoError::Format("the file is encrypted, and needs its password".into()));
    }
    let xml = package.read("content.xml").map_err(package_error)?.ok_or_else(|| IoError::Format("content.xml is missing".into()))?;

    // `Workbook::new` starts with an empty Sheet1; the ODS tables are the only sheets.
    let mut wb = Workbook::new();
    wb.sheets.clear();
    let mut report = ReadReport::default();
    report.warn("Imported from an OpenDocument (.ods) spreadsheet. Save as .xlsx; ODS saving is not supported.");

    let styles = package.read("styles.xml").map_err(package_error)?.map(|s| content::part(&s)).transpose()?;
    let mut styles = style::Styles::new(styles.as_ref(), &mut wb);
    let body = content::read(&xml, &mut wb, &mut styles)?;
    drop(xml);
    view::structure(&body.attrs, &mut wb, &mut report);
    let (copies, tables): (Vec<Table>, Vec<Table>) = body.tables.into_iter().partition(|t| links::source_of(t).is_some());

    // The names the sheets get, before anything that refers to them is translated.
    let mut names = SheetNames::default();
    let mut sheet_names: HashMap<String, String> = HashMap::new();
    let mut pending: Vec<Rest> = vec![];
    let mut drawings = vec![];
    for (i, mut t) in tables.into_iter().enumerate() {
        let mut name = names.unique(t.name.trim_matches('\''), i);
        if wb.check_sheet_name(&name, None).is_err() {
            name = wb.next_sheet_name();
            names.insert(&name);
        }
        if name != t.name {
            report.warn("Some ODS sheet names were shortened or renamed to valid, unique XLSX sheet names.");
        }
        sheet_names.entry(t.name).or_insert_with(|| name.clone());
        report.leave(LeftOut::Values, t.unread_values);
        report.leave(LeftOut::Links, t.links_left);
        page::read(&t.attrs, &styles, &mut t.sheet, &mut report);
        t.sheet.protection = view::protection(&t.attrs, &t.parts, &mut report);
        content::finish(&mut wb, t.sheet, name);
        pending.push(Rest { formulas: t.formulas, parts: t.parts, links: t.links, validated: t.validated, conditional: t.conditional });
        drawings.push((t.drawings, t.forms));
    }

    let pivots = pivot::read(&body.parts, &mut wb, &sheet_names, &mut report);
    let mut tr = Translator { sheets: &sheet_names, is_function: functions.is_builtin, documents: vec![], document_sheets: vec![] };
    let mut legacy = Vec::with_capacity(pending.len());
    let mut defined = names_of(&body.parts, None, &mut tr, &mut report);
    for (si, t) in pending.into_iter().enumerate() {
        legacy.push((si, formulas_of(&mut wb, si, t.formulas, pivots, &mut tr, &mut report)));
        defined.extend(names_of(&t.parts, Some(si), &mut tr, &mut report));
        let Some(sheet) = wb.sheet_mut(si) else { continue };
        view::links(t.links, &sheet_names, sheet);
        rules::validations(&body.parts, t.validated, sheet, &mut tr, &mut report);
        sparkline::read(&t.parts, sheet, &mut tr, &mut report);
        rules::conditional(&t.parts, t.conditional, sheet, &styles, &mut tr, &mut report);
    }
    let used = names_used(&wb);
    defined.extend(database_names(&body.parts, &used, &defined, &sheet_names));
    wb.names_mut().extend(defined);
    view::filters(&body.parts, &mut wb, &sheet_names, |name| used.contains(&name.to_lowercase()), &mut report);
    if let Some(xml) = package.read("settings.xml").map_err(package_error)? {
        // How the document was last looked at is no reason to refuse it.
        if let Ok(root) = content::part(&xml) {
            view::settings(&root, &mut wb, &sheet_names);
        }
    }
    // A hidden sheet can't be the one on screen.
    let visible = |s: &Arc<gridcraft_model::Sheet>| s.visibility == gridcraft_model::Visibility::Visible;
    if !wb.sheets.get(wb.active_sheet()).is_some_and(visible)
        && let Some(first) = wb.sheets.iter().position(visible)
    {
        wb.set_active_sheet(first);
    }
    let Translator { documents, document_sheets, .. } = tr;
    links::add(&mut wb, &documents, &document_sheets, &copies);
    if !documents.is_empty() {
        report.warn("links to other documents were kept; they are not followed or refreshed");
    }
    // ODF calculates a cell formula as Excel did before dynamic arrays: a range where one value is
    // expected stands for the cell on the formula's own row or column.
    crate::array_formula::apply_legacy(&mut wb, legacy, functions, true);

    report.leave(LeftOut::Formats, body.formats_left);
    let mut drawn = drawing::Reader::new(&mut package, &styles, &sheet_names, &mut report);
    for (si, (drawings, forms)) in drawings.into_iter().enumerate() {
        drawn.sheet(&mut wb, si, drawings, &forms)?;
    }
    report.count_warnings();
    Ok((wb, report))
}

/// What of a sheet waits for the names of all.
struct Rest {
    formulas: Vec<Pending>,
    parts: Vec<El>,
    links: Vec<content::Link>,
    validated: rules::Areas,
    conditional: rules::Areas,
}

/// Puts a sheet's formulas in its cells; `pivots` is whether all PivotTables were read. Returns the cells whose formula is not an array formula.
fn formulas_of(wb: &mut Workbook, si: usize, formulas: Vec<Pending>, pivots: bool, tr: &mut Translator<'_>, report: &mut ReadReport) -> Vec<CellRef> {
    let mut plain = Vec::with_capacity(formulas.len());
    let Some(sheet) = wb.sheet_mut(si) else { return plain };
    for p in formulas {
        // A formula never calculated has an empty value, and its cell is not stored yet.
        let mut cell = sheet.cells.get(p.at).cloned().unwrap_or_default();
        match tr.formula(&p.text) {
            // The table it asks may be one that was not read.
            Ok(f) if !pivots && f.text.contains("GETPIVOTDATA(") => report.leave(LeftOut::PivotFormulas, 1),
            Ok(mut f) => {
                f.array = p.array.map(|size| content::array_range(p.at, size));
                match f.array {
                    // The other cells show what the formula gives them, and hold nothing.
                    Some(range) => {
                        let shown: Vec<_> =
                            sheet.cells.iter_range(range).filter(|(at, c)| *at != p.at && c.formula.is_none()).map(|(at, c)| (at, c.style)).collect();
                        for (at, style) in shown {
                            sheet.cells.set(at, Cell { style, ..Cell::default() });
                        }
                    }
                    None => plain.push(p.at),
                }
                cell.formula = Some(Arc::new(f));
            }
            Err(Untranslated::Syntax | Untranslated::OutsideGrid) => {
                report.leave(LeftOut::Formulas, 1);
                if cell.value.is_empty() {
                    cell.value = Value::text("[Unavailable ODS formula result]");
                }
            }
        }
        sheet.cells.set(p.at, cell);
    }
    plain
}

/// The names a `table:named-expressions` of the document, or of a sheet, defines.
fn names_of(parts: &[El], scope: Option<usize>, tr: &mut Translator<'_>, report: &mut ReadReport) -> Vec<DefinedName> {
    let mut out = vec![];
    for e in parts.iter().filter(|e| e.name == "table:named-expressions").flat_map(El::elements) {
        let text = match e.name.as_str() {
            "table:named-range" => e.attr("table:cell-range-address").map(range_formula),
            "table:named-expression" => e.attr("table:expression").map(str::to_string),
            _ => continue,
        };
        let (Some(name), Some(text)) = (e.attr("table:name"), text) else { continue };
        // What Excel keeps in such names stands elsewhere: print ranges, header rows, filters.
        if name.starts_with("_xlnm.") {
            continue;
        }
        match tr.formula(&text) {
            Ok(f) => {
                let base = e.attr("table:base-cell-address").and_then(base_cell).unwrap_or_default();
                out.push(DefinedName {
                    name: formula::name(name),
                    scope,
                    formula: rebase(f, base, CellRef::default()),
                    comment: String::new(),
                    hidden: e.attr("table:hidden") == Some("true") || e.attr("loext:hidden") == Some("true"),
                });
            }
            // It points nowhere already: the cells it was of are gone.
            Err(_) if text.to_ascii_lowercase().contains("#ref!") => {
                out.push(DefinedName {
                    name: formula::name(name),
                    scope,
                    formula: "#REF!".into(),
                    comment: String::new(),
                    hidden: e.attr("table:hidden") == Some("true") || e.attr("loext:hidden") == Some("true"),
                });
            }
            Err(_) => report.leave(LeftOut::Names, 1),
        }
    }
    out
}

/// A list of addresses (`$Sheet1.$A$1:$Sheet1.$B$2 $Sheet1.$D$1`) as OpenFormula.
fn range_formula(list: &str) -> String {
    let refs: Vec<String> = address_list(list).into_iter().map(|r| format!("[{r}]")).collect();
    refs.join("~")
}

/// The addresses of a list, which spaces separate; a quoted sheet name may hold spaces.
fn address_list(list: &str) -> Vec<&str> {
    let mut quoted = false;
    list.split(|c: char| {
        quoted ^= c == '\'';
        c == ' ' && !quoted
    })
    .filter(|s| !s.is_empty())
    .collect()
}

/// The sheet and cells of an address (`Sheet1.A1:Sheet1.B2`, `Sheet1.A1:.B2`), within the grid.
fn area(address: &str) -> Option<(Option<String>, RangeRef)> {
    let mut quoted = false;
    let colon = address.find(|c: char| {
        quoted ^= c == '\'';
        c == ':' && !quoted
    });
    let (first, last) = colon.map_or((address, address), |i| address.split_at(i));
    let last = last.strip_prefix(':').unwrap_or(last);
    let (sheet, a) = formula::sheet_part(first)?;
    let b = formula::sheet_part(last).map_or(last, |(_, b)| b);
    let (a, b) = (formula::Address::parse(a)?, formula::Address::parse(b)?);
    let at = |v: Option<(u32, bool)>, otherwise: u32| v.map_or(otherwise, |v| v.0);
    let first = CellRef::new(at(a.row, 0), at(a.col, 0));
    if first.row >= MAX_ROWS || first.col >= MAX_COLS {
        return None;
    }
    let mut last = CellRef::new(at(b.row, MAX_ROWS - 1).min(MAX_ROWS - 1), at(b.col, MAX_COLS - 1).min(MAX_COLS - 1));
    if first.col == 0 && last.col == formula::OLD_LAST_COL {
        last.col = MAX_COLS - 1;
    }
    Some((sheet, RangeRef::new(first, last)))
}

/// The cell of a `table:base-cell-address`.
fn base_cell(address: &str) -> Option<CellRef> {
    let (_, cell) = formula::sheet_part(address)?;
    let a = formula::Address::parse(cell)?;
    Some(CellRef::new(a.row?.0, a.col?.0))
}

/// A formula's text with the relative references it has at `base` as they are seen from `to`,
/// wrapping round the sheet's edges. The model has those of a name as seen from A1.
fn rebase(f: Formula, base: CellRef, to: CellRef) -> String {
    let relative = |r: &Reference| match &r.kind {
        RefKind::Cell(a) => !a.row_abs || !a.col_abs,
        RefKind::Range(a, b) => [a, b].iter().any(|a| !a.row_abs || !a.col_abs),
        RefKind::Rows(_, a, _, b) | RefKind::Cols(_, a, _, b) => !a || !b,
    };
    let mut any = false;
    if base != to
        && let Some(e) = f.expr.as_deref()
    {
        e.walk(&mut |e| any |= matches!(e, Expr::Ref(r) if relative(r)));
    }
    let Some(e) = f.expr().filter(|_| any) else { return f.text };
    let row = |r: u32, abs: bool| if abs { r } else { (r + to.row + MAX_ROWS - base.row % MAX_ROWS) % MAX_ROWS };
    let col = |c: u32, abs: bool| if abs { c } else { (c + to.col + MAX_COLS - base.col % MAX_COLS) % MAX_COLS };
    let shifted = e.map(&mut |e| match e {
        Expr::Ref(mut r) => {
            match &mut r.kind {
                RefKind::Cell(a) => (a.row, a.col) = (row(a.row, a.row_abs), col(a.col, a.col_abs)),
                RefKind::Range(a, b) => {
                    for a in [a, b] {
                        (a.row, a.col) = (row(a.row, a.row_abs), col(a.col, a.col_abs));
                    }
                }
                RefKind::Rows(a, x, b, y) => (*a, *b) = (row(*a, *x), row(*b, *y)),
                RefKind::Cols(a, x, b, y) => (*a, *b) = (col(*a, *x), col(*b, *y)),
            }
            Expr::Ref(r)
        }
        e => e,
    });
    Formula::from_expr(shifted).text
}

/// The names formulas use, in small letters.
fn names_used(wb: &Workbook) -> HashSet<String> {
    let mut used: HashSet<String> = HashSet::new();
    for sheet in &wb.sheets {
        for f in sheet.cells.iter().filter_map(|(_, c)| c.formula.as_ref()).filter_map(|f| f.expr.as_deref()) {
            f.walk(&mut |e| {
                if let Expr::Name(n) = e {
                    used.insert(n.to_lowercase());
                }
            });
        }
    }
    used
}

/// Database ranges that formulas refer to by name become defined names: the model has no other
/// range with a name and no table behind it.
fn database_names(parts: &[El], used: &HashSet<String>, defined: &[DefinedName], sheets: &HashMap<String, String>) -> Vec<DefinedName> {
    let ranges: Vec<&El> = parts.iter().filter(|e| e.name == "table:database-ranges").flat_map(|e| e.children("table:database-range")).collect();
    if ranges.is_empty() {
        return vec![];
    }
    let mut tr = Translator { sheets, is_function: |_| true, documents: vec![], document_sheets: vec![] };
    let mut out = vec![];
    for r in ranges {
        let (Some(name), Some(address)) = (r.attr("table:name"), r.attr("table:target-range-address")) else { continue };
        let name = formula::name(name);
        let known = defined.iter().any(|d| d.scope.is_none() && d.name.eq_ignore_ascii_case(&name));
        if known || !used.contains(&name.to_lowercase()) {
            continue;
        }
        if let Ok(f) = tr.formula(&range_formula(address))
            && let Some(Expr::Ref(mut r)) = f.expr()
        {
            // Written without `$`, but fixed.
            if let RefKind::Range(a, b) = &mut r.kind {
                for a in [a, b] {
                    (a.row_abs, a.col_abs) = (true, true);
                }
            }
            let formula = gridcraft_formula::print(&Expr::Ref(r));
            out.push(DefinedName { name, scope: None, formula, comment: String::new(), hidden: false });
        }
    }
    out
}

fn package_error(e: craft_odf::Error) -> IoError {
    if e.is_limit() { IoError::TooLarge(e.to_string()) } else { IoError::Format(e.to_string()) }
}
