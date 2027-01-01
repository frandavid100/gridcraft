//! The PivotTables of an Excel 97-2003 (`.xls`) workbook.
//!
//! Their records ([MS-XLS] 2.4, `SxView` and those after it, and the streams of `_SX_DB_CUR` for
//! the caches) are written as the parts an `.xlsx` has for them, in a small package with nothing
//! else. Reading that as any `.xlsx` gives the model and the parts a save keeps. A PivotTable with
//! something these parts would not say right (calculated items, grouped items) is left
//! out, and counted.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use gridcraft_core::{CellRef, DateSystem, RangeRef};
use gridcraft_model::{Preserved, Workbook};

use crate::package::ZipOut;
use crate::xls_more::{Data, Records};
use crate::xml::{esc_attr, num};
use crate::{LeftOut, ReadReport};

const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const NS_R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const TYPES: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml";
/// Most records, fields, items and lines read from one cache or PivotTable.
const MAX_RECORDS: usize = 50_000_000;
const MAX_FIELDS: usize = 16_384;
const MAX_ITEMS: usize = 1 << 20;
/// Largest stream of a cache.
const MAX_CACHE: u64 = 1 << 29;
/// The rows of a source in this workbook are written only up to this many bytes: the cells have
/// them, and refreshing in Excel brings them back.
const MAX_OWN_ROWS: usize = 16 << 20;
/// In a page field, every item.
const ALL_ITEMS: u16 = 0x7FFD;
/// The data field among the fields of an axis.
const VALUES: i16 = -2;

/// Where the data of a cache comes from.
#[derive(Clone, Debug, PartialEq)]
enum Source {
    /// Attributes of `<worksheetSource>`, for a range or name of this workbook.
    Here(Vec<(&'static str, String)>),
    /// The same in another workbook, whose path is the second.
    Elsewhere(Vec<(&'static str, String)>, String),
    /// A query: `type` of the connection, whether its password is saved, the connection and the
    /// command.
    Query(u8, bool, String, String),
}

/// A cache as the globals of the workbook list it.
#[derive(Default)]
struct Cache {
    stream: u16,
    kind: u16,
    source: Option<Source>,
    /// The strings of a query still to come: those of its command, then those of its connection.
    strings: (usize, usize),
}

/// The caches the globals list, in order.
#[derive(Default)]
pub(crate) struct Caches(Vec<Cache>);

impl Caches {
    pub fn record(&mut self, id: u16, d: &mut Data<'_>) -> Option<()> {
        if id == 0x00D5 {
            self.0.push(Cache { stream: d.u16()?, ..Cache::default() });
            return Some(());
        }
        let cache = self.0.last_mut()?;
        match id {
            0x00E3 => cache.kind = d.u16()?,
            0x0051 if cache.source.is_none() => cache.source = range_source(d),
            0x0052 if cache.source.is_none() => cache.source = name_source(d),
            0x00DC if cache.kind == 2 && cache.source.is_none() => {
                let flags = d.u16()?;
                let [params, command, post, saved, connection] = [d.u16()?, d.u16()?, d.u16()?, d.u16()?, d.u16()?];
                // ODBC and OLE DB. Parameters and web pages are not read.
                let kind = match flags & 7 {
                    1 => 1,
                    5 => 5,
                    _ => return None,
                };
                if params == 0 && post == 0 && saved == 0 {
                    cache.strings = (command.into(), connection.into());
                    cache.source = Some(Source::Query(kind, flags & 0x80 != 0, String::new(), String::new()));
                }
            }
            0x00CD => {
                let Some(Source::Query(_, _, connection, command)) = &mut cache.source else { return None };
                let (to, left) = if cache.strings.0 > 0 { (command, &mut cache.strings.0) } else { (connection, &mut cache.strings.1) };
                *left = left.checked_sub(1)?;
                to.push_str(&d.string()?);
            }
            _ => {}
        }
        Some(())
    }
}

/// The range of a DConRef record.
fn range_source(d: &mut Data<'_>) -> Option<Source> {
    let (r0, r1, c0, c1) = (d.u16()?, d.u16()?, d.u8()?, d.u8()?);
    let (sheet, book) = place(&d.string()?)?;
    let range = RangeRef::new(CellRef::new(r0.min(r1).into(), c0.min(c1).into()), CellRef::new(r0.max(r1).into(), c0.max(c1).into()));
    let mut at = vec![("ref", range.a1())];
    at.extend(sheet.map(|s| ("sheet", s)));
    Some(from_book(at, book))
}

/// The name of a DConName record. A range that Excel wrote as text is one, too.
fn name_source(d: &mut Data<'_>) -> Option<Source> {
    let name = d.string()?;
    let book = match d.u16()? {
        0 => (None, None),
        n => {
            let wide = d.u8()? & 1 != 0;
            place(&String::from_utf16_lossy(&d.chars(n.into(), wide)?))?
        }
    };
    let range = name.rsplit_once('!').and_then(|(sheet, at)| {
        let sheet = sheet.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')).map_or_else(|| sheet.to_string(), |s| s.replace("''", "'"));
        Some((sheet, RangeRef::parse(&at.replace('$', ""))?))
    });
    let at = match range {
        Some((sheet, r)) => vec![("ref", r.a1()), ("sheet", sheet)],
        None => {
            let mut at = vec![("name", name)];
            at.extend(book.0.map(|s| ("sheet", s)));
            at
        }
    };
    Some(from_book(at, book.1))
}

fn from_book(at: Vec<(&'static str, String)>, book: Option<String>) -> Source {
    match book {
        Some(book) => Source::Elsewhere(at, book),
        None => Source::Here(at),
    }
}

/// The path that a VirtualPath says.
pub(crate) fn path(text: &str) -> Option<String> {
    let mut path = String::new();
    let mut chars = text.strip_prefix('\u{1}').unwrap_or(text).chars();
    while let Some(c) = chars.next() {
        match c {
            '\u{1}' => match chars.next()? {
                '@' => path.push_str("\\\\"),
                volume if volume.is_ascii_alphabetic() => {
                    path.push(volume);
                    path.push_str(":\\");
                }
                _ => return None,
            },
            '\u{2}' | '\u{3}' => path.push('\\'),
            '\u{4}' => path.push_str("..\\"),
            // An address of the Web, after its length.
            '\u{5}' => return chars.next().map(|_| chars.collect()),
            // The folders Excel opens by itself and that of its add-ins, which only it knows.
            '\u{6}'..='\u{8}' => {}
            c if c < ' ' => return None,
            c => path.push(c),
        }
    }
    Some(path)
}

/// The sheet and the workbook that a VirtualPath says; no workbook when it is this one.
fn place(text: &str) -> Option<(Option<String>, Option<String>)> {
    if let Some(sheet) = text.strip_prefix('\u{2}') {
        return Some(((!sheet.is_empty()).then(|| sheet.to_string()), None));
    }
    // The sheet and the workbook of an address of the Web are not told apart.
    let path = path(text).filter(|_| !text.contains('\u{5}'))?;
    let file = path.rfind('\\').map_or(0, |i| i + 1);
    let (folder, rest) = path.split_at_checked(file)?;
    let (book, sheet) = match rest.strip_prefix('[').and_then(|r| r.rsplit_once(']')) {
        Some((book, sheet)) => (book, (!sheet.is_empty()).then(|| sheet.to_string())),
        None => (rest, None),
    };
    (!book.is_empty()).then(|| (sheet, Some(address(&format!("{folder}{book}")))))
}

/// A path as the target of a relationship.
pub(crate) fn address(path: &str) -> String {
    let mut out = String::new();
    if path.contains("://") {
        return path.replace(' ', "%20").replace('\\', "/");
    }
    let absolute = path.starts_with("\\\\") || path.as_bytes().get(1) == Some(&b':');
    if absolute {
        out.push_str("file:///");
    }
    for c in path.chars() {
        match c {
            '\\' if !absolute => out.push('/'),
            ' ' | '%' | '#' | '?' | '"' | '<' | '>' | '[' | ']' | '{' | '}' | '^' | '`' | '|' => {
                let _ = write!(out, "%{:02X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// A value of a cache.
#[derive(Clone, Debug, PartialEq)]
enum Atom {
    Number(f64),
    Text(String),
    Bool(bool),
    Error(&'static str),
    /// As `xsd:dateTime`.
    Date(String),
    Nothing,
}

impl Atom {
    /// The value of a record of a cache stream; `None` when it isn't one.
    fn read(id: u16, d: &mut Data<'_>) -> Option<Atom> {
        Some(match id {
            0x00C9 => Atom::Number(d.f64()?),
            0x00CA => Atom::Bool(d.u16()? != 0),
            0x00CB => Atom::Error(match d.u16()? {
                0x00 => "#NULL!",
                0x07 => "#DIV/0!",
                0x0F => "#VALUE!",
                0x17 => "#REF!",
                0x1D => "#NAME?",
                0x24 => "#NUM!",
                _ => "#N/A",
            }),
            0x00CC => Atom::Number(f64::from(d.u16()? as i16)),
            0x00CD => Atom::Text(d.string()?),
            0x00CE => {
                let (y, m, day) = (d.u16()?, d.u16()?, d.u8()?);
                let (h, min, s) = (d.u8()?, d.u8()?, d.u8()?);
                // A time without a date is of the day before the first.
                let (y, m, day) = if m == 0 || day == 0 { (1899, 12, 30) } else { (y, m, day) };
                Atom::Date(format!("{y:04}-{m:02}-{day:02}T{h:02}:{min:02}:{s:02}"))
            }
            0x00CF => Atom::Nothing,
            _ => return None,
        })
    }

    fn write(&self, s: &mut String) {
        let _ = match self {
            Atom::Number(n) => write!(s, "<n v=\"{}\"/>", num(*n)),
            Atom::Text(t) => write!(s, "<s v=\"{}\"/>", esc_attr(t)),
            Atom::Bool(b) => write!(s, "<b v=\"{}\"/>", u8::from(*b)),
            Atom::Error(e) => write!(s, "<e v=\"{e}\"/>"),
            Atom::Date(d) => write!(s, "<d v=\"{d}\"/>"),
            Atom::Nothing => write!(s, "<m/>"),
        };
    }
}

/// What the values of a field are, for the attributes of `<sharedItems>`.
#[derive(Default)]
struct Kinds {
    blank: bool,
    text: bool,
    long: bool,
    fraction: bool,
    numbers: Option<(f64, f64)>,
    dates: Option<(String, String)>,
}

impl Kinds {
    fn add(&mut self, a: &Atom) {
        match a {
            Atom::Nothing => self.blank = true,
            Atom::Text(t) => {
                self.text = true;
                self.long |= t.chars().count() > 255;
            }
            Atom::Bool(_) | Atom::Error(_) => self.text = true,
            Atom::Number(n) => {
                self.fraction |= n.fract() != 0.0;
                let (a, b) = self.numbers.unwrap_or((*n, *n));
                self.numbers = Some((a.min(*n), b.max(*n)));
            }
            Atom::Date(d) => match &mut self.dates {
                Some((a, b)) => {
                    if d < a {
                        a.clone_from(d);
                    }
                    if d > b {
                        b.clone_from(d);
                    }
                }
                None => self.dates = Some((d.clone(), d.clone())),
            },
        }
    }

    fn write(&self, s: &mut String) {
        if !self.text && !self.blank {
            s.push_str(" containsSemiMixedTypes=\"0\"");
        }
        if self.dates.is_some() && !self.text && self.numbers.is_none() {
            s.push_str(" containsNonDate=\"0\"");
        }
        if self.dates.is_some() {
            s.push_str(" containsDate=\"1\"");
        }
        if !self.text {
            s.push_str(" containsString=\"0\"");
        }
        if self.blank {
            s.push_str(" containsBlank=\"1\"");
        }
        if usize::from(self.text) + usize::from(self.numbers.is_some()) + usize::from(self.dates.is_some()) > 1 {
            s.push_str(" containsMixedTypes=\"1\"");
        }
        if let Some((a, b)) = self.numbers {
            s.push_str(" containsNumber=\"1\"");
            if !self.fraction {
                s.push_str(" containsInteger=\"1\"");
            }
            let _ = write!(s, " minValue=\"{}\" maxValue=\"{}\"", num(a), num(b));
        }
        if let Some((a, b)) = &self.dates {
            let _ = write!(s, " minDate=\"{a}\" maxDate=\"{b}\"");
        }
        if self.long {
            s.push_str(" longText=\"1\"");
        }
    }
}

struct CacheField {
    name: String,
    /// Its values are all items, and the rows say which.
    listed: bool,
    /// The rows say the item in two bytes.
    wide: bool,
    items: Vec<Atom>,
    kinds: Kinds,
    /// It is calculated: its formula, and the fields this names. The rows don't have it.
    formula: Option<(Vec<u8>, Vec<u16>)>,
}

/// A cache read from its stream.
#[derive(Default)]
struct Contents {
    flags: u16,
    who: String,
    date: f64,
    fields: Vec<CacheField>,
    count: usize,
    /// The rows; `None` when they are not written.
    rows: Option<String>,
}

/// Reads the rows of a cache one value at a time.
struct Rows {
    text: String,
    limit: usize,
    over: bool,
    count: usize,
    /// The items of the row, and the next field, when one is open.
    row: Option<(Vec<usize>, usize)>,
}

impl Rows {
    /// Writes the fields whose values are items, up to one whose value is still to come.
    fn listed(&mut self, fields: &[CacheField]) {
        while let Some((items, at)) = &mut self.row {
            match fields.get(*at) {
                Some(f) if f.listed => {
                    let item = items.get(*at).copied().unwrap_or(usize::MAX);
                    let _ = if item < f.items.len() { write!(self.text, "<x v=\"{item}\"/>") } else { write!(self.text, "<m/>") };
                    *at += 1;
                }
                Some(f) if f.formula.is_none() => return,
                _ => {
                    self.text.push_str("</r>");
                    self.count += 1;
                    self.row = None;
                }
            }
        }
        if self.text.len() > self.limit {
            self.over = true;
            self.text = String::new();
        }
    }

    fn open(&mut self, items: Vec<usize>, fields: &[CacheField]) -> Option<()> {
        if self.row.is_some() {
            return None;
        }
        self.text.push_str("<r>");
        self.row = Some((items, 0));
        self.listed(fields);
        Some(())
    }

    fn value(&mut self, a: &Atom, fields: &mut [CacheField]) -> Option<()> {
        if self.row.is_none() {
            self.open(vec![], fields)?;
        }
        let at = self.row.as_ref()?.1;
        fields.get_mut(at)?.kinds.add(a);
        a.write(&mut self.text);
        self.row.as_mut()?.1 += 1;
        self.listed(fields);
        Some(())
    }
}

/// Reads the stream of a cache. `None` when it has something that is not read, as calculated
/// items and grouped ones.
fn contents(stream: &[u8], limit: usize) -> Option<Contents> {
    let mut c = Contents::default();
    let mut rows = Rows { text: String::new(), limit, over: false, count: 0, row: None };
    let mut expected = 0;
    let mut items = 0usize;
    for (id, mut d) in (Records { stream, at: 0, left: MAX_RECORDS }) {
        match id {
            0x000A => break,
            0x00C6 => {
                d.skip(6)?;
                c.flags = d.u16()?;
                d.skip(4)?;
                expected = usize::from(d.u16()?);
                d.skip(4)?;
                c.who = match d.u16()? {
                    0xFFFF => String::new(),
                    n => d.text(n)?,
                };
            }
            0x0122 => c.date = d.f64().unwrap_or_default(),
            0x00C7 => {
                if items > 0 || c.fields.len() >= MAX_FIELDS {
                    return None;
                }
                let flags = d.u16()?;
                let [_parent, _base, _unique, grouped, base_items, own] = [d.u16()?, d.u16()?, d.u16()?, d.u16()?, d.u16()?, d.u16()?];
                // It has a parent, or groups of numbers or dates.
                if flags & 0x0018 != 0 || grouped > 0 || base_items > 0 {
                    return None;
                }
                let formula = (flags & 0x8000 != 0).then(Default::default);
                if formula.is_none() && c.fields.last().is_some_and(|f| f.formula.is_some()) {
                    return None;
                }
                let listed = flags & 1 != 0 && formula.is_none();
                items = if listed { own.into() } else { 0 };
                c.fields.push(CacheField { name: d.string()?, listed, wide: flags & 0x0200 != 0, items: vec![], kinds: Kinds::default(), formula });
            }
            0x00C8 => {
                let mut at = vec![];
                for f in &c.fields {
                    at.push(match (f.listed, f.wide) {
                        (false, _) => 0,
                        (true, true) => d.u16()?.into(),
                        (true, false) => d.u8()?.into(),
                    });
                }
                rows.open(at, &c.fields)?;
            }
            // The formula of a calculated field, and each name in it. Those of calculated items
            // name items, and are not read.
            0x00F9 => {
                let (len, _names) = (d.u16()?, d.u16()?);
                let formula = &mut c.fields.last_mut()?.formula.as_mut()?.0;
                if !formula.is_empty() {
                    return None;
                }
                *formula = (0..len).map(|_| d.u8()).collect::<Option<Vec<u8>>>()?;
            }
            0x00F6 => {
                let (_, field, _, items) = (d.u16()?, d.u16()?, d.u16()?, d.u16()?);
                if items > 0 {
                    return None;
                }
                c.fields.last_mut()?.formula.as_mut()?.1.push(field);
            }
            0x0103 => return None,
            // The groups of a field: of its own numbers, and which item is in which.
            0x00D8 | 0x00D9 => return None,
            _ => {
                let Some(a) = Atom::read(id, &mut d) else { continue };
                if items > 0 {
                    items -= 1;
                    let f = c.fields.last_mut()?;
                    f.kinds.add(&a);
                    f.items.push(a);
                } else {
                    rows.value(&a, &mut c.fields)?;
                }
            }
        }
    }
    if items > 0 || rows.row.is_some() || c.fields.is_empty() || c.fields.len() != expected {
        return None;
    }
    c.count = rows.count;
    c.rows = (!rows.over && rows.count > 0).then_some(rows.text);
    Some(c)
}

/// A field of a PivotTable.
#[derive(Default)]
struct Field {
    axis: u16,
    subtotals: u16,
    name: Option<String>,
    /// Kind, flags, item of the cache and name.
    items: Vec<(u16, u16, u16, Option<String>)>,
    flags: u32,
    sort_by: Option<u16>,
    top_by: Option<u16>,
    format: u16,
    subtotal_name: Option<String>,
}

struct Value {
    field: u16,
    function: u16,
    show: u16,
    base: (u16, u16),
    format: u16,
    name: Option<String>,
}

/// A row or a column of the report: how many of its items the one before says, its kind, its value
/// field and its items.
struct Line {
    same: u16,
    kind: u16,
    value: u16,
    items: Vec<u16>,
}

#[derive(Default)]
struct Table {
    sheet: usize,
    at: Option<RangeRef>,
    /// Where the headers and the values begin, from its corner.
    first: (u16, u16, u16),
    cache: u16,
    values_axis: u16,
    values_at: u16,
    /// Fields, those of rows and of columns, filters, values, rows and columns.
    counts: [u16; 7],
    flags: u16,
    auto_format: u16,
    name: String,
    data_name: String,
    fields: Vec<Field>,
    lists: Vec<Vec<i16>>,
    lines: Vec<Vec<Line>>,
    filters: Vec<(u16, u16)>,
    values: Vec<Value>,
    options: Option<Options>,
    grand_total: Option<String>,
    print_titles: u32,
    /// The options of Excel 2007.
    newer: Option<u32>,
    style: Option<(u16, String)>,
    row_header: Option<String>,
    column_header: Option<String>,
    /// The fields, by the name they have in the cache, and whether each is in the compact form.
    compact: Vec<(String, bool)>,
    /// Something in it is not read.
    unread: bool,
}

#[derive(Default)]
struct Options {
    error: Option<String>,
    missing: Option<String>,
    tag: Option<String>,
    pages: (u16, u16),
    flags: u32,
    styles: [Option<String>; 3],
}

/// The PivotTables of the sheets, as their records come.
#[derive(Default)]
pub(crate) struct Tables(Vec<Table>);

impl Tables {
    /// Takes a record of a sheet when it is of a PivotTable.
    pub fn record(&mut self, sheet: usize, id: u16, d: &Data<'_>) {
        let d = &mut d.clone();
        match id {
            0x00B0 => {
                let t = view(d).map(|t| Table { sheet, ..t });
                self.0.push(t.unwrap_or(Table { sheet, unread: true, ..Table::default() }));
            }
            0x00B1 | 0x00B2 | 0x00B4..=0x00B6 | 0x00C5 | 0x00F1 | 0x0100 | 0x0810 | 0x0864 => {
                if let Some(t) = self.0.last_mut().filter(|t| t.sheet == sheet)
                    && t.record(id, d).is_none()
                {
                    t.unread = true;
                }
            }
            _ => {}
        }
    }

    /// Gives the workbook its PivotTables. `formats` has the code of each
    /// number format.
    pub fn place(self, caches: &Caches, bytes: &[u8], formats: &HashMap<u16, String>, wb: &mut Workbook, report: &mut ReadReport) {
        if self.0.is_empty() {
            return;
        }
        let all = self.0.len();
        let read = donor(&self.0, caches, bytes, formats, wb).and_then(|bytes| crate::read_xlsx(&bytes).ok());
        let mut placed = 0;
        if let Some((mut donor, said)) = read {
            placed = donor.sheets.iter().map(|s| s.pivots.len() + kept(s.preserved.as_deref())).sum();
            for (si, from) in donor.sheets.iter_mut().enumerate() {
                let from = Arc::make_mut(from);
                let Some(to) = wb.sheet_mut(si).filter(|_| !from.pivots.is_empty() || from.preserved.is_some()) else { continue };
                to.pivots = std::mem::take(&mut from.pivots);
                add(&mut to.preserved, from.preserved.take());
            }
            add(&mut wb.preserved, donor.preserved.take());
            said.warnings.into_iter().for_each(|w| report.warn(w));
            crate::pivot::note_sources(wb);
        }
        report.leave(LeftOut::PivotTables, all.saturating_sub(placed) as u32);
    }
}

/// The PivotTables kept as they are, without the model having them.
fn kept(p: Option<&Preserved>) -> usize {
    p.map_or(0, |p| p.rels.iter().filter(|r| r.rel_type.ends_with("/pivotTable")).count())
}

/// Adds what was kept of an owner to what it has already.
fn add(to: &mut Option<Arc<Preserved>>, from: Option<Arc<Preserved>>) {
    let Some(from) = from.map(Arc::unwrap_or_clone) else { return };
    let mut p = to.take().map(Arc::unwrap_or_clone).unwrap_or_default();
    p.rels.extend(from.rels);
    p.parts.extend(from.parts);
    p.elements.extend(from.elements);
    p.pivots.extend(from.pivots);
    *to = Some(Arc::new(p));
}

/// A string whose length, `0xFFFF` for none, came before.
fn named(d: &mut Data<'_>, n: u16) -> Option<Option<String>> {
    Some(match n {
        0xFFFF => None,
        n => Some(d.text(n)?),
    })
}

fn view(d: &mut Data<'_>) -> Option<Table> {
    let mut n = [0u16; 22];
    for v in &mut n {
        *v = d.u16()?;
    }
    let [
        r0,
        r1,
        c0,
        c1,
        head,
        data_row,
        data_col,
        cache,
        _,
        axis,
        place,
        fields,
        rows,
        cols,
        pages,
        values,
        lines,
        across,
        flags,
        format,
        name,
        data,
    ] = n;
    if r0 > r1 || c0 > c1 {
        return None;
    }
    Some(Table {
        at: Some(RangeRef::new(CellRef::new(r0.into(), c0.into()), CellRef::new(r1.into(), c1.into()))),
        first: (head.checked_sub(r0)?, data_row.checked_sub(r0)?, data_col.checked_sub(c0)?),
        cache,
        values_axis: axis,
        values_at: place,
        counts: [fields, rows, cols, pages, values, lines, across],
        flags,
        auto_format: format,
        name: named(d, name)?.unwrap_or_default(),
        data_name: named(d, data)?.unwrap_or_default(),
        ..Table::default()
    })
}

impl Table {
    fn record(&mut self, id: u16, d: &mut Data<'_>) -> Option<()> {
        match id {
            0x00B1 => {
                let (axis, _, subtotals, _, name) = (d.u16()?, d.u16()?, d.u16()?, d.u16()?, d.u16()?);
                self.fields.push(Field { axis, subtotals, name: named(d, name)?, ..Field::default() });
            }
            0x00B2 => {
                let (kind, flags, item, name) = (d.u16()?, d.u16()?, d.u16()?, d.u16()?);
                let name = named(d, name)?;
                let items = &mut self.fields.last_mut()?.items;
                (items.len() < MAX_ITEMS).then(|| items.push((kind, flags, item, name)))?;
            }
            0x0100 => {
                let f = self.fields.last_mut()?;
                f.flags = d.u32()?;
                let by = |n: u16| (n != 0xFFFF).then_some(n);
                (f.sort_by, f.top_by, f.format) = (by(d.u16()?), by(d.u16()?), d.u16()?);
                // Excel 97 ends here.
                if d.left() > 0 {
                    let name = d.u16()?;
                    d.skip(8)?;
                    f.subtotal_name = named(d, name)?;
                }
            }
            0x00B4 => {
                // The fields in rows, and then those in columns.
                let mut list = vec![];
                while d.left() >= 2 {
                    list.push(d.u16()? as i16);
                }
                self.lists.push(list);
            }
            0x00B5 => self.take_lines(d)?,
            0x00B6 => {
                while d.left() >= 6 {
                    self.filters.push((d.u16()?, d.u16()?));
                    d.u16()?;
                }
            }
            0x00C5 => {
                let (field, function, show, base, item, format, name) = (d.u16()?, d.u16()?, d.u16()?, d.u16()?, d.u16()?, d.u16()?, d.u16()?);
                self.values.push(Value { field, function, show, base: (base, item), format, name: named(d, name)? });
            }
            0x00F1 => self.take_options(d)?,
            0x0810 => {
                d.skip(8)?;
                self.print_titles = d.u32()?;
                d.u16()?;
                let name = d.u16()?;
                self.grand_total = if name == 0 { None } else { named(d, name)? };
            }
            0x0864 => self.addition(d)?,
            _ => {}
        }
        Some(())
    }

    /// The rows of the report, or after them its columns.
    fn take_lines(&mut self, d: &mut Data<'_>) -> Option<()> {
        let [_, rows, cols, _, _, lines, across] = self.counts;
        let (fields, n) = match self.lines.len() {
            0 => (rows, lines),
            1 => (cols, across),
            _ => return None,
        };
        let mut out = vec![];
        for _ in 0..n {
            let (same, kind, max, flags) = (d.u16()?, d.u16()?, d.u16()?, d.u16()?);
            let mut items = (0..fields).map(|_| d.u16()).collect::<Option<Vec<u16>>>()?;
            items.truncate(max.into());
            out.push(Line { same, kind, value: flags >> 1 & 0xFF, items });
        }
        self.lines.push(out);
        Some(())
    }

    fn take_options(&mut self, d: &mut Data<'_>) -> Option<()> {
        let [_, error, missing, tag, _, down, across] = [d.u16()?, d.u16()?, d.u16()?, d.u16()?, d.u16()?, d.u16()?, d.u16()?];
        let flags = d.u32()?;
        let styles = [d.u16()?, d.u16()?, d.u16()?];
        self.options = Some(Options {
            flags,
            pages: (down, across),
            error: named(d, error)?,
            missing: named(d, missing)?,
            tag: named(d, tag)?,
            styles: [named(d, styles[0])?, named(d, styles[1])?, named(d, styles[2])?],
        });
        Some(())
    }

    /// What Excel 2007 and later add to a PivotTable.
    fn addition(&mut self, d: &mut Data<'_>) -> Option<()> {
        d.skip(4)?;
        let (class, kind) = (d.u8()?, d.u8()?);
        match (class, kind) {
            (0x00, 0x19) => self.newer = Some(d.u32()?),
            (0x00, 0x1E) => {
                d.skip(6)?;
                let flags = d.u16()?;
                self.style = Some((flags, {
                    let n = d.u16()?;
                    d.utf16(n.into())?
                }));
            }
            (0x00, 0x21) => {
                d.skip(6)?;
                self.column_header = Some(d.string()?);
            }
            (0x00, 0x22) => {
                d.skip(6)?;
                self.row_header = Some(d.string()?);
            }
            (0x17, 0x00) => {
                d.skip(6)?;
                self.compact.push((d.string()?, false));
            }
            (0x17, 0x19) => self.compact.last_mut()?.1 = d.u32()? & 0x08 != 0,
            // The rest says versions, and what a query table has.
            (0x00 | 0x06 | 0x17, _) => {}
            // Filters by label, value or date, conditional formats, and what OLAP has.
            _ => return None,
        }
        Some(())
    }
}

/// What `t` needs of its cache is there, and it has nothing that would be lost.
fn whole(t: &Table, c: &Contents) -> bool {
    let [fields, rows, cols, pages, values, ..] = t.counts.map(usize::from);
    let n = c.fields.len();
    let (row, col) = axes(t);
    let on = |list: &[i16]| list.iter().all(|f| *f == VALUES || usize::try_from(*f).is_ok_and(|f| f < n));
    !t.unread
        && fields == n
        && t.fields.len() == n
        && row.len() == rows
        && col.len() == cols
        && on(row)
        && on(col)
        && lined(t, row, col)
        && t.filters.len() == pages
        && t.values.len() == values
        && t.values
            .iter()
            .all(|v| usize::from(v.field) < n && FUNCTIONS.get(usize::from(v.function)).is_some() && SHOWN.get(usize::from(v.show)).is_some())
        && t.filters.iter().all(|(f, item)| t.fields.get(usize::from(*f)).is_some_and(|f| *item == ALL_ITEMS || usize::from(*item) < f.items.len()))
        && t.fields.iter().zip(&c.fields).all(|(f, own)| {
            // No calculated items.
            f.items.iter().all(|(kind, flags, item, _)| *kind != 0 || flags & 0x08 == 0 && usize::from(*item) < own.items.len())
        })
}

/// The rows and the columns of the report are those of its range, and no two in a row are the same:
/// some programs leave the lines of a PivotTable empty.
fn lined(t: &Table, row: &[i16], col: &[i16]) -> bool {
    let Some(at) = t.at else { return false };
    let (_, rows, cols) = t.first;
    let size = [(at.end.row - at.start.row + 1).checked_sub(rows.into()), (at.end.col - at.start.col + 1).checked_sub(cols.into())];
    [row, col].into_iter().zip(size).enumerate().all(|(i, (fields, size))| {
        let Some(lines) = t.lines.get(i).filter(|l| !l.is_empty()) else { return true };
        size == u32::try_from(lines.len()).ok()
            && lines.windows(2).all(|w| matches!(w, [a, b] if a.kind != b.kind || a.value != b.value || a.items != b.items))
            && lines.iter().flat_map(|l| l.items.iter().zip(fields)).all(|(item, field)| match usize::try_from(*field) {
                Ok(f) => t.fields.get(f).is_some_and(|f| usize::from(*item) < f.items.len()),
                Err(_) => usize::from(*item) < t.values.len(),
            })
    })
}

/// The fields in rows and those in columns. An axis with none has no record.
fn axes(t: &Table) -> (&[i16], &[i16]) {
    let mut lists = t.lists.iter().map(Vec::as_slice);
    let mut next = |n: u16| if n == 0 { Some(&[][..]) } else { lists.next() };
    let row = next(t.counts[1]).unwrap_or_default();
    (row, next(t.counts[2]).unwrap_or_default())
}

const FUNCTIONS: [&str; 11] = ["sum", "count", "average", "max", "min", "product", "countNums", "stdDev", "stdDevp", "var", "varp"];
const SHOWN: [&str; 9] = ["normal", "difference", "percent", "percentDiff", "runTotal", "percentOfRow", "percentOfCol", "percentOfTotal", "index"];
/// The kinds of items that are not of the data, as `t` has them, from 1 on.
const KINDS: [&str; 14] = ["default", "sum", "countA", "avg", "max", "min", "product", "count", "stdDev", "stdDevP", "var", "varP", "grand", "blank"];
/// The functions of a field's own subtotals, from bit 1 on.
const SUBTOTALS: [&str; 11] = ["sum", "countA", "avg", "max", "min", "product", "count", "stdDev", "stdDevP", "var", "varP"];

/// A package with the PivotTables of `tables` that are read whole.
fn donor(tables: &[Table], caches: &Caches, bytes: &[u8], formats: &HashMap<u16, String>, wb: &Workbook) -> Option<Vec<u8>> {
    let cf = craft_cfb::CompoundFile::open(bytes).ok()?;
    let mut zip = ZipOut::new();
    let mut types = String::new();
    let (mut book_rels, mut book_caches, mut connections) = (String::new(), String::new(), String::new());
    let mut sheet_rels: HashMap<usize, String> = HashMap::new();
    let mut n = 0;
    for (ci, cache) in caches.0.iter().enumerate() {
        let mut on: Vec<&Table> = tables.iter().filter(|t| usize::from(t.cache) == ci && t.sheet < wb.sheets.len()).collect();
        let Some(source) = cache.source.as_ref().filter(|_| !on.is_empty() && cache.strings == (0, 0)) else { continue };
        // A stream missing or damaged, or something in it that is not read.
        let Some(stream) = cf.find(&format!("_SX_DB_CUR/{:04X}", cache.stream)).ok().and_then(|id| cf.read_capped(id, MAX_CACHE).ok()) else {
            continue;
        };
        let limit = if matches!(source, Source::Here(_)) { MAX_OWN_ROWS } else { usize::MAX };
        let Some(c) = contents(&stream, limit) else { continue };
        drop(stream);
        on.retain(|t| whole(t, &c));
        if on.is_empty() {
            continue;
        }
        let k = ci + 1;
        let Some(definition) = cache_xml(&c, source, k) else { continue };
        let mut rels = String::new();
        if let Some(rows) = &c.rows {
            let part = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<pivotCacheRecords xmlns=\"{NS}\" xmlns:r=\"{NS_R}\" count=\"{}\">{rows}</pivotCacheRecords>",
                c.count
            );
            zip.add(&format!("xl/pivotCache/pivotCacheRecords{k}.xml"), part.as_bytes()).ok()?;
            content_type(&mut types, &format!("xl/pivotCache/pivotCacheRecords{k}.xml"), "pivotCacheRecords");
            rel(&mut rels, "rId1", "pivotCacheRecords", &format!("pivotCacheRecords{k}.xml"), false);
        }
        if let Source::Elsewhere(_, book) = source {
            rel(&mut rels, "rId2", "externalLinkPath", book, true);
        }
        if let Source::Query(kind, password, connection, command) = source {
            let _ = write!(
                connections,
                "<connection id=\"{k}\" name=\"Connection{}\" type=\"{kind}\" refreshedVersion=\"3\"{}{}><dbPr connection=\"{}\" command=\"{}\"/></connection>",
                if k == 1 { String::new() } else { (k - 1).to_string() },
                if c.flags & 0x10 != 0 { " background=\"1\"" } else { "" },
                if *password { " savePassword=\"1\"" } else { "" },
                esc_attr(connection),
                esc_attr(command)
            );
        }
        let part = format!("xl/pivotCache/pivotCacheDefinition{k}.xml");
        zip.add(&part, definition.as_bytes()).ok()?;
        content_type(&mut types, &part, "pivotCacheDefinition");
        relationships(&mut zip, &format!("xl/pivotCache/_rels/pivotCacheDefinition{k}.xml.rels"), &rels)?;
        rel(&mut book_rels, &format!("pvCache{k}"), "pivotCacheDefinition", &format!("pivotCache/pivotCacheDefinition{k}.xml"), false);
        let _ = write!(book_caches, "<pivotCache cacheId=\"{k}\" r:id=\"pvCache{k}\"/>");
        for t in on {
            n += 1;
            let part = format!("xl/pivotTables/pivotTable{n}.xml");
            zip.add(&part, table_xml(t, &c, k)?.as_bytes()).ok()?;
            content_type(&mut types, &part, "pivotTable");
            let mut rels = String::new();
            rel(&mut rels, "rId1", "pivotCacheDefinition", &format!("../pivotCache/pivotCacheDefinition{k}.xml"), false);
            relationships(&mut zip, &format!("xl/pivotTables/_rels/pivotTable{n}.xml.rels"), &rels)?;
            let of = sheet_rels.entry(t.sheet).or_default();
            rel(of, &format!("pv{n}"), "pivotTable", &format!("../pivotTables/pivotTable{n}.xml"), false);
        }
    }
    if n == 0 {
        return None;
    }
    let mut sheets = String::new();
    for (si, s) in wb.sheets.iter().enumerate() {
        let k = si + 1;
        let _ = write!(sheets, "<sheet name=\"{}\" sheetId=\"{k}\" r:id=\"sheet{k}\"/>", esc_attr(&s.name));
        rel(&mut book_rels, &format!("sheet{k}"), "worksheet", &format!("worksheets/sheet{k}.xml"), false);
        let part = format!("xl/worksheets/sheet{k}.xml");
        zip.add(&part, format!("<worksheet xmlns=\"{NS}\"><sheetData/></worksheet>").as_bytes()).ok()?;
        content_type(&mut types, &part, "worksheet");
        relationships(&mut zip, &format!("xl/worksheets/_rels/sheet{k}.xml.rels"), sheet_rels.get(&si).map_or("", String::as_str))?;
    }
    if !connections.is_empty() {
        let part = format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<connections xmlns=\"{NS}\">{connections}</connections>");
        zip.add("xl/connections.xml", part.as_bytes()).ok()?;
        content_type(&mut types, "xl/connections.xml", "connections");
        rel(&mut book_rels, "pvConnections", "connections", "connections.xml", false);
    }
    let mut codes = String::new();
    for (id, code) in formats {
        let _ = write!(codes, "<numFmt numFmtId=\"{id}\" formatCode=\"{}\"/>", esc_attr(code));
    }
    zip.add("xl/styles.xml", format!("<styleSheet xmlns=\"{NS}\"><numFmts count=\"{}\">{codes}</numFmts></styleSheet>", formats.len()).as_bytes())
        .ok()?;
    content_type(&mut types, "xl/styles.xml", "styles");
    rel(&mut book_rels, "styles", "styles", "styles.xml", false);
    let days = if wb.date_system == DateSystem::D1904 { "<workbookPr date1904=\"1\"/>" } else { "" };
    let book =
        format!("<workbook xmlns=\"{NS}\" xmlns:r=\"{NS_R}\">{days}<sheets>{sheets}</sheets><pivotCaches>{book_caches}</pivotCaches></workbook>");
    zip.add("xl/workbook.xml", book.as_bytes()).ok()?;
    content_type(&mut types, "xl/workbook.xml", "sheet.main");
    relationships(&mut zip, "xl/_rels/workbook.xml.rels", &book_rels)?;
    let mut root = String::new();
    rel(&mut root, "rId1", "officeDocument", "xl/workbook.xml", false);
    relationships(&mut zip, "_rels/.rels", &root)?;
    let types = format!(
        "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/>{types}</Types>"
    );
    zip.add("[Content_Types].xml", types.as_bytes()).ok()?;
    zip.finish().ok()
}

fn content_type(types: &mut String, part: &str, kind: &str) {
    let _ = write!(types, "<Override PartName=\"/{part}\" ContentType=\"{TYPES}.{kind}+xml\"/>");
}

fn rel(to: &mut String, id: &str, kind: &str, target: &str, external: bool) {
    let mode = if external { " TargetMode=\"External\"" } else { "" };
    let _ = write!(to, "<Relationship Id=\"{id}\" Type=\"{NS_R}/{kind}\" Target=\"{}\"{mode}/>", esc_attr(target));
}

fn relationships(zip: &mut ZipOut, part: &str, rels: &str) -> Option<()> {
    if rels.is_empty() {
        return Some(());
    }
    let xml = format!("<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{rels}</Relationships>");
    zip.add(part, xml.as_bytes()).ok()
}

/// ` name="1"` when `on` is not what the attribute says by default.
fn flag(s: &mut String, name: &str, on: bool, default: bool) {
    if on != default {
        let _ = write!(s, " {name}=\"{}\"", u8::from(on));
    }
}

fn text(s: &mut String, name: &str, value: Option<&str>) {
    if let Some(v) = value {
        let _ = write!(s, " {name}=\"{}\"", esc_attr(v));
    }
}

fn cache_xml(c: &Contents, source: &Source, k: usize) -> Option<String> {
    let mut s = format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<pivotCacheDefinition xmlns=\"{NS}\" xmlns:r=\"{NS_R}\"");
    if c.rows.is_some() {
        s.push_str(" r:id=\"rId1\"");
    }
    flag(&mut s, "invalid", c.flags & 0x02 != 0, false);
    flag(&mut s, "saveData", c.rows.is_some(), true);
    flag(&mut s, "refreshOnLoad", c.flags & 0x04 != 0, false);
    flag(&mut s, "optimizeMemory", c.flags & 0x08 != 0, false);
    flag(&mut s, "enableRefresh", c.flags & 0x20 != 0, true);
    text(&mut s, "refreshedBy", Some(c.who.as_str()).filter(|w| !w.is_empty()));
    if c.date > 0.0 {
        let _ = write!(s, " refreshedDate=\"{}\"", num(c.date));
    }
    flag(&mut s, "backgroundQuery", c.flags & 0x10 != 0, false);
    s.push_str(" createdVersion=\"3\" refreshedVersion=\"3\" minRefreshableVersion=\"3\"");
    if c.rows.is_some() {
        let _ = write!(s, " recordCount=\"{}\"", c.count);
    }
    s.push('>');
    let range = |s: &mut String, at: &[(&'static str, String)], rel: &str| {
        s.push_str("<cacheSource type=\"worksheet\"><worksheetSource");
        at.iter().for_each(|(name, v)| text(s, name, Some(v)));
        let _ = write!(s, "{rel}/></cacheSource>");
    };
    match source {
        Source::Here(at) => range(&mut s, at, ""),
        Source::Elsewhere(at, _) => range(&mut s, at, " r:id=\"rId2\""),
        Source::Query(..) => {
            let _ = write!(s, "<cacheSource type=\"external\" connectionId=\"{k}\"/>");
        }
    }
    let _ = write!(s, "<cacheFields count=\"{}\">", c.fields.len());
    for f in &c.fields {
        let _ = write!(s, "<cacheField name=\"{}\" numFmtId=\"0\"", esc_attr(&f.name));
        if let Some((tokens, names)) = &f.formula {
            text(&mut s, "formula", Some(&formula(tokens, names, &c.fields)?));
            s.push_str(" databaseField=\"0\"/>");
            continue;
        }
        s.push_str("><sharedItems");
        f.kinds.write(&mut s);
        if f.listed {
            let _ = write!(s, " count=\"{}\">", f.items.len());
            f.items.iter().for_each(|a| a.write(&mut s));
            s.push_str("</sharedItems>");
        } else {
            s.push_str("/>");
        }
        s.push_str("</cacheField>");
    }
    s.push_str("</cacheFields></pivotCacheDefinition>");
    Some(s)
}

/// Functions of calculated fields: number, name and arguments (none when the formula says).
const CALLS: [(u16, &str, Option<usize>); 20] = [
    (1, "IF", None),
    (2, "ISNA", Some(1)),
    (3, "ISERROR", Some(1)),
    (4, "SUM", None),
    (5, "AVERAGE", None),
    (6, "MIN", None),
    (7, "MAX", None),
    (20, "SQRT", Some(1)),
    (21, "EXP", Some(1)),
    (22, "LN", Some(1)),
    (23, "LOG10", Some(1)),
    (24, "ABS", Some(1)),
    (25, "INT", Some(1)),
    (26, "SIGN", Some(1)),
    (27, "ROUND", Some(2)),
    (36, "AND", None),
    (37, "OR", None),
    (38, "NOT", Some(1)),
    (39, "MOD", Some(2)),
    (337, "POWER", Some(2)),
];

/// The text of the formula of a calculated field; `None` when something in it is not known.
fn formula(tokens: &[u8], names: &[u16], fields: &[CacheField]) -> Option<String> {
    const OPERATORS: [&str; 12] = ["+", "-", "*", "/", "^", "&", "<", "<=", "=", ">=", ">", "<>"];
    let d = &mut Data::new(vec![tokens]);
    let mut stack: Vec<String> = vec![];
    while d.left() > 0 {
        let token = d.u8()?;
        let next = match token {
            0x03..=0x0E => {
                let (b, a) = (stack.pop()?, stack.pop()?);
                format!("{a}{}{b}", OPERATORS.get(usize::from(token - 3))?)
            }
            0x12 => format!("+{}", stack.pop()?),
            0x13 => format!("-{}", stack.pop()?),
            0x14 => format!("{}%", stack.pop()?),
            0x15 => format!("({})", stack.pop()?),
            0x17 => {
                let n = d.u8()?;
                format!("\"{}\"", d.text(n.into())?.replace('"', "\"\""))
            }
            // PtgSxName.
            0x18 => {
                (d.u8()? == 0x1D).then_some(())?;
                let field = *names.get(d.u32()? as usize)?;
                if field == 0xFFFF {
                    // A field that is no longer there.
                    stack.push("#NAME?".into());
                    continue;
                }
                let name = &fields.get(usize::from(field))?.name;
                let plain =
                    name.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_') && name.chars().all(|c| c.is_alphanumeric() || c == '_');
                if plain { name.clone() } else { format!("'{}'", name.replace('\'', "''")) }
            }
            0x19 => {
                let kind = d.u8()?;
                d.u16()?;
                match kind {
                    // Jumps and spaces are not in the text.
                    0x01 | 0x02 | 0x08 | 0x40 | 0x41 => continue,
                    0x10 => format!("SUM({})", stack.pop()?),
                    _ => return None,
                }
            }
            0x1D => if d.u8()? != 0 { "TRUE" } else { "FALSE" }.to_string(),
            0x1E => d.u16()?.to_string(),
            0x1F => num(d.f64()?),
            0x21 | 0x41 | 0x61 | 0x22 | 0x42 | 0x62 => {
                let told = if token & 0x1F == 2 { Some(usize::from(d.u8()? & 0x7F)) } else { None };
                let id = d.u16()?;
                let (_, name, fixed) = CALLS.iter().find(|(n, ..)| *n == id)?;
                let args = stack.split_off(stack.len().checked_sub(told.or(*fixed)?)?);
                format!("{name}({})", args.join(","))
            }
            _ => return None,
        };
        stack.push(next);
    }
    stack.pop().filter(|_| stack.is_empty())
}

fn table_xml(t: &Table, c: &Contents, k: usize) -> Option<String> {
    let (rows, cols) = axes(t);
    let newer = t.newer.unwrap_or(0);
    let options = t.options.as_ref();
    let option = |bit: u32, default: bool| options.map_or(default, |o| o.flags >> bit & 1 != 0);
    let mut s = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<pivotTableDefinition xmlns=\"{NS}\" name=\"{}\" cacheId=\"{k}\"",
        esc_attr(&t.name)
    );
    let on_rows = t.values_axis == 1;
    flag(&mut s, "dataOnRows", on_rows, false);
    if on_rows && t.values_at != 0xFFFF {
        let _ = write!(s, " dataPosition=\"{}\"", t.values_at);
    }
    if t.auto_format != 0xFFFF {
        let _ = write!(s, " autoFormatId=\"{}\"", t.auto_format);
    }
    let applied =
        ["applyNumberFormats", "applyFontFormats", "applyAlignmentFormats", "applyBorderFormats", "applyPatternFormats", "applyWidthHeightFormats"];
    for (i, name) in applied.into_iter().enumerate() {
        let _ = write!(s, " {name}=\"{}\"", t.flags >> (4 + i) & 1);
    }
    text(&mut s, "dataCaption", Some(&t.data_name));
    text(&mut s, "grandTotalCaption", t.grand_total.as_deref());
    if let Some(o) = options {
        text(&mut s, "errorCaption", o.error.as_deref());
        text(&mut s, "missingCaption", o.missing.as_deref());
        text(&mut s, "pageStyle", o.styles[0].as_deref());
        text(&mut s, "pivotTableStyle", o.styles[1].as_deref());
        text(&mut s, "vacatedStyle", o.styles[2].as_deref());
        text(&mut s, "tag", o.tag.as_deref());
    }
    flag(&mut s, "showError", option(21, false), false);
    flag(&mut s, "showMissing", option(22, true), true);
    s.push_str(" updatedVersion=\"3\" minRefreshableVersion=\"3\" showCalcMbrs=\"0\"");
    flag(&mut s, "enableWizard", option(16, true), true);
    flag(&mut s, "enableDrill", option(17, true), true);
    flag(&mut s, "enableFieldProperties", option(18, true), true);
    flag(&mut s, "preserveFormatting", option(19, true), true);
    flag(&mut s, "mergeItem", option(20, false), false);
    flag(&mut s, "subtotalHiddenItems", option(23, false), false);
    flag(&mut s, "pageOverThenDown", option(0, false), false);
    if let Some(wrap) = options.map(|o| o.flags >> 1 & 0xFF).filter(|n| *n > 0) {
        let _ = write!(s, " pageWrap=\"{wrap}\"");
    }
    flag(&mut s, "useAutoFormatting", t.flags & 0x08 != 0, false);
    flag(&mut s, "fieldPrintTitles", t.print_titles & 0x02 != 0, false);
    flag(&mut s, "itemPrintTitles", t.print_titles & 0x20 != 0, false);
    flag(&mut s, "rowGrandTotals", t.flags & 0x01 != 0, true);
    flag(&mut s, "colGrandTotals", t.flags & 0x02 != 0, true);
    s.push_str(" createdVersion=\"3\" indent=\"0\"");
    let compact = newer & 0x01 != 0;
    flag(&mut s, "compact", compact, true);
    flag(&mut s, "outline", newer & 0x02 != 0, false);
    flag(&mut s, "outlineData", newer & 0x04 != 0, false);
    flag(&mut s, "compactData", newer & 0x08 != 0, true);
    // Before Excel 2007, unless it was made there as it makes them.
    let (head, data_row, data_col) = t.first;
    let plain = cols.is_empty() && t.values.len() <= 1 && data_row == 1;
    flag(&mut s, "gridDropZones", newer & 0x10 == 0 && !plain, false);
    text(&mut s, "rowHeaderCaption", t.row_header.as_deref());
    text(&mut s, "colHeaderCaption", t.column_header.as_deref());
    let _ = write!(s, "><location ref=\"{}\" firstHeaderRow=\"{head}\" firstDataRow=\"{data_row}\" firstDataCol=\"{data_col}\"", t.at?.a1());
    if !t.filters.is_empty() {
        let (down, across) = options.map_or((t.filters.len() as u16, 1), |o| o.pages);
        let _ = write!(s, " rowPageCount=\"{down}\" colPageCount=\"{across}\"");
    }
    let _ = write!(s, "/><pivotFields count=\"{}\">", t.fields.len());
    for (f, own) in t.fields.iter().zip(&c.fields) {
        field_xml(&mut s, f, t.compact.iter().any(|(name, compact)| *compact && *name == own.name));
    }
    s.push_str("</pivotFields>");
    for (i, (fields, list, lines)) in [(rows, "rowFields", "rowItems"), (cols, "colFields", "colItems")].into_iter().enumerate() {
        if !fields.is_empty() {
            let _ = write!(s, "<{list} count=\"{}\">", fields.len());
            fields.iter().for_each(|f| {
                let _ = write!(s, "<field x=\"{f}\"/>");
            });
            let _ = write!(s, "</{list}>");
        }
        lines_xml(&mut s, lines, t.lines.get(i).map_or(&[], Vec::as_slice));
    }
    if !t.filters.is_empty() {
        let _ = write!(s, "<pageFields count=\"{}\">", t.filters.len());
        for (field, item) in &t.filters {
            let _ = write!(s, "<pageField fld=\"{field}\"");
            if *item != ALL_ITEMS {
                let _ = write!(s, " item=\"{item}\"");
            }
            s.push_str(" hier=\"-1\"/>");
        }
        s.push_str("</pageFields>");
    }
    if !t.values.is_empty() {
        let _ = write!(s, "<dataFields count=\"{}\">", t.values.len());
        for v in &t.values {
            let _ = write!(s, "<dataField");
            text(&mut s, "name", v.name.as_deref());
            let _ = write!(s, " fld=\"{}\"", v.field);
            if v.function != 0 {
                text(&mut s, "subtotal", FUNCTIONS.get(usize::from(v.function)).copied());
            }
            if v.show != 0 {
                text(&mut s, "showDataAs", SHOWN.get(usize::from(v.show)).copied());
            }
            // The item before and the one after have numbers of their own.
            let item = match v.base.1 {
                0x7FFB => 1_048_828,
                0x7FFC => 1_048_829,
                n => u32::from(n),
            };
            let _ = write!(s, " baseField=\"{}\" baseItem=\"{item}\"", v.base.0);
            if v.format != 0 {
                let _ = write!(s, " numFmtId=\"{}\"", v.format);
            }
            s.push_str("/>");
        }
        s.push_str("</dataFields>");
    }
    if let Some((flags, name)) = &t.style {
        s.push_str("<pivotTableStyleInfo");
        text(&mut s, "name", Some(name.as_str()).filter(|n| !n.is_empty()));
        for (bit, name) in [(4, "showRowHeaders"), (5, "showColHeaders"), (2, "showRowStripes"), (3, "showColStripes"), (1, "showLastColumn")] {
            let _ = write!(s, " {name}=\"{}\"", flags >> bit & 1);
        }
        s.push_str("/>");
    }
    s.push_str("</pivotTableDefinition>");
    Some(s)
}

fn field_xml(s: &mut String, f: &Field, compact: bool) {
    s.push_str("<pivotField");
    text(s, "name", f.name.as_deref());
    match f.axis & 7 {
        1 => s.push_str(" axis=\"axisRow\""),
        2 => s.push_str(" axis=\"axisCol\""),
        4 => s.push_str(" axis=\"axisPage\""),
        _ => {}
    }
    flag(s, "dataField", f.axis & 8 != 0, false);
    text(s, "subtotalCaption", f.subtotal_name.as_deref());
    flag(s, "compact", compact, true);
    let bit = |n: u32| f.flags >> n & 1 != 0;
    flag(s, "outline", bit(21), true);
    if f.format != 0 {
        let _ = write!(s, " numFmtId=\"{}\"", f.format);
    }
    flag(s, "subtotalTop", bit(23), true);
    flag(s, "dragToRow", bit(1), true);
    flag(s, "dragToCol", bit(2), true);
    flag(s, "dragToPage", bit(3), true);
    flag(s, "dragToData", !bit(5), true);
    flag(s, "dragOff", bit(4), true);
    flag(s, "showAll", bit(0), true);
    flag(s, "insertBlankRow", bit(22), false);
    flag(s, "insertPageBreak", bit(14), false);
    if bit(9) {
        text(s, "sortType", Some(if bit(10) { "ascending" } else { "descending" }));
    }
    if bit(11) {
        s.push_str(" autoShow=\"1\"");
        flag(s, "topAutoShow", bit(12), true);
        let _ = write!(s, " itemPageCount=\"{}\"", f.flags >> 24);
        if let Some(by) = f.top_by {
            let _ = write!(s, " rankBy=\"{by}\"");
        }
    }
    flag(s, "hideNewItems", bit(15), false);
    flag(s, "defaultSubtotal", f.subtotals & 1 != 0, true);
    for (i, name) in SUBTOTALS.iter().enumerate() {
        flag(s, &format!("{name}Subtotal"), f.subtotals >> (i + 1) & 1 != 0, false);
    }
    let by = f.sort_by.filter(|_| bit(9));
    let listed = f.axis & 7 != 0 || f.items.iter().any(|(_, flags, ..)| flags & 1 != 0);
    if !listed && by.is_none() {
        s.push_str("/>");
        return;
    }
    s.push('>');
    if listed && !f.items.is_empty() {
        let _ = write!(s, "<items count=\"{}\">", f.items.len());
        for (kind, flags, item, name) in &f.items {
            s.push_str("<item");
            text(s, "n", name.as_deref());
            if let Some(kind) = usize::from(*kind).checked_sub(1).and_then(|k| KINDS.get(k)) {
                text(s, "t", Some(kind));
            }
            flag(s, "h", flags & 1 != 0, false);
            flag(s, "sd", flags & 2 == 0, true);
            flag(s, "m", flags & 0x10 != 0, false);
            if *kind == 0 {
                let _ = write!(s, " x=\"{item}\"");
            }
            s.push_str("/>");
        }
        s.push_str("</items>");
    }
    if let Some(by) = by {
        let _ = write!(
            s,
            "<autoSortScope><pivotArea dataOnly=\"0\" outline=\"0\" fieldPosition=\"0\"><references count=\"1\"><reference field=\"4294967294\" count=\"1\" selected=\"0\"><x v=\"{by}\"/></reference></references></pivotArea></autoSortScope>"
        );
    }
    s.push_str("</pivotField>");
}

/// The rows or the columns of the report. Each leaves out the items it shares with the one before.
fn lines_xml(s: &mut String, name: &str, lines: &[Line]) {
    if lines.is_empty() {
        return;
    }
    let _ = write!(s, "<{name} count=\"{}\">", lines.len());
    for l in lines {
        s.push_str("<i");
        if let Some(kind) = usize::from(l.kind).checked_sub(1).and_then(|k| KINDS.get(k)) {
            text(s, "t", Some(kind));
        }
        if l.same > 0 {
            let _ = write!(s, " r=\"{}\"", l.same);
        }
        if l.value > 0 {
            let _ = write!(s, " i=\"{}\"", l.value);
        }
        s.push('>');
        for item in l.items.iter().skip(l.same.into()) {
            let _ = if *item == 0 { write!(s, "<x/>") } else { write!(s, "<x v=\"{item}\"/>") };
        }
        s.push_str("</i>");
    }
    let _ = write!(s, "</{name}>");
}
