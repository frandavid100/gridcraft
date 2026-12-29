//! `content.xml`, read as a stream: sheets become model sheets row by row, and what stands beside
//! them (names, database ranges, settings) is handed over as element trees.
//!
//! Formulas may refer to sheets further on, whose names the workbook may have changed, so they are
//! kept as written ([`Pending`]) and translated when every sheet has been read.
//!
//! Input is hostile: elements nest at most [`craft_xml::Limits::max_depth`] deep, a cell is stored
//! only for an element of the file or within a budget for repeats, and every count is checked
//! against the grid before anything is expanded.

use std::sync::Arc;

use craft_odf::NAMESPACES;
use craft_xml::{Canonical, Doctype, El, Event, Events, Node};
use gridcraft_core::{CellError, CellRef, DateSystem, MAX_COLS, MAX_ROWS, RangeRef, Value};
use gridcraft_model::{Cell, NumFmt, Sheet, StyleId, Workbook};

use crate::IoError;

const MAX_SHEETS: usize = 1024;
/// Cells with content that repeats may add to those the file states, over all sheets.
const MAX_REPEATED_CELLS: u64 = 8_000_000;
/// Bytes of text those copies may hold.
const MAX_REPEATED_TEXT: u64 = 64 << 20;
/// Bytes of one cell's text.
const MAX_CELL_TEXT: usize = 1 << 20;
/// Days between the two date systems.
const DAYS_1904: f64 = 1462.0;

/// A formula as the file has it, and where it goes.
pub(super) struct Pending {
    pub at: CellRef,
    pub text: String,
    /// The rows and columns an array formula covers.
    pub array: Option<(u32, u32)>,
}

/// A sheet and what is still to be translated for it.
pub(super) struct Table {
    /// `table:name` as written.
    pub name: String,
    pub sheet: Sheet,
    pub formulas: Vec<Pending>,
    /// Cells whose value could not be read, which hold what they showed.
    pub unread_values: u32,
    /// The table's children that are not rows or columns.
    pub parts: Vec<El>,
}

/// The document body.
pub(super) struct Body {
    pub tables: Vec<Table>,
    /// The children of `office:spreadsheet` that are not tables.
    pub parts: Vec<El>,
}

fn xml_error(e: impl std::fmt::Display) -> IoError {
    IoError::Xml(format!("ODS: {e}"))
}

fn invalid(msg: &str) -> IoError {
    IoError::Format(msg.into())
}

/// Reads `content.xml` into `wb`'s styles and the sheets it returns.
pub(super) fn read(xml: &[u8], wb: &mut Workbook) -> Result<Body, IoError> {
    let canonical = Canonical::new(NAMESPACES);
    let limits = craft_xml::Limits { max_input: crate::package::MAX_PART as usize, ..craft_xml::Limits::DEFAULT };
    if xml.len() > limits.max_input {
        return Err(IoError::TooLarge(format!("content.xml is larger than {} GB", crate::package::MAX_PART >> 30)));
    }
    let options = craft_xml::Options { doctype: Doctype::Reject, ..craft_xml::Options::canonical(&canonical).strict() }.with_limits(limits);
    let text = craft_xml::to_utf8(xml);
    let mut r = Reader { events: options.events(&text), wb, cells: 0, repeated_cells: 0, repeated_text: 0 };
    r.document()
}

struct Reader<'w, 'o, 'i> {
    events: Events<'o, 'i>,
    wb: &'w mut Workbook,
    cells: u64,
    repeated_cells: u64,
    repeated_text: u64,
}

/// A cell of a row, before its repeats are expanded.
struct Entry {
    col: u32,
    repeat: u32,
    cell: Option<Cell>,
    formula: Option<String>,
    array: Option<(u32, u32)>,
    unread: bool,
    /// Bytes of text one copy holds.
    text: u64,
    width: u32,
    height: u32,
}

impl Reader<'_, '_, '_> {
    fn next(&mut self) -> Result<Option<Event>, IoError> {
        self.events.next().map_err(xml_error)
    }

    /// The next child element of the element being read, or `None` at its end.
    fn child(&mut self) -> Result<Option<(String, Vec<(String, String)>)>, IoError> {
        loop {
            match self.next()? {
                Some(Event::Start { name, attrs }) => return Ok(Some((name, attrs))),
                Some(Event::End { .. }) => return Ok(None),
                Some(_) => {}
                None => return Err(xml_error("unexpected end of the document")),
            }
        }
    }

    /// Everything up to the end of the element that just started, as a tree.
    fn tree(&mut self, name: String, attrs: Vec<(String, String)>) -> Result<El, IoError> {
        let mut root = El { name, attrs, children: vec![] };
        let mut open: Vec<El> = vec![];
        loop {
            match self.next()? {
                Some(Event::Start { name, attrs }) => open.push(El { name, attrs, children: vec![] }),
                Some(Event::End { .. }) => match open.pop() {
                    Some(done) => open.last_mut().unwrap_or(&mut root).children.push(Node::El(done)),
                    None => return Ok(root),
                },
                Some(Event::Text(t) | Event::CData(t)) => open.last_mut().unwrap_or(&mut root).children.push(Node::Text(t)),
                Some(_) => {}
                None => return Err(xml_error("unexpected end of the document")),
            }
        }
    }

    fn skip(&mut self) -> Result<(), IoError> {
        let mut depth = 1usize;
        while depth > 0 {
            match self.next()? {
                Some(Event::Start { .. }) => depth += 1,
                Some(Event::End { .. }) => depth -= 1,
                Some(_) => {}
                None => return Err(xml_error("unexpected end of the document")),
            }
        }
        Ok(())
    }

    fn document(&mut self) -> Result<Body, IoError> {
        match self.child()? {
            Some((name, _)) if name == "office:document-content" => {}
            _ => return Err(xml_error("expected one office:document-content root")),
        }
        let mut body = None;
        while let Some((name, _)) = self.child()? {
            if name != "office:body" {
                self.skip()?;
                continue;
            }
            while let Some((name, _)) = self.child()? {
                if name != "office:spreadsheet" {
                    self.skip()?;
                } else if body.is_some() {
                    return Err(xml_error("multiple spreadsheets in one document"));
                } else {
                    body = Some(self.spreadsheet()?);
                }
            }
        }
        // What follows the root is read too: a second root or a stray tag is an error.
        while self.next()?.is_some() {}
        let body = body.ok_or_else(|| xml_error("incomplete ODS document"))?;
        if body.tables.is_empty() { Err(invalid("the spreadsheet has no tables")) } else { Ok(body) }
    }

    fn spreadsheet(&mut self) -> Result<Body, IoError> {
        let mut body = Body { tables: vec![], parts: vec![] };
        while let Some((name, attrs)) = self.child()? {
            if name == "table:table" {
                if body.tables.len() >= MAX_SHEETS {
                    return Err(IoError::TooLarge(format!("ODS contains more than {MAX_SHEETS} sheets")));
                }
                let table = self.table(&attrs)?;
                body.tables.push(table);
            } else {
                let el = self.tree(name, attrs)?;
                // The settings come before the tables, which need to know what their dates mean.
                if el.name == "table:calculation-settings" {
                    calculation_settings(self.wb, &el);
                } else {
                    body.parts.push(el);
                }
            }
        }
        Ok(body)
    }

    fn table(&mut self, attrs: &[(String, String)]) -> Result<Table, IoError> {
        let name = attr(attrs, "table:name").unwrap_or_default().to_string();
        let mut t = Table { sheet: Sheet::new(""), name, formulas: vec![], unread_values: 0, parts: vec![] };
        let mut row = 0u32;
        // How many groups of rows or columns are open inside the table.
        let mut groups = 0usize;
        loop {
            let Some((name, attrs)) = self.child()? else {
                if groups == 0 {
                    return Ok(t);
                }
                groups -= 1;
                continue;
            };
            match name.as_str() {
                "table:table-row-group" | "table:table-header-rows" | "table:table-rows" => groups += 1,
                "table:table-row" => {
                    let el = self.tree(name, attrs)?;
                    self.row(&mut t, &mut row, &el)?;
                }
                _ => {
                    let el = self.tree(name, attrs)?;
                    t.parts.push(el);
                }
            }
        }
    }

    fn row(&mut self, t: &mut Table, row: &mut u32, el: &El) -> Result<(), IoError> {
        let repeat = count(el, "table:number-rows-repeated", u32::MAX)?;
        let mut col = 0u32;
        let mut entries: Vec<Entry> = vec![];
        for c in el.elements() {
            let covered = match c.name.as_str() {
                "table:table-cell" => false,
                "table:covered-table-cell" => true,
                _ => continue,
            };
            let mut e = self.cell(c, covered, col)?;
            // Writers with larger sheets pad to their own edge: blank padding past ours is clipped.
            let content = e.cell.is_some() || e.width > 1 || e.height > 1;
            let end = col.checked_add(e.repeat).filter(|n| *n <= MAX_COLS);
            if end.is_none() && content {
                return Err(IoError::TooLarge("a row is wider than the grid".into()));
            }
            let end = end.unwrap_or(MAX_COLS);
            e.repeat = end - col;
            col = end;
            if content {
                // Refused as it is read: a later row could hold any number of them.
                self.charge(&e, u64::from(e.repeat).saturating_sub(1))?;
                entries.push(e);
            }
        }
        let first = *row;
        let end = first.checked_add(repeat).filter(|n| *n <= MAX_ROWS);
        if end.is_none() && !entries.is_empty() {
            return Err(IoError::TooLarge("the sheet is taller than the grid".into()));
        }
        let end = end.unwrap_or(MAX_ROWS);
        *row = end;
        for e in entries {
            self.place(t, e, first, end)?;
        }
        Ok(())
    }

    /// Counts `copies` copies of a cell that only a repeat asks for.
    fn charge(&mut self, e: &Entry, copies: u64) -> Result<(), IoError> {
        self.repeated_cells = self.repeated_cells.saturating_add(copies);
        self.repeated_text = self.repeated_text.saturating_add(copies.saturating_mul(e.text));
        if self.repeated_cells > MAX_REPEATED_CELLS || self.repeated_text > MAX_REPEATED_TEXT {
            return Err(IoError::TooLarge(format!(
                "repeated cells expand to more than {MAX_REPEATED_CELLS} cells or {} MB of text",
                MAX_REPEATED_TEXT >> 20
            )));
        }
        Ok(())
    }

    /// Stores a cell and its repeats over the rows `first..end`.
    fn place(&mut self, t: &mut Table, e: Entry, first: u32, end: u32) -> Result<(), IoError> {
        let rows = end - first;
        // The copies along the first row were counted with the cell.
        self.charge(&e, u64::from(rows.saturating_sub(1)).saturating_mul(u64::from(e.repeat)))?;
        if e.cell.is_some() {
            self.cells = self.cells.saturating_add(u64::from(rows).saturating_mul(u64::from(e.repeat)));
            if self.cells > crate::sheet_read::MAX_CELLS {
                return Err(IoError::TooLarge(format!("the workbook has more than {} million cells", crate::sheet_read::MAX_CELLS / 1_000_000)));
            }
        }
        let merged = e.width > 1 || e.height > 1;
        if merged {
            let last_col = e.col.checked_add(e.repeat - 1).and_then(|c| c.checked_add(e.width - 1));
            let last_row = end.checked_add(e.height - 1);
            if last_col.is_none_or(|c| c >= MAX_COLS) || last_row.is_none_or(|r| r > MAX_ROWS) {
                return Err(IoError::TooLarge("a merged cell reaches outside the grid".into()));
            }
            if (e.repeat > 1 && e.width > 1) || (rows > 1 && e.height > 1) {
                return Err(invalid("repeated cells have overlapping merges"));
            }
        }
        for r in first..end {
            for c in e.col..e.col + e.repeat {
                let at = CellRef::new(r, c);
                if merged {
                    t.sheet.merges.push(RangeRef::new(at, CellRef::new(r + e.height - 1, c + e.width - 1)));
                }
                let Some(cell) = &e.cell else { continue };
                t.unread_values += u32::from(e.unread);
                if let Some(text) = &e.formula {
                    t.formulas.push(Pending { at, text: text.clone(), array: e.array });
                }
                t.sheet.cells.set(at, cell.clone());
            }
        }
        Ok(())
    }

    /// One `table:table-cell` or `table:covered-table-cell`.
    fn cell(&mut self, el: &El, covered: bool, col: u32) -> Result<Entry, IoError> {
        let mut text = CellText::default();
        for p in el.elements().filter(|e| matches!(e.name.as_str(), "text:p" | "text:h")) {
            text.paragraph(p)?;
        }
        let formula = el.attr("table:formula").map(str::to_string);
        let raw = Raw::of(el);
        let (width, height) =
            if covered { (1, 1) } else { (count(el, "table:number-columns-spanned", MAX_COLS)?, count(el, "table:number-rows-spanned", MAX_ROWS)?) };
        let array = match (el.attr("table:number-matrix-columns-spanned"), el.attr("table:number-matrix-rows-spanned")) {
            (None, None) => None,
            _ => Some((count(el, "table:number-matrix-rows-spanned", MAX_ROWS)?, count(el, "table:number-matrix-columns-spanned", MAX_COLS)?)),
        };
        let blank = formula.is_none() && text.out.is_empty() && raw.value.is_none() && matches!(raw.kind, Kind::None | Kind::Void);
        let mut unread = false;
        let cell = (!blank).then(|| {
            let value = raw.value(&text, formula.is_some(), self.wb.date_system).unwrap_or_else(|| {
                // What the cell showed, else its raw value. A formula without either is calculated.
                let shown = if text.out.is_empty() { raw.value.unwrap_or_default() } else { &text.out };
                unread = formula.is_none() || !shown.is_empty();
                if shown.is_empty() { Value::Empty } else { Value::text(shown) }
            });
            Cell::styled(value, self.style(&raw))
        });
        // What repeats of this cell copy.
        let bytes = text.out.len() + formula.as_ref().map_or(0, String::len) + raw.value.map_or(0, str::len);
        Ok(Entry {
            col,
            repeat: count(el, "table:number-columns-repeated", u32::MAX)?,
            cell,
            formula,
            array,
            unread,
            text: bytes as u64,
            width,
            height,
        })
    }

    fn style(&mut self, raw: &Raw<'_>) -> StyleId {
        let code = match raw.kind {
            Kind::Date if raw.value.and_then(date_serial).is_some_and(|(_, time)| time) => "yyyy-mm-dd hh:mm:ss.000",
            Kind::Date => "yyyy-mm-dd",
            Kind::Time => "[h]:mm:ss.000",
            Kind::Percentage => "0.00%",
            Kind::Currency => "#,##0.00",
            _ => return StyleId::DEFAULT,
        };
        self.wb.styles.derive(StyleId::DEFAULT, |s| s.num_fmt = NumFmt::new(code))
    }
}

fn calculation_settings(wb: &mut Workbook, el: &El) {
    if el.child("table:null-date").and_then(|d| d.attr("table:date-value")).is_some_and(|d| d.starts_with("1904-01-01")) {
        wb.date_system = DateSystem::D1904;
    }
    wb.calc.precision_as_displayed = el.attr("table:precision-as-shown") == Some("true");
    if let Some(i) = el.child("table:iteration") {
        wb.calc.iterative = i.attr("table:status") == Some("enable");
        if let Some(n) = i.attr_u32("table:steps") {
            wb.calc.set_max_iterations(n);
        }
        if let Some(d) = i.attr("table:maximum-difference").and_then(|d| d.trim().parse().ok()) {
            wb.calc.set_max_change(d);
        }
    }
}

/// A date as a serial number, and whether it has a time. LibreOffice counts days from 1899-12-30,
/// so it writes the numbers 0 and 1 of a date cell as that day and the next.
fn date_serial(s: &str) -> Option<(f64, bool)> {
    let early = |day: &str| s.strip_prefix(day).filter(|t| t.is_empty() || t.starts_with('T'));
    let (days, time) = match (early("1899-12-30"), early("1899-12-31")) {
        (Some(t), _) => (0.0, t),
        (_, Some(t)) => (1.0, t),
        _ => return craft_ods::date_serial(s),
    };
    if time.is_empty() {
        return Some((days, false));
    }
    let (n, _) = craft_ods::date_serial(&format!("1900-01-01{time}"))?;
    Some((days + n - 1.0, true))
}

fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

/// A repeat or span count: 1 when absent; 0, one that is no number and one over `limit` are errors.
fn count(el: &El, name: &str, limit: u32) -> Result<u32, IoError> {
    let Some(s) = el.attr(name) else { return Ok(1) };
    let n = s.trim().parse::<u32>().map_err(|_| invalid("invalid ODS repeat or span count"))?;
    if n == 0 || n > limit { Err(IoError::TooLarge("ODS repeat or span exceeds worksheet bounds".into())) } else { Ok(n) }
}

/// `office:value-type`, and the `error` LibreOffice adds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    None,
    Void,
    Float,
    Percentage,
    Currency,
    Date,
    Time,
    Boolean,
    String,
    Error,
}

/// A cell's value as the file states it.
struct Raw<'e> {
    kind: Kind,
    value: Option<&'e str>,
}

impl<'e> Raw<'e> {
    fn of(el: &'e El) -> Raw<'e> {
        let kind = if el.attr("calcext:value-type") == Some("error") {
            Kind::Error
        } else {
            match el.attr("office:value-type") {
                Some("float") => Kind::Float,
                Some("percentage") => Kind::Percentage,
                Some("currency") => Kind::Currency,
                Some("date") => Kind::Date,
                Some("time") => Kind::Time,
                Some("boolean") => Kind::Boolean,
                Some("string") => Kind::String,
                Some("void") => Kind::Void,
                _ => Kind::None,
            }
        };
        let name = match kind {
            Kind::Boolean => "office:boolean-value",
            Kind::Date => "office:date-value",
            Kind::Time => "office:time-value",
            Kind::String => "office:string-value",
            _ => "office:value",
        };
        Raw { kind, value: el.attr(name) }
    }

    /// The value, or `None` when it is missing or cannot be read: a formula never calculated, a
    /// number or date that is none.
    fn value(&self, text: &CellText, formula: bool, dates: DateSystem) -> Option<Value> {
        match self.kind {
            Kind::Float | Kind::Percentage | Kind::Currency => {
                self.value.and_then(|s| s.trim().parse::<f64>().ok()).filter(|n| n.is_finite()).map(Value::number)
            }
            Kind::Boolean => match self.value {
                Some("true" | "1") => Some(Value::Bool(true)),
                Some("false" | "0") => Some(Value::Bool(false)),
                _ => None,
            },
            Kind::Date => {
                let (n, _) = self.value.and_then(date_serial)?;
                Some(Value::number(if dates == DateSystem::D1904 { n - DAYS_1904 } else { n }))
            }
            Kind::Time => self.value.and_then(craft_ods::duration_days).map(Value::number),
            Kind::Error => Some(Value::Error(error_of(&text.out))),
            // An error in a file of another application is a text; only a formula gives one.
            Kind::String | Kind::None if formula && shown_error(&text.out).is_some() => shown_error(&text.out).map(Value::Error),
            Kind::String if self.value.is_some() || text.paragraphs > 0 || !formula => Some(Value::text(self.value.unwrap_or(&text.out))),
            // LibreOffice writes the empty text of `=IF(A1="";"";…)` as a paragraph with nothing
            // in it and no type; a formula that was never calculated has no paragraph.
            Kind::None if !formula || (text.paragraphs > 0 && text.out.is_empty()) => Some(Value::text(text.out.as_str())),
            Kind::Void if !formula => Some(Value::Empty),
            _ => None,
        }
    }
}

/// The error value a text shows.
fn shown_error(text: &str) -> Option<CellError> {
    match text {
        "#NULL!" | "#DIV/0!" | "#VALUE!" | "#REF!" | "#NAME?" | "#NUM!" | "#N/A" => CellError::ALL.into_iter().find(|e| e.as_str() == text),
        _ if text.len() == 7 && text.starts_with("Err:5") => Some(error_of(text)),
        _ => None,
    }
}

/// The error value of a cell of type `error`, from the text it shows: Excel's own, or
/// LibreOffice's code for one Excel has no name for.
fn error_of(text: &str) -> CellError {
    match text.trim() {
        "Err:503" | "Err:523" => CellError::Num,
        "Err:521" => CellError::Null,
        "Err:522" => CellError::Circ,
        "Err:508" | "Err:509" | "Err:510" | "Err:511" | "Err:525" => CellError::Name,
        "Err:524" => CellError::Ref,
        "Err:532" => CellError::Div0,
        t => CellError::ALL.into_iter().find(|e| e.as_str() == t).unwrap_or(CellError::Value),
    }
}

/// A cell's text as its paragraphs add up to it.
#[derive(Default)]
struct CellText {
    out: String,
    paragraphs: usize,
    /// The paragraph has something before this point.
    started: bool,
    /// White space seen and not written yet.
    space: bool,
}

impl CellText {
    fn paragraph(&mut self, p: &El) -> Result<(), IoError> {
        if self.paragraphs > 0 {
            self.push("\n")?;
        }
        self.paragraphs += 1;
        self.started = false;
        self.space = false;
        self.inline(p)
    }

    fn inline(&mut self, el: &El) -> Result<(), IoError> {
        for n in &el.children {
            match n {
                Node::Text(t) | Node::CData(t) => self.text(t)?,
                Node::El(e) => match e.name.as_str() {
                    "text:s" => {
                        let n = match e.attr("text:c") {
                            Some(c) => c.trim().parse::<usize>().map_err(xml_error)?,
                            None => 1,
                        };
                        if n > MAX_CELL_TEXT {
                            return Err(too_long());
                        }
                        self.exact(&" ".repeat(n))?;
                    }
                    "text:tab" => self.exact("\t")?,
                    "text:line-break" => self.exact("\n")?,
                    "office:annotation" | "text:note" | "text:ruby-text" => {}
                    // Spans, links and fields hold the text they show.
                    n if n.starts_with("text:") => self.inline(e)?,
                    _ => {}
                },
                _ => {}
            }
        }
        Ok(())
    }

    /// Text written as it is, after white space that was waiting.
    fn exact(&mut self, s: &str) -> Result<(), IoError> {
        if std::mem::take(&mut self.space) {
            self.push(" ")?;
        }
        self.started = true;
        self.push(s)
    }

    /// Text of the file. ODF reads any run of white space as one space, and none at a paragraph's
    /// start; but LibreOffice writes and reads the spaces of a cell as they are, so only white
    /// space with a line break or a tab, which lays the XML out, is reduced.
    fn text(&mut self, mut t: &str) -> Result<(), IoError> {
        while !t.is_empty() {
            let (blank, rest) = t.split_at(t.find(|c| !matches!(c, ' ' | '\t' | '\n' | '\r')).unwrap_or(t.len()));
            if blank.contains(['\t', '\n', '\r']) {
                self.space = self.started;
            } else if !blank.is_empty() {
                self.exact(blank)?;
            }
            let (word, rest) = rest.split_at(rest.find([' ', '\t', '\n', '\r']).unwrap_or(rest.len()));
            if !word.is_empty() {
                self.exact(word)?;
            }
            t = rest;
        }
        Ok(())
    }

    fn push(&mut self, s: &str) -> Result<(), IoError> {
        if self.out.len().saturating_add(s.len()) > MAX_CELL_TEXT {
            return Err(too_long());
        }
        self.out.push_str(s);
        Ok(())
    }
}

fn too_long() -> IoError {
    IoError::TooLarge(format!("a cell's text is longer than {MAX_CELL_TEXT} bytes"))
}

/// The number of an array formula's range that fits the grid from `at`.
pub(super) fn array_range(at: CellRef, (rows, cols): (u32, u32)) -> RangeRef {
    let last = CellRef::new(at.row.saturating_add(rows - 1).min(MAX_ROWS - 1), at.col.saturating_add(cols - 1).min(MAX_COLS - 1));
    RangeRef::new(at, last)
}

/// Puts a sheet in the workbook under its final name.
pub(super) fn finish(wb: &mut Workbook, mut sheet: Sheet, name: String) {
    sheet.name = name;
    wb.sheets.push(Arc::new(sheet));
}
