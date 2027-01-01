//! GridCraft file formats: XLSX (transitional and strict) and CSV import/export, plus XLSB and ODS data import
//! and legacy Excel 97-2003 `.xls` (BIFF8) import, and password-encrypted workbooks (Agile and Standard encryption).
//!
//! Clean-room implementation from ECMA-376 / ISO/IEC 29500 and observed behaviour. All entry
//! points work on byte slices (no file system access), so the crate builds for WebAssembly.
//!
//! Reading is lenient: unsupported or broken optional parts are skipped and reported in
//! [`ReadReport::warnings`]; only a missing/invalid package or workbook part is an error. Hostile
//! input is bounded: decompressed parts are capped at 1 GB (2 GB per package, and half as much on 32-bit targets), cells outside
//! Excel's grid are dropped and XML nesting is limited.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

mod array_formula;
mod chart;
mod chart_edit;
mod chart_look;
mod chartex;
mod chartex_edit;
mod controls;
mod crypto;
mod csv;
mod document_properties;
mod drawing;
mod external;
mod extlist;
mod feature_bags;
mod fmla;
mod header_pictures;
mod kept_controls;
mod kept_slicers;
mod mashup;
mod ods;
mod omml;
mod package;
mod passthrough;
mod pivot;
mod pivot_model;
mod python_part;
mod queries;
mod read;
mod rich_text;
mod richdata;
mod sheet_read;
mod sheet_rows;
mod sheet_write;
mod styles;
mod table_styles;
mod tables;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
mod theme;
mod write;
mod xls;
mod xls_blips;
mod xls_chart;
mod xls_links;
mod xls_more;
mod xls_pivot;
mod xls_rules;
mod xls_shapes;
mod xlsb;
mod xml;

#[cfg(test)]
mod tests;

use gridcraft_core::{CellRef, DateSystem};
use gridcraft_model::{CalcSettings, Sheet, Workbook};

pub use chart_look::chart_look;
pub use crypto::{DecryptError, EncryptError, check_encryption, check_password, decrypt, encrypt};
pub use csv::{
    MAX_CSV_BYTES, csv_records, csv_region, decode_text, has_point_decimals, read_csv, read_csv_with_report, sniff_delimiter, write_csv,
    write_csv_limited, write_csv_with_min_columns, write_tsv,
};
pub use drawing::chart_shapes::chart_shapes;
pub use drawing::edit::{ShapeEdit, edit_shape, shape_is_line};
pub use drawing::figure::{Figure, FigureGradient, FigureGradientShape, FigurePaint, FigurePart, PictureFrame, Segment, figure, picture_frame};
pub use drawing::metafile::{MetafileDrawing, MetafileItem, MetafileShape, MetafileText, metafile};
pub use drawing::shadow::{ShadowImage, picture_shadow, shape_shadow};
pub use drawing::shape_text::{LineSpacing, ShapeFont, ShapeParagraph, ShapeRun, ShapeText, shape_text};
pub use fmla::GOOGLE_SHEETS_ADVISORY_PREFIX;
pub use header_pictures::{HeaderPicture, header_pictures};
pub use ods::{read_ods, read_ods_with};
pub use package::MAX_PART;
pub use passthrough::{
    ChartSheet, chart_sheets, native_chart_sheet_omissions, native_workbook, rebase_links, shows_slicer, slicer_column, slicers_left_out,
    with_chart_sheets,
};
pub use pivot::{kept_cache_is_stale, kept_report_cells};
pub use pivot_model::{
    ModelPivotColumn, ModelPivotDataType, ModelPivotFieldRef, ModelPivotFilter, ModelPivotLayout, ModelPivotMeasure, ModelPivotPartInfo,
    ModelPivotRelationship, ModelPivotScalar, ModelPivotSpec, ModelPivotTable, ModelPivotValue, attach_model_pivot, read_kept_model_pivots,
    read_model_pivots, write_model_pivot,
};
pub use xls::{read_xls, read_xls_with};
pub use xlsb::read_xlsb;
pub use xml::El as XmlElement;

/// Parses an XML document into a tree of elements (namespace prefixes dropped, nesting capped at
/// 256 levels): what Get & Transform's From XML reads.
pub fn parse_xml(bytes: &[u8]) -> Result<XmlElement, IoError> {
    xml::parse(bytes)
}

/// Errors from reading or writing files.
#[derive(Debug, thiserror::Error)]
pub enum IoError {
    #[error("the file is not a valid zip package: {0}")]
    Zip(String),
    #[error("the file contains invalid XML: {0}")]
    Xml(String),
    #[error("the file is not a valid spreadsheet: {0}")]
    Format(String),
    #[error("the file is too large: {0}")]
    TooLarge(String),
    /// Saving would silently lose a part the reader could not keep.
    ///
    /// The keep budgets are fixed and every save path refuses the same way, so no recovery
    /// option is offered: reopening the file and saving again, or saving from the engine,
    /// reaches this same refusal rather than a workaround.
    #[error(
        "the workbook's data model {} could not be kept ({}), so saving is refused: it would lose the model the PivotTables built on it need",
        part,
        reason
    )]
    DroppedPart { part: String, reason: String },
}

/// Something a file holds that was not read, or not whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum LeftOut {
    /// Formulas whose saved results were kept as values.
    Formulas,
    /// GETPIVOTDATA formulas, whose saved results were kept as values.
    PivotFormulas,
    Names,
    /// Cell values kept as the text they showed.
    Values,
    /// Blank areas whose formatting was too large to keep.
    Formats,
    Links,
    /// Print ranges after a sheet's first.
    PrintRanges,
    ConditionalFormats,
    Validations,
    /// Filter criteria, or whole filters.
    Filters,
    /// Passwords that can't be checked: what they protected is protected without one.
    Passwords,
    PivotTables,
    Charts,
    Images,
    Shapes,
    /// Buttons, lists and other form controls.
    Controls,
    /// Embedded documents.
    Objects,
    Sparklines,
    /// Records of a text file past a sheet's last row.
    Rows,
    /// Records of a text file with fields past a sheet's last column.
    Columns,
    /// Fields of a text file longer than a cell holds, which keeps their start.
    LongTexts,
}

impl LeftOut {
    const ALL: [LeftOut; 21] = [
        LeftOut::Formulas,
        LeftOut::PivotFormulas,
        LeftOut::Names,
        LeftOut::Values,
        LeftOut::Formats,
        LeftOut::Links,
        LeftOut::PrintRanges,
        LeftOut::ConditionalFormats,
        LeftOut::Validations,
        LeftOut::Filters,
        LeftOut::Passwords,
        LeftOut::PivotTables,
        LeftOut::Charts,
        LeftOut::Images,
        LeftOut::Shapes,
        LeftOut::Controls,
        LeftOut::Objects,
        LeftOut::Sparklines,
        LeftOut::Rows,
        LeftOut::Columns,
        LeftOut::LongTexts,
    ];

    /// The counts among `warnings`: [`ReadReport::left_out`] for a caller that has only the words.
    pub fn counts(warnings: &[String]) -> std::collections::BTreeMap<LeftOut, u32> {
        let count = |w: &String| {
            let (n, words) = w.split_once(' ')?;
            Some((LeftOut::ALL.into_iter().find(|l| l.words() == words)?, n.parse().ok()?))
        };
        warnings.iter().filter_map(count).collect()
    }

    /// The warning for `n` of them: the number first.
    fn sentence(self, n: u32) -> String {
        format!("{n} {}", self.words())
    }

    fn words(self) -> &'static str {
        match self {
            LeftOut::Formulas => "formulas use syntax GridCraft can't read; their saved results were kept as values.",
            LeftOut::PivotFormulas => "GETPIVOTDATA formulas ask PivotTables, which are not imported; their saved results were kept as values.",
            LeftOut::Names => "defined names use syntax GridCraft can't read and were left out.",
            LeftOut::Values => "values were unsupported or missing; their displayed text (or raw value) was kept as text.",
            LeftOut::Formats => "sheets have very large blank areas whose formatting was left out.",
            LeftOut::Links => "links were left out: a cell keeps one.",
            LeftOut::PrintRanges => "print ranges were left out: a sheet keeps its first.",
            LeftOut::ConditionalFormats => "conditional formatting rules can't be shown and were left out.",
            LeftOut::Validations => "data validation rules use syntax GridCraft can't read and were left out.",
            LeftOut::Filters => "filter criteria were left out; the rows they hide stay hidden.",
            LeftOut::Passwords => "protection passwords can't be checked and were left out; what they protect stays protected without one.",
            LeftOut::PivotTables => "PivotTables were not imported; their cells were kept as values.",
            LeftOut::Charts => "charts were not imported.",
            LeftOut::Images => "images were not imported.",
            LeftOut::Shapes => "shapes were not imported.",
            LeftOut::Controls => "form controls were not imported.",
            LeftOut::Objects => "embedded objects were not imported.",
            LeftOut::Sparklines => "sparklines were not imported.",
            LeftOut::Rows => "rows are past the last one a sheet has and were left out.",
            LeftOut::Columns => "rows are wider than a sheet; what is past its last column was left out.",
            LeftOut::LongTexts => "texts are longer than a cell holds and were cut.",
        }
    }
}

/// What a lenient read skipped or repaired.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReadReport {
    pub warnings: Vec<String>,
    /// How many of each thing the file has that were left out: the same that `warnings` says in
    /// words, for an app to say in its own. The ODS, the XLS and the CSV readers count.
    pub left_out: std::collections::BTreeMap<LeftOut, u32>,
    /// A CSV read: how many records the text has and the most fields one of them has, blank ones
    /// included, which a paste covers. The sheet's used range holds only the non-empty cells.
    pub records: u32,
    pub fields: u32,
    /// A CSV read: the text has records past a sheet's last row, or fields past its last column,
    /// which were left out.
    pub truncated: bool,
}

impl ReadReport {
    const WARNING_LIMIT: usize = 1000;

    pub(crate) fn warn(&mut self, msg: impl Into<String>) {
        let m = msg.into();
        if self.warnings.len() < Self::WARNING_LIMIT && !self.warnings.contains(&m) {
            self.warnings.push(m);
        }
    }

    /// Counts `n` more things left out. [`ReadReport::count_warnings`] puts them in words.
    pub(crate) fn leave(&mut self, what: LeftOut, n: u32) {
        if n > 0 {
            let count = self.left_out.entry(what).or_default();
            *count = count.saturating_add(n);
        }
    }

    pub(crate) fn count_warnings(&mut self) {
        for (what, n) in self.left_out.clone() {
            self.warn(what.sentence(n));
        }
    }

    pub(crate) fn warn_first(&mut self, message: String) {
        if let Some(index) = self.warnings.iter().position(|warning| *warning == message) {
            self.warnings[..=index].rotate_right(1);
        } else {
            self.warnings.insert(0, message);
            self.warnings.truncate(Self::WARNING_LIMIT);
        }
    }
}

/// Apply the workbook model's iteration limits and report changes to parsed numeric inputs.
fn import_iteration_limits(calc: &mut CalcSettings, iterations: Option<u32>, change: Option<f64>, report: &mut ReadReport) {
    if let Some(iterations) = iterations {
        calc.set_max_iterations(iterations);
        if calc.max_iterations != iterations {
            report.warn(format!("Maximum Iterations changed from {iterations} to {} on import.", calc.max_iterations));
        }
    }
    if let Some(change) = change.filter(|value| value.is_finite()) {
        calc.set_max_change(change);
        if calc.max_change != change {
            report.warn(format!("Maximum Change changed from {change} to {} on import.", calc.max_change));
        }
    }
}

/// The text a cell shows, number format applied.
pub type CellText = fn(&Workbook, &Sheet, CellRef) -> String;

/// What reading and writing formulas needs to know about worksheet functions, and how a cell's
/// value is shown. The function library and number formats sit beside this crate (format crates
/// depend only on core, formula and model), so the caller supplies their answers; the engine
/// passes the libraries'.
///
/// It decides how legacy formulas (saved without dynamic-array metadata) are read with Excel's
/// implicit `@`, and which formulas are saved with dynamic-array metadata.
#[derive(Clone, Copy, Debug)]
pub struct FunctionInfo {
    /// Whether `name` (upper case, without `_xlfn.`) is a built-in worksheet function rather than
    /// an add-in, VBA or LAMBDA function.
    pub is_builtin: fn(&str) -> bool,
    /// Whether parameter `i` of the built-in function `name` takes a single value, as opposed to
    /// a reference or array taken as a whole.
    pub is_scalar_arg: fn(&str, usize) -> bool,
    /// The text of a PivotTable source header, as a refresh reads it: saved cache names are matched
    /// by it.
    pub cell_text: CellText,
}

impl Default for FunctionInfo {
    /// Without the function library: every name counts as built in, and this crate's table of
    /// reference- and array-taking parameters alone decides parameter types. Without number
    /// formats, a cell's text is its value in the General format: a PivotTable whose source has
    /// number headers in another format needs the caller's `cell_text` to keep its cached names on
    /// the right columns when they were moved since the last refresh.
    fn default() -> Self {
        FunctionInfo { is_builtin: |_| true, is_scalar_arg: |_, _| true, cell_text: |_, sh, c| sh.value(c).scalar().display() }
    }
}

/// Reads an `.xlsx` / `.xlsm` / `.xltx` / `.xltm` package (the workbook part is found through the
/// package relationships, so every main-part content type is accepted), with the default
/// [`FunctionInfo`].
pub fn read_xlsx(bytes: &[u8]) -> Result<(Workbook, ReadReport), IoError> {
    read::read_xlsx(bytes, ReadOptions::default())
}

/// Caller-supplied function facts for [`read_xlsx_with`]: both legacy-formula [`FunctionInfo`]
/// and Google Sheets export unwrap predicate (`#2871`).
#[derive(Clone, Copy, Default)]
pub struct ReadOptions<'a> {
    pub functions: FunctionInfo,
    pub known_function: Option<&'a dyn Fn(&str) -> bool>,
}

impl<'a> From<FunctionInfo> for ReadOptions<'a> {
    fn from(functions: FunctionInfo) -> Self {
        Self { functions, known_function: None }
    }
}

impl<'a> From<(FunctionInfo, &'a dyn Fn(&str) -> bool)> for ReadOptions<'a> {
    fn from((functions, known): (FunctionInfo, &'a dyn Fn(&str) -> bool)) -> Self {
        Self { functions, known_function: Some(known) }
    }
}

impl<'a, F: Fn(&str) -> bool> From<&'a F> for ReadOptions<'a> {
    fn from(known: &'a F) -> Self {
        Self { functions: FunctionInfo::default(), known_function: Some(known) }
    }
}

/// [`read_xlsx`] with caller-supplied function facts and/or Google Sheets export unwrap predicate (#2871).
pub fn read_xlsx_with<'a>(bytes: &[u8], opts: impl Into<ReadOptions<'a>>) -> Result<(Workbook, ReadReport), IoError> {
    read::read_xlsx(bytes, opts.into())
}

/// The part of a zip package that declares more than [`MAX_PART`] unpacked bytes, with that size:
/// what an [`IoError::TooLarge`] from reading the package is about when one part is too large.
pub fn oversized_part(bytes: &[u8]) -> Option<(String, u64)> {
    package::oversized_part(bytes)
}

/// Which member of the SpreadsheetML family a package is saved as. Only the content type of the
/// workbook part differs (ECMA-376 Part 1 Workbook part; MS-OI29500 adds the macro-enabled types).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum XlsxKind {
    /// `.xlsx`
    #[default]
    Workbook,
    /// `.xlsm`
    MacroWorkbook,
    /// `.xltx`
    Template,
    /// `.xltm`
    MacroTemplate,
}

impl XlsxKind {
    /// The kind a file name's extension asks for; anything else is a plain workbook.
    pub fn from_path(path: &str) -> XlsxKind {
        let ext = std::path::Path::new(path).extension().and_then(std::ffi::OsStr::to_str).unwrap_or_default().to_ascii_lowercase();
        match ext.as_str() {
            "xlsm" => XlsxKind::MacroWorkbook,
            "xltx" => XlsxKind::Template,
            "xltm" => XlsxKind::MacroTemplate,
            _ => XlsxKind::Workbook,
        }
    }

    /// Content type of `/xl/workbook.xml`.
    pub fn main_content_type(self) -> &'static str {
        match self {
            XlsxKind::Workbook => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
            XlsxKind::MacroWorkbook => "application/vnd.ms-excel.sheet.macroEnabled.main+xml",
            XlsxKind::Template => "application/vnd.openxmlformats-officedocument.spreadsheetml.template.main+xml",
            XlsxKind::MacroTemplate => "application/vnd.ms-excel.template.macroEnabled.main+xml",
        }
    }

    /// Whether this kind may carry a VBA project (`.xlsm`, `.xltm`).
    pub fn is_macro_enabled(self) -> bool {
        matches!(self, XlsxKind::MacroWorkbook | XlsxKind::MacroTemplate)
    }
}

/// Writes a workbook as an `.xlsx` package, or as an `.xlsm` one when it holds a VBA project,
/// with the default [`FunctionInfo`] (see its `default` for what that means for PivotTables).
pub fn write_xlsx(wb: &Workbook) -> Result<Vec<u8>, IoError> {
    let kind = if wb.vba_project.is_some() { XlsxKind::MacroWorkbook } else { XlsxKind::Workbook };
    write::write_xlsx(wb, kind, FunctionInfo::default())
}

/// Writes a workbook as the given member of the `.xlsx` family, with the default [`FunctionInfo`]
/// (see its `default` for what that means for PivotTables).
pub fn write_xlsx_as(wb: &Workbook, kind: XlsxKind) -> Result<Vec<u8>, IoError> {
    write::write_xlsx(wb, kind, FunctionInfo::default())
}

/// [`write_xlsx_as`] with the function library's facts.
pub fn write_xlsx_with(wb: &Workbook, kind: XlsxKind, functions: FunctionInfo) -> Result<Vec<u8>, IoError> {
    write::write_xlsx(wb, kind, functions)
}

/// Writes a workbook as the given member of the `.xlsx` family for the file `book_name` (a bare
/// file name, used for the workbook in a PivotChart's link to its PivotTable), with the default
/// [`FunctionInfo`] (see its `default` for what that means for PivotTables).
pub fn write_xlsx_named(wb: &Workbook, kind: XlsxKind, book_name: &str) -> Result<Vec<u8>, IoError> {
    write::write_xlsx_named(wb, kind, Some(book_name))
}

/// Writes a workbook with caller-supplied function facts and file name.
pub fn write_xlsx_named_with(wb: &Workbook, kind: XlsxKind, book_name: &str, functions: FunctionInfo) -> Result<Vec<u8>, IoError> {
    write::write_xlsx_named_with(wb, kind, Some(book_name), functions)
}

/// CSV import options.
#[derive(Clone, Debug, PartialEq)]
pub struct CsvOptions {
    /// Field separator; `0` auto-detects comma, semicolon or tab.
    pub delimiter: u8,
    pub quote: u8,
    pub date_system: DateSystem,
    /// Interpret fields like typed input (numbers, dates, booleans…); otherwise keep text.
    pub parse_values: bool,
    /// Refuse (with [`IoError::TooLarge`], while reading) a file whose used range, from its first to
    /// its last non-empty cell, would pass this many cells; `None` for no limit.
    pub max_used_cells: Option<u64>,
    /// The region the file's numbers and dates are read in: see [`csv_region`].
    pub region: &'static gridcraft_core::Region,
}

impl Default for CsvOptions {
    fn default() -> Self {
        CsvOptions {
            delimiter: b',',
            quote: b'"',
            date_system: DateSystem::D1900,
            parse_values: true,
            max_used_cells: None,
            region: gridcraft_core::region::default_region(),
        }
    }
}

/// A file format guessed from content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Xlsx,
    Xlsb,
    Ods,
    Csv,
    /// A password-protected (encrypted) workbook: a compound file with an `EncryptedPackage`.
    Encrypted,
    /// An Excel 97-2003 `.xls` workbook: a compound file with a `Workbook` (or BIFF5 `Book`) stream.
    Xls,
    /// Another compound (CFB/OLE2) file: a legacy Office binary that isn't an Excel workbook.
    LegacyBinary,
    Unknown,
}

/// Guesses the format from content: ODS mimetype, XLSB package content types, other ZIP packages as XLSX, text as CSV.
pub fn sniff(bytes: &[u8]) -> Format {
    if bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06") || bytes.starts_with(b"PK\x07\x08") {
        return if ods::has_mimetype(bytes) {
            if ods::crypt::is_encrypted(bytes) { Format::Encrypted } else { Format::Ods }
        } else if xlsb::is_xlsb(bytes) {
            Format::Xlsb
        } else {
            Format::Xlsx
        };
    }
    // CFB/OLE2 compound file: a password-protected workbook when it holds an encryption
    // stream, an Excel 97-2003 workbook when it holds a workbook stream, otherwise another
    // legacy binary (.doc…).
    if bytes.starts_with(&craft_cfb::SIGNATURE) {
        return if crypto::is_encrypted(bytes) {
            Format::Encrypted
        } else if xls::is_xls(bytes) {
            Format::Xls
        } else {
            Format::LegacyBinary
        };
    }
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) || bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Format::Csv;
    }
    if bytes.is_empty() {
        return Format::Unknown;
    }
    let head = bytes.get(..bytes.len().min(4096)).unwrap_or(bytes);
    // Binary files (old .xls, images…) contain NULs and many control characters.
    let control = head.iter().filter(|&&b| b < 0x09 || (0x0E..0x20).contains(&b) || b == 0x7F).count();
    if head.contains(&0) || control * 20 > head.len() {
        return Format::Unknown;
    }
    Format::Csv
}
