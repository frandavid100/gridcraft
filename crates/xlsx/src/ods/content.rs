//! `content.xml`, read as a stream: sheets become model sheets row by row, and what stands beside
//! them (names, database ranges, settings) is handed over as element trees.
//!
//! Formulas may refer to sheets further on, whose names the workbook may have changed, so they are
//! kept as written ([`Pending`]) and translated when every sheet has been read.
//!
//! Input is hostile: elements nest at most [`craft_xml::Limits::max_depth`] deep, a cell is stored
//! only for an element of the file or within a budget for repeats, and every count is checked
//! against the grid before anything is expanded.

use std::collections::HashMap;
use std::sync::Arc;

use craft_odf::NAMESPACES;
use craft_xml::{Canonical, Doctype, El, Event, Events, Node};
use gridcraft_core::{CellError, CellRef, DateSystem, MAX_COLS, MAX_ROWS, RangeRef, Value};
use gridcraft_model::{Cell, Comment, RichText, Sheet, StyleId, TextRun, Workbook};

use super::lines::{Lines, Run};
use super::rules::Areas;
use super::style::Styles;
use crate::IoError;

const MAX_SHEETS: usize = 1024;
/// Bytes of a part read as a tree.
const MAX_STYLES: usize = 256 << 20;
/// Cells with content that repeats may add to those the file states, over all sheets.
const MAX_REPEATED_CELLS: u64 = 8_000_000;
/// Bytes of text those copies may hold.
const MAX_REPEATED_TEXT: u64 = 64 << 20;
/// Blank cells given a style of their own, over all sheets.
const MAX_STYLED_BLANKS: u64 = 4_000_000;
/// A blank stretch of a row this wide is the row's own format, not that of so many cells.
const ROW_WIDE: u32 = 256;
/// Cells given a link or note, over all sheets.
const MAX_LINKED: u64 = 1_000_000;
/// Bytes of a link's address, as in an `.xlsx` file.
const MAX_LINK: usize = 8192;
/// Bytes of one cell's text.
const MAX_CELL_TEXT: usize = 1 << 20;
/// Days between the two date systems.
const DAYS_1904: f64 = 1462.0;

/// An element's attributes, by name.
type Attrs = Vec<(String, String)>;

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
    /// The table element's attributes.
    pub attrs: Attrs,
    pub sheet: Sheet,
    pub formulas: Vec<Pending>,
    /// Cells whose value could not be read, which hold what they showed.
    pub unread_values: u32,
    /// The table's children that are not rows or columns.
    pub parts: Vec<El>,
    pub links: Vec<Link>,
    /// Links of a cell after its first.
    pub links_left: u32,
    /// The cells that name each validation.
    pub validated: Areas,
    /// The cells of each style that has conditions.
    pub conditional: Areas,
    pub drawings: Vec<Drawing>,
    /// What its form controls are; the drawings place them.
    pub forms: Vec<El>,
}

/// A drawing, and the cell it stands in. One without a cell is placed on the sheet.
pub(super) struct Drawing {
    pub el: El,
    pub cell: Option<CellRef>,
}

/// A link as the file has it, and its cells.
pub(super) struct Link {
    pub range: RangeRef,
    pub href: String,
    pub title: Option<String>,
}

/// The document body.
pub(super) struct Body {
    pub tables: Vec<Table>,
    /// The children of `office:spreadsheet` that are not tables.
    pub parts: Vec<El>,
    /// The attributes of `office:spreadsheet`.
    pub attrs: Attrs,
    /// The sheets where some formatting of blank cells, rows or columns was over the limits.
    pub formats_left: u32,
}

fn xml_error(e: impl std::fmt::Display) -> IoError {
    IoError::Xml(format!("ODS: {e}"))
}

fn invalid(msg: &str) -> IoError {
    IoError::Format(msg.into())
}

/// Reads `content.xml` into `wb`'s styles and the sheets it returns.
pub(super) fn read(xml: &[u8], wb: &mut Workbook, styles: &mut Styles) -> Result<Body, IoError> {
    let canonical = Canonical::new(NAMESPACES);
    let limits = craft_xml::Limits { max_input: crate::package::MAX_PART as usize, ..craft_xml::Limits::DEFAULT };
    if xml.len() > limits.max_input {
        return Err(IoError::TooLarge(format!("content.xml is larger than {} GB", crate::package::MAX_PART >> 30)));
    }
    let options = craft_xml::Options { doctype: Doctype::Reject, ..craft_xml::Options::canonical(&canonical).strict() }.with_limits(limits);
    let text = craft_xml::to_utf8(xml);
    let mut r = Reader {
        events: options.events(&text),
        wb,
        styles,
        cells: 0,
        repeated_cells: 0,
        repeated_text: 0,
        blanks: 0,
        formats_left: false,
        conditional: HashMap::new(),
        linked: 0,
    };
    r.document()
}

/// A small part of the package (`styles.xml`, `settings.xml`, `meta.xml`) as a tree.
pub(super) fn part(xml: &[u8]) -> Result<El, IoError> {
    let canonical = Canonical::new(NAMESPACES);
    let limits = craft_xml::Limits { max_input: MAX_STYLES, ..craft_xml::Limits::DEFAULT };
    if xml.len() > limits.max_input {
        return Err(IoError::TooLarge(format!("a part of the ODS file is larger than {} MB", MAX_STYLES >> 20)));
    }
    let options = craft_xml::Options { doctype: Doctype::Reject, ..craft_xml::Options::canonical(&canonical).strict() }.with_limits(limits);
    let text = craft_xml::to_utf8(xml);
    let mut events = options.events(&text);
    tree_of(&mut events)
}

/// The whole document `events` reads, as a tree.
fn tree_of(events: &mut Events<'_, '_>) -> Result<El, IoError> {
    let mut open: Vec<El> = vec![];
    let mut root = None;
    while let Some(e) = events.next().map_err(xml_error)? {
        match e {
            Event::Start { name, attrs } => open.push(El { name, attrs, children: vec![] }),
            Event::End { .. } => {
                if let Some(done) = open.pop() {
                    match open.last_mut() {
                        Some(parent) => parent.children.push(Node::El(done)),
                        None => root = Some(done),
                    }
                }
            }
            Event::Text(t) | Event::CData(t) => {
                if let Some(parent) = open.last_mut() {
                    parent.children.push(Node::Text(t));
                }
            }
            _ => {}
        }
    }
    root.ok_or_else(|| xml_error("the part is empty"))
}

/// The child elements of `e`, which is not needed any more.
pub(super) fn children_of(e: El) -> impl Iterator<Item = El> {
    e.children.into_iter().filter_map(|n| if let Node::El(e) = n { Some(e) } else { None })
}

struct Reader<'w, 'o, 'i> {
    events: Events<'o, 'i>,
    wb: &'w mut Workbook,
    styles: &'w mut Styles,
    cells: u64,
    repeated_cells: u64,
    repeated_text: u64,
    /// Blank cells given a style so far.
    blanks: u64,
    /// Some formatting of the sheet being read was over the limits.
    formats_left: bool,
    /// Whether each cell style met so far has conditions.
    conditional: HashMap<String, bool>,
    /// Cells given a link or note so far.
    linked: u64,
}

/// A cell of a row, before its repeats are expanded.
struct Entry {
    col: u32,
    repeat: u32,
    /// The style the cell names; without one it has its row's or column's.
    style: Option<StyleId>,
    /// The format its value's type shows where that style has none.
    typed: Option<&'static str>,
    cell: Option<Cell>,
    /// The text's runs: characters, and the text style they name.
    runs: Vec<(u32, Option<String>)>,
    formula: Option<String>,
    array: Option<(u32, u32)>,
    unread: bool,
    /// Bytes of text one copy holds.
    text: u64,
    width: u32,
    height: u32,
    /// The links the text holds: address and title.
    links: Vec<(String, Option<String>)>,
    note: Option<Comment>,
    validation: Option<String>,
    /// The style it names, when that has conditions.
    conditional: Option<String>,
    drawings: Vec<El>,
}

impl Reader<'_, '_, '_> {
    fn next(&mut self) -> Result<Option<Event>, IoError> {
        self.events.next().map_err(xml_error)
    }

    /// The next child element of the element being read, or `None` at its end.
    fn child(&mut self) -> Result<Option<(String, Attrs)>, IoError> {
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
    fn tree(&mut self, name: String, attrs: Attrs) -> Result<El, IoError> {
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
                if matches!(name.as_str(), "office:font-face-decls" | "office:automatic-styles") {
                    let el = self.tree(name, vec![])?;
                    self.styles.add(&el);
                } else {
                    self.skip()?;
                }
                continue;
            }
            while let Some((name, attrs)) = self.child()? {
                if name != "office:spreadsheet" {
                    self.skip()?;
                } else if body.is_some() {
                    return Err(xml_error("multiple spreadsheets in one document"));
                } else {
                    body = Some(self.spreadsheet(attrs)?);
                }
            }
        }
        // What follows the root is read too: a second root or a stray tag is an error.
        while self.next()?.is_some() {}
        let body = body.ok_or_else(|| xml_error("incomplete ODS document"))?;
        if body.tables.is_empty() { Err(invalid("the spreadsheet has no tables")) } else { Ok(body) }
    }

    fn spreadsheet(&mut self, attrs: Attrs) -> Result<Body, IoError> {
        let mut body = Body { tables: vec![], parts: vec![], attrs, formats_left: 0 };
        while let Some((name, attrs)) = self.child()? {
            if name == "table:table" {
                if body.tables.len() >= MAX_SHEETS {
                    return Err(IoError::TooLarge(format!("ODS contains more than {MAX_SHEETS} sheets")));
                }
                let table = self.table(attrs)?;
                body.formats_left += u32::from(std::mem::take(&mut self.formats_left));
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

    fn table(&mut self, attrs: Attrs) -> Result<Table, IoError> {
        let name = attr(&attrs, "table:name").unwrap_or_default().to_string();
        let mut t = Table {
            sheet: Sheet::new(""),
            name,
            attrs,
            formulas: vec![],
            unread_values: 0,
            parts: vec![],
            links: vec![],
            links_left: 0,
            validated: Areas::default(),
            conditional: Areas::default(),
            drawings: vec![],
            forms: vec![],
        };
        // The columns whose default style has conditions.
        let mut conditional: Vec<(u32, u32, String)> = vec![];
        let (mut rows, mut cols) = (Lines::rows(), Lines::cols());
        // The groups open inside the table: whether of rows, whether an outline group, whether shown.
        let mut groups: Vec<(bool, bool, bool)> = vec![];
        loop {
            let Some((name, attrs)) = self.child()? else {
                let Some((row, outline, shown)) = groups.pop() else { break };
                if outline {
                    if row { &mut rows } else { &mut cols }.close(shown);
                }
                continue;
            };
            let shown = attr(&attrs, "table:display") != Some("false");
            match name.as_str() {
                "table:table-row-group" => {
                    rows.open();
                    groups.push((true, true, shown));
                }
                "table:table-column-group" => {
                    cols.open();
                    groups.push((false, true, shown));
                }
                "table:table-header-rows" => {
                    groups.push((true, false, true));
                }
                "table:table-header-columns" => {
                    groups.push((false, false, true));
                }
                "table:table-rows" | "table:table-columns" => groups.push((name == "table:table-rows", false, true)),
                "table:table-column" => {
                    let el = self.tree(name, attrs)?;
                    let run = self.line(&el, false, "table:number-columns-repeated")?;
                    if let Some(name) = self.conditional(&el, "table:default-cell-style-name") {
                        conditional.push((cols.end(), cols.end().saturating_add(run.count - 1), name));
                    }
                    cols.push(run, groups.iter().any(|(row, outline, _)| !row && !outline));
                }
                "table:table-row" => {
                    let el = self.tree(name, attrs)?;
                    let mut run = self.line(&el, true, "table:number-rows-repeated")?;
                    self.row(&mut t, &cols, &conditional, rows.end(), &mut run, &el)?;
                    rows.push(run, groups.iter().any(|(row, outline, _)| *row && !outline));
                }
                _ => {
                    let el = self.tree(name, attrs)?;
                    match el.name.as_str() {
                        "table:shapes" => t.drawings.extend(children_of(el).map(|el| Drawing { el, cell: None })),
                        "office:forms" => t.forms.push(el),
                        _ => t.parts.push(el),
                    }
                }
            }
        }
        t.sheet.print.title_rows = rows.header;
        t.sheet.print.title_cols = cols.header;
        t.sheet.print.row_breaks = std::mem::take(&mut rows.breaks);
        t.sheet.print.col_breaks = std::mem::take(&mut cols.breaks);
        self.formats_left |= cols.apply(&mut t.sheet) | rows.apply(&mut t.sheet);
        self.merged_borders(&mut t.sheet);
        if let Some(name) = attr(&t.attrs, "table:style-name") {
            self.styles.table(name, &mut t.sheet);
        }
        Ok(t)
    }

    /// A column or row element as a run of columns or rows.
    fn line(&mut self, el: &El, row: bool, repeat: &str) -> Result<Run, IoError> {
        let line = el.attr("table:style-name").map(|n| self.styles.line(row, n)).unwrap_or_default();
        let style = el.attr("table:default-cell-style-name").map(|n| self.styles.cell(self.wb, n));
        Ok(Run {
            count: count(el, repeat, u32::MAX)?,
            line,
            hidden: matches!(el.attr("table:visibility"), Some("collapse" | "filter")),
            style,
            ..Run::default()
        })
    }

    /// Reads a row element into the cells of the rows `run` stands for, from `first`.
    fn row(&mut self, t: &mut Table, cols: &Lines, conditional: &[(u32, u32, String)], first: u32, run: &mut Run, el: &El) -> Result<(), IoError> {
        let mut col = 0u32;
        let mut entries: Vec<Entry> = vec![];
        let mut content = false;
        for c in el.elements() {
            let covered = match c.name.as_str() {
                "table:table-cell" => false,
                "table:covered-table-cell" => true,
                _ => continue,
            };
            let mut e = self.cell(c, covered, col)?;
            // Writers with larger sheets pad to their own edge: blank padding past ours is clipped.
            let holds = e.cell.is_some() || e.width > 1 || e.height > 1;
            let end = col.checked_add(e.repeat).filter(|n| *n <= MAX_COLS);
            if end.is_none() && holds {
                return Err(IoError::TooLarge("a row is wider than the grid".into()));
            }
            let end = end.unwrap_or(MAX_COLS);
            e.repeat = end - col;
            col = end;
            if holds {
                // Refused as it is read: a later row could hold any number of them.
                self.charge(&e, u64::from(e.repeat).saturating_sub(1))?;
                content = true;
            }
            if holds || e.repeat > 0 {
                entries.push(e);
            }
        }
        let end = first.checked_add(run.count).filter(|n| *n <= MAX_ROWS);
        if end.is_none() && content {
            return Err(IoError::TooLarge("the sheet is taller than the grid".into()));
        }
        let end = end.unwrap_or(MAX_ROWS);
        self.features(t, conditional, &mut entries, first, end, el)?;
        // A blank stretch to the sheet's edge has the row's format; any other default the row
        // states is that of its cells.
        let default = run.style.take();
        for e in &mut entries {
            e.style = e.style.or(default);
        }
        run.style = entries
            .iter()
            .rfind(|e| e.cell.is_none() && e.repeat >= ROW_WIDE)
            .and_then(|e| e.style.filter(|own| (e.col..e.col + e.repeat).any(|c| cols.style_at(c) != *own)));
        for e in entries {
            if e.cell.is_some() || e.width > 1 || e.height > 1 {
                self.place(t, cols, e, first, end)?;
            } else {
                self.blank(t, cols, run.style, &e, first, end);
            }
        }
        Ok(())
    }

    /// What a row's cells have besides content and format: links, notes and rules.
    fn features(
        &mut self,
        t: &mut Table,
        columns: &[(u32, u32, String)],
        entries: &mut [Entry],
        first: u32,
        end: u32,
        el: &El,
    ) -> Result<(), IoError> {
        if end <= first {
            return Ok(());
        }
        let default = self.conditional(el, "table:default-cell-style-name");
        let across = |from: u32, to: u32| RangeRef::new(CellRef::new(first, from), CellRef::new(end - 1, to));
        // Neighbours that name the same are one range.
        let mut validated: Option<(u32, u32, String)> = None;
        let mut conditional: Option<(u32, u32, String)> = None;
        let join = |open: &mut Option<(u32, u32, String)>, areas: &mut Areas, from: u32, to: u32, name: &str| match open {
            Some((_, last, n)) if *last + 1 == from && n == name => *last = to,
            _ => {
                if let Some((from, to, name)) = open.replace((from, to, name.to_string())) {
                    areas.add(&name, across(from, to));
                }
            }
        };
        for e in entries.iter_mut().filter(|e| e.repeat > 0) {
            let last = e.col + e.repeat - 1;
            if let Some(name) = &e.validation {
                join(&mut validated, &mut t.validated, e.col, last, name);
            }
            if let Some(name) = e.conditional.as_ref().or(default.as_ref().filter(|_| e.style.is_none())) {
                join(&mut conditional, &mut t.conditional, e.col, last, name);
            } else if e.style.is_none() {
                for (a, b, name) in columns.iter().filter(|(a, b, _)| *a <= last && *b >= e.col) {
                    join(&mut conditional, &mut t.conditional, e.col.max(*a), last.min(*b), name);
                }
            }
            // One in a cell that repeats is only in the first.
            let cell = Some(CellRef::new(first, e.col));
            t.drawings.extend(e.drawings.drain(..).map(|el| Drawing { el, cell }));
            if e.links.is_empty() && e.note.is_none() {
                continue;
            }
            self.linked = self.linked.saturating_add(u64::from(e.repeat).saturating_mul(u64::from(end - first)));
            if self.linked > MAX_LINKED {
                return Err(IoError::TooLarge(format!("the document has more than {MAX_LINKED} cells with links or notes")));
            }
            t.links_left += (e.links.len() as u32).saturating_sub(1);
            if let Some((href, title)) = e.links.drain(..).next() {
                t.links.push(Link { range: across(e.col, last), href, title });
            }
            if let Some(note) = e.note.take() {
                for at in across(e.col, last).iter() {
                    t.sheet.comments.insert(at, note.clone());
                }
            }
        }
        for (open, areas) in [(validated, &mut t.validated), (conditional, &mut t.conditional)] {
            if let Some((from, to, name)) = open {
                areas.add(&name, across(from, to));
            }
        }
        Ok(())
    }

    /// The style `el` names in `attr`, when it has conditions.
    fn conditional(&mut self, el: &El, attr: &str) -> Option<String> {
        let name = el.attr(attr)?;
        let has = match self.conditional.get(name) {
            Some(has) => *has,
            None => {
                let has = !self.styles.conditions(name).is_empty();
                self.conditional.insert(name.to_string(), has);
                has
            }
        };
        has.then(|| name.to_string())
    }

    /// Gives the blank cells of `e` their style where their row or column would show another.
    fn blank(&mut self, t: &mut Table, cols: &Lines, row_style: Option<StyleId>, e: &Entry, first: u32, end: u32) {
        if e.style.is_none() && row_style.is_none() {
            return;
        }
        let mut wanted: Vec<(u32, StyleId)> = vec![];
        for c in e.col..e.col + e.repeat {
            let inherited = cols.style_at(c);
            let style = e.style.unwrap_or(inherited);
            // A blank cell of the Normal style can't be told from none.
            if style != row_style.unwrap_or(inherited) && style != StyleId::DEFAULT {
                wanted.push((c, style));
            }
        }
        let n = u64::from(end.saturating_sub(first)).saturating_mul(wanted.len() as u64);
        if n > MAX_STYLED_BLANKS - self.blanks {
            self.formats_left = true;
            return;
        }
        self.blanks += n;
        for r in first..end {
            for (c, style) in &wanted {
                t.sheet.cells.set(CellRef::new(r, *c), Cell::styled(Value::Empty, *style));
            }
        }
    }

    /// The file gives a merged cell's borders to its first cell; the model takes each edge from
    /// the cells along it, as Excel writes them.
    fn merged_borders(&mut self, sheet: &mut Sheet) {
        for m in sheet.merges.clone() {
            let (rows, cols) = (m.end.row - m.start.row, m.end.col - m.start.col);
            let edge = 2 * (u64::from(rows) + u64::from(cols));
            let own = sheet.style_id(m.start);
            let borders = self.wb.styles.get(own).borders;
            if edge > MAX_STYLED_BLANKS - self.blanks {
                self.formats_left = true;
                continue;
            }
            self.blanks += edge;
            let across = (m.start.col..=m.end.col).flat_map(|c| [CellRef::new(m.start.row, c), CellRef::new(m.end.row, c)]);
            let down = (m.start.row..=m.end.row).flat_map(|r| [CellRef::new(r, m.start.col), CellRef::new(r, m.end.col)]);
            for at in across.chain(down) {
                let mut b = borders;
                if at != m.start {
                    (b.diag_down, b.diag_up) = Default::default();
                }
                for (line, on) in [
                    (&mut b.left, at.col == m.start.col),
                    (&mut b.right, at.col == m.end.col),
                    (&mut b.top, at.row == m.start.row),
                    (&mut b.bottom, at.row == m.end.row),
                ] {
                    if !on {
                        *line = Default::default();
                    }
                }
                let has = sheet.style_id(at);
                if self.wb.styles.get(has).borders == b {
                    continue;
                }
                let style = self.wb.styles.derive(own, |s| s.borders = b);
                match sheet.cells.get_mut(at) {
                    Some(cell) => cell.style = style,
                    None => sheet.cells.set(at, Cell::styled(Value::Empty, style)),
                }
            }
        }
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
    fn place(&mut self, t: &mut Table, cols: &Lines, e: Entry, first: u32, end: u32) -> Result<(), IoError> {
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
        let mut runs: Option<(StyleId, Option<Arc<RichText>>)> = None;
        for r in first..end {
            for c in e.col..e.col + e.repeat {
                let at = CellRef::new(r, c);
                if merged {
                    t.sheet.merges.push(RangeRef::new(at, CellRef::new(r + e.height - 1, c + e.width - 1)));
                }
                let mut style = e.style.unwrap_or_else(|| cols.style_at(c));
                if let Some(code) = e.typed {
                    style = self.styles.typed(self.wb, style, code);
                }
                let mut cell = e.cell.clone().unwrap_or_default();
                cell.style = style;
                if e.formula.is_none()
                    && !e.runs.is_empty()
                    && let Value::Text(text) = &cell.value
                {
                    if runs.as_ref().is_none_or(|(of, _)| *of != style) {
                        runs = Some((style, self.rich(text, &e.runs, style)));
                    }
                    cell.rich = runs.as_ref().and_then(|(_, r)| r.clone());
                }
                if e.cell.is_none() {
                    t.sheet.cells.set(at, cell);
                    continue;
                }
                t.unread_values += u32::from(e.unread);
                if let Some(text) = &e.formula {
                    t.formulas.push(Pending { at, text: text.clone(), array: e.array });
                }
                t.sheet.cells.set(at, cell);
            }
        }
        Ok(())
    }

    /// The runs of a text whose fonts are not all the cell's.
    fn rich(&mut self, text: &Arc<str>, runs: &[(u32, Option<String>)], style: StyleId) -> Option<Arc<RichText>> {
        let mut out: Vec<TextRun> = vec![];
        for (len, name) in runs {
            let font = name.as_deref().and_then(|n| self.styles.run(self.wb, style, n));
            match out.last_mut() {
                Some(last) if last.font == font => last.len += len,
                _ => out.push(TextRun { len: *len, font, source: None }),
            }
        }
        RichText::new(text.clone(), out).map(Arc::new)
    }

    /// One `table:table-cell` or `table:covered-table-cell`.
    fn cell(&mut self, el: &El, covered: bool, col: u32) -> Result<Entry, IoError> {
        let mut text = CellText::default();
        for p in el.elements().filter(|e| matches!(e.name.as_str(), "text:p" | "text:h")) {
            text.paragraph(p)?;
        }
        let (mut note, mut drawings) = (None, vec![]);
        for e in el.elements() {
            if e.name == "office:annotation" {
                note = Some(note_of(e)?);
                // Its box is placed with the drawings.
                drawings.push(El { children: vec![], ..e.clone() });
            } else if e.name.starts_with("draw:") || e.name.starts_with("dr3d:") {
                drawings.push(e.clone());
            }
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
            Cell::value(value)
        });
        // What repeats of this cell copy.
        let bytes = text.out.len() + formula.as_ref().map_or(0, String::len) + raw.value.map_or(0, str::len);
        let runs = if text.runs.iter().any(|(_, style)| style.is_some()) { text.runs } else { vec![] };
        Ok(Entry {
            col,
            repeat: count(el, "table:number-columns-repeated", u32::MAX)?,
            style: el.attr("table:style-name").map(|n| self.styles.cell(self.wb, n)),
            typed: if cell.is_some() { typed_format(&raw) } else { None },
            cell,
            runs,
            formula,
            array,
            unread,
            text: bytes as u64,
            width,
            height,
            links: text.links,
            note,
            validation: el.attr("table:content-validation-name").map(str::to_string),
            conditional: self.conditional(el, "table:style-name"),
            drawings,
        })
    }
}

/// What a value of its type shows in a cell without a number format.
fn typed_format(raw: &Raw<'_>) -> Option<&'static str> {
    Some(match raw.kind {
        Kind::Date if raw.value.and_then(date_serial).is_some_and(|(_, time)| time) => "yyyy-mm-dd hh:mm:ss.000",
        Kind::Date => "yyyy-mm-dd",
        Kind::Time => "[h]:mm:ss.000",
        Kind::Percentage => "0.00%",
        Kind::Currency => "#,##0.00",
        _ => return None,
    })
}

/// A note, of its author and text.
fn note_of(e: &El) -> Result<Comment, IoError> {
    let mut text = CellText::default();
    for p in e.elements() {
        match p.name.as_str() {
            "text:p" | "text:h" => text.paragraph(p)?,
            "text:list" => {
                for p in p.elements().flat_map(|item| item.children("text:p")) {
                    text.paragraph(p)?;
                }
            }
            _ => {}
        }
    }
    Ok(Comment {
        uid: Default::default(),
        author: e.child("dc:creator").map(|e| e.text().into_owned()).unwrap_or_default(),
        text: text.out,
        replies: vec![],
        other_threads: vec![],
        threaded: false,
        resolved: false,
        visible: e.attr("office:display") == Some("true"),
        dates: vec![],
        note_box: None,
        preserved_note_text: None,
    })
}

/// A paragraph's text.
pub(super) fn plain_text(p: &El) -> String {
    let mut text = CellText::default();
    // One over the limit is cut there.
    let _ = text.paragraph(p);
    text.out
}

/// The parts of a paragraph's text, each with the text style it names.
pub(super) fn runs(p: &El) -> Vec<(String, Option<String>)> {
    let mut text = CellText::default();
    let _ = text.paragraph(p);
    let mut chars = text.out.chars();
    text.runs.into_iter().map(|(n, style)| (chars.by_ref().take(n as usize).collect(), style)).collect()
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
    /// It is the text of a link, where LibreOffice writes the line breaks as they are.
    linked: bool,
    /// Characters and the text style they name.
    runs: Vec<(u32, Option<String>)>,
    /// The text style of the span being read.
    style: Option<String>,
    /// The links' addresses and titles.
    links: Vec<(String, Option<String>)>,
}

impl CellText {
    fn paragraph(&mut self, p: &El) -> Result<(), IoError> {
        if self.paragraphs > 0 {
            // The break belongs to the run it ends.
            self.style = self.runs.last().and_then(|(_, style)| style.clone());
            self.push("\n")?;
            self.style = None;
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
                    "text:span" => {
                        let outer = self.style.clone();
                        if let Some(name) = e.attr("text:style-name") {
                            self.style = Some(name.to_string());
                        }
                        self.inline(e)?;
                        self.style = outer;
                    }
                    "text:a" => {
                        let same = |h: &&str| self.links.last().is_some_and(|(last, _)| last == h);
                        if let Some(href) = e.attr("xlink:href").filter(|h| !h.is_empty() && h.len() <= MAX_LINK && !same(h)) {
                            self.links.push((href.to_string(), e.attr("office:title").filter(|t| !t.is_empty()).map(str::to_string)));
                        }
                        let outer = std::mem::replace(&mut self.linked, true);
                        self.inline(e)?;
                        self.linked = outer;
                    }
                    // Fields hold the text they show.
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
            if self.linked && blank.contains('\n') {
                self.exact(&blank.replace(['\r', '\t'], ""))?;
            } else if blank.contains(['\t', '\n', '\r']) {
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
        let len = s.chars().count() as u32;
        match self.runs.last_mut() {
            Some((n, style)) if *style == self.style => *n += len,
            _ => self.runs.push((len, self.style.clone())),
        }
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
