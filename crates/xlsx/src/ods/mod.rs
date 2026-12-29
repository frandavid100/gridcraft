//! OpenDocument Spreadsheet import (ODF 1.3), on `craft-odf` for the package.
//!
//! [`content`] streams `content.xml` into model sheets, [`formula`] translates OpenFormula into the
//! model's formulas and [`links`] keeps the links to other documents. What a file holds and is not
//! read is named in the [`ReadReport`]'s warnings, so that saving the workbook in another format
//! loses nothing without saying so.

mod content;
mod formula;
mod lines;
mod links;
mod style;

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use std::sync::Arc;

use craft_xml::El;
use gridcraft_core::{CellRef, MAX_COLS, MAX_ROWS, Value};
use gridcraft_formula::{Expr, RefKind, Reference};
use gridcraft_model::{DefinedName, Formula, Workbook};

use self::content::{Pending, Table};
use self::formula::{Translator, Untranslated};
use crate::package::{MAX_ENTRIES, MAX_PART, MAX_TOTAL};
use crate::read::SheetNames;
use crate::{FunctionInfo, IoError, ReadReport};

const MIME: &[u8] = b"application/vnd.oasis.opendocument.spreadsheet";

/// Reads only the small, exact mimetype entry, including when the ZIP uses compression.
/// Looking at a filename or at arbitrary bytes inside the archive is not sufficient.
pub(crate) fn has_mimetype(bytes: &[u8]) -> bool {
    let Ok(mut zip) = zip::ZipArchive::new(Cursor::new(bytes)) else { return false };
    if zip.len() > MAX_ENTRIES {
        return false;
    }
    let Ok(mut file) = zip.by_name("mimetype") else { return false };
    if file.size() != MIME.len() as u64 {
        return false;
    }
    let mut value = Vec::new();
    (&mut file).take(MIME.len() as u64 + 1).read_to_end(&mut value).is_ok() && value == MIME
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
        return Err(IoError::Format("encrypted ODS files are not supported".into()));
    }
    let xml = package.read("content.xml").map_err(package_error)?.ok_or_else(|| IoError::Format("content.xml is missing".into()))?;

    // `Workbook::new` starts with an empty Sheet1; the ODS tables are the only sheets.
    let mut wb = Workbook::new();
    wb.sheets.clear();
    let mut report = ReadReport::default();
    report.warn("Imported from an OpenDocument (.ods) spreadsheet: values, formulas, defined names, cell formatting, merged cells, column widths and row heights were read. Charts, images and other features are not imported yet. Save as .xlsx; ODS saving is not supported.");

    let styles = package.read("styles.xml").map_err(package_error)?.map(|s| content::part(&s)).transpose()?;
    let mut styles = style::Styles::new(styles.as_ref(), &mut wb);
    let body = content::read(&xml, &mut wb, &mut styles)?;
    drop(xml);
    let (copies, tables): (Vec<Table>, Vec<Table>) = body.tables.into_iter().partition(|t| links::source_of(t).is_some());

    // The names the sheets get, before anything that refers to them is translated.
    let mut names = SheetNames::default();
    let mut sheet_names: HashMap<String, String> = HashMap::new();
    let mut pending: Vec<(Vec<Pending>, Vec<El>)> = vec![];
    let mut unread_values = 0u32;
    for (i, t) in tables.into_iter().enumerate() {
        let mut name = names.unique(t.name.trim_matches('\''), i);
        if wb.check_sheet_name(&name, None).is_err() {
            name = wb.next_sheet_name();
            names.insert(&name);
        }
        if name != t.name {
            report.warn("Some ODS sheet names were shortened or renamed to valid, unique XLSX sheet names.");
        }
        sheet_names.entry(t.name).or_insert_with(|| name.clone());
        unread_values += t.unread_values;
        content::finish(&mut wb, t.sheet, name);
        pending.push((t.formulas, t.parts));
    }

    let mut tr = Translator { sheets: &sheet_names, is_function: functions.is_builtin, documents: vec![], document_sheets: vec![] };
    let mut left = Left::default();
    let mut legacy = Vec::with_capacity(pending.len());
    let mut defined = names_of(&body.parts, None, &mut tr, &mut left);
    for (si, (formulas, parts)) in pending.into_iter().enumerate() {
        legacy.push((si, formulas_of(&mut wb, si, formulas, &mut tr, &mut left)));
        defined.extend(names_of(&parts, Some(si), &mut tr, &mut left));
    }
    defined.extend(database_names(&body.parts, &wb, &defined, &sheet_names));
    wb.names_mut().extend(defined);
    let Translator { documents, document_sheets, .. } = tr;
    links::add(&mut wb, &documents, &document_sheets, &copies);
    if !documents.is_empty() {
        report.warn("links to other documents were kept; they are not followed or refreshed");
    }
    // ODF calculates a cell formula as Excel did before dynamic arrays: a range where one value is
    // expected stands for the cell on the formula's own row or column.
    crate::array_formula::apply_legacy(&mut wb, legacy, functions);

    if unread_values > 0 {
        report.warn("Some ODS values were unsupported or missing; their displayed text (or raw value) was kept as text.");
    }
    if body.formats_left {
        report.warn("The formatting of some very large blank areas was left out.");
    }
    left.report(&mut report);
    Ok((wb, report))
}

/// What could not be translated, by kind.
#[derive(Default)]
struct Left {
    formulas: usize,
    pivot_formulas: usize,
    names: usize,
}

impl Left {
    fn report(&self, report: &mut ReadReport) {
        if self.formulas > 0 {
            report.warn(format!("{} formulas use syntax GridCraft can't read; their saved results were kept as values.", self.formulas));
        }
        if self.pivot_formulas > 0 {
            report.warn(format!(
                "{} GETPIVOTDATA formulas ask PivotTables, which are not imported; their saved results were kept as values.",
                self.pivot_formulas
            ));
        }
        if self.names > 0 {
            report.warn(format!("{} defined names use syntax GridCraft can't read and were left out.", self.names));
        }
    }
}

/// Puts a sheet's formulas in its cells. Returns the cells whose formula is not an array formula.
fn formulas_of(wb: &mut Workbook, si: usize, formulas: Vec<Pending>, tr: &mut Translator<'_>, left: &mut Left) -> Vec<CellRef> {
    let mut plain = Vec::with_capacity(formulas.len());
    let Some(sheet) = wb.sheet_mut(si) else { return plain };
    for p in formulas {
        // A formula never calculated has an empty value, and its cell is not stored yet.
        let mut cell = sheet.cells.get(p.at).cloned().unwrap_or_default();
        match tr.formula(&p.text) {
            // PivotTables are not read, so it has nothing to ask.
            Ok(f) if f.text.contains("GETPIVOTDATA(") => left.pivot_formulas += 1,
            Ok(mut f) => {
                f.array = p.array.map(|size| content::array_range(p.at, size));
                if f.array.is_none() {
                    plain.push(p.at);
                }
                cell.formula = Some(Arc::new(f));
            }
            Err(Untranslated::Syntax | Untranslated::OutsideGrid) => {
                left.formulas += 1;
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
fn names_of(parts: &[El], scope: Option<usize>, tr: &mut Translator<'_>, left: &mut Left) -> Vec<DefinedName> {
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
                    name: name.to_string(),
                    scope,
                    formula: relative_to_first_cell(f, base),
                    comment: String::new(),
                    hidden: e.attr("table:hidden") == Some("true") || e.attr("loext:hidden") == Some("true"),
                });
            }
            Err(_) => left.names += 1,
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

/// The cell of a `table:base-cell-address`.
fn base_cell(address: &str) -> Option<CellRef> {
    let (_, cell) = formula::sheet_part(address)?;
    let a = formula::Address::parse(cell)?;
    Some(CellRef::new(a.row?.0, a.col?.0))
}

/// A name's relative references are written as seen from its base cell; the model has them as seen
/// from A1, wrapping round the sheet's edges.
fn relative_to_first_cell(f: Formula, base: CellRef) -> String {
    let relative = |r: &Reference| match &r.kind {
        RefKind::Cell(a) => !a.row_abs || !a.col_abs,
        RefKind::Range(a, b) => [a, b].iter().any(|a| !a.row_abs || !a.col_abs),
        RefKind::Rows(_, a, _, b) | RefKind::Cols(_, a, _, b) => !a || !b,
    };
    let mut any = false;
    if base != CellRef::default()
        && let Some(e) = f.expr.as_deref()
    {
        e.walk(&mut |e| any |= matches!(e, Expr::Ref(r) if relative(r)));
    }
    let Some(e) = f.expr().filter(|_| any) else { return f.text };
    let row = |r: u32, abs: bool| if abs { r } else { (r + MAX_ROWS - base.row % MAX_ROWS) % MAX_ROWS };
    let col = |c: u32, abs: bool| if abs { c } else { (c + MAX_COLS - base.col % MAX_COLS) % MAX_COLS };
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

/// Database ranges that formulas refer to by name become defined names: the model has no other
/// range with a name and no table behind it.
fn database_names(parts: &[El], wb: &Workbook, defined: &[DefinedName], sheets: &HashMap<String, String>) -> Vec<DefinedName> {
    let ranges: Vec<&El> = parts.iter().filter(|e| e.name == "table:database-ranges").flat_map(|e| e.children("table:database-range")).collect();
    if ranges.is_empty() {
        return vec![];
    }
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
    let mut tr = Translator { sheets, is_function: |_| true, documents: vec![], document_sheets: vec![] };
    let mut out = vec![];
    for r in ranges {
        let (Some(name), Some(address)) = (r.attr("table:name"), r.attr("table:target-range-address")) else { continue };
        let known = defined.iter().any(|d| d.scope.is_none() && d.name.eq_ignore_ascii_case(name));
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
            out.push(DefinedName { name: name.to_string(), scope: None, formula, comment: String::new(), hidden: false });
        }
    }
    out
}

fn package_error(e: craft_odf::Error) -> IoError {
    if e.is_limit() { IoError::TooLarge(e.to_string()) } else { IoError::Format(e.to_string()) }
}
