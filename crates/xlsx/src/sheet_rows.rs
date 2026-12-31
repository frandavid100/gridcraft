//! The rows of a worksheet part read straight from its text. `craft-xlsx` builds a tree of every
//! row before it reads it, which is most of the time a large sheet takes to open. This reader takes
//! only what programs write, spelled the ordinary way, and gives up on anything else (a comment, an
//! entity of its own, an element it doesn't expect, a damaged row): [`split`] then says `None` and
//! the part goes through `craft-xlsx` whole, so that there is one answer to every oddity.
//!
//! The rows are read in stretches, several at once: a row says nothing about another but, when it
//! has no number of its own, that it goes after it.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::sync_channel;

use craft_xlsx::{Cell, CellError, CellFormula, CellRef, CellValue, FormulaKind, Range, Row, StringItem, decode_xstring};
use gridcraft_core::{MAX_COLS, MAX_ROWS};

use crate::fmla::FileFormula;

/// A row element with more cells than this (it repeats columns) is left to `craft-xlsx`.
const MAX_ROW_CELLS: usize = 2 * MAX_COLS as usize;
/// Most attributes read on the tag of a row, of a cell and of a formula.
const ROW_ATTRS: usize = 32;
const CELL_ATTRS: usize = 8;
const FORMULA_ATTRS: usize = 16;
/// About how long a stretch of rows is.
const STRETCH: usize = 64 * 1024;
/// The attributes this reader gives a meaning.
const READ: &[&str] = &["r", "ht", "customHeight", "hidden", "outlineLevel", "collapsed", "s", "customFormat", "t", "vm", "cm", "ph", "si", "ref"];

/// A worksheet part whose rows [`Rows`] reads.
pub struct Split<'a> {
    /// The part with an empty `sheetData`.
    pub shell: Vec<u8>,
    /// What `sheetData` holds, in stretches of whole rows.
    stretches: Vec<&'a str>,
    /// The namespace prefix of the part's elements with its colon, mostly none.
    prefix: &'a str,
    /// Cells in all the rows.
    pub cells: u64,
    /// The rows without a height, and whether each is [`marked`].
    pub unsized_rows: Vec<(u32, bool)>,
    /// Some row is.
    pub marked: bool,
}

/// Whether the row has the mark Excel writes on each one since 2010.
pub fn marked(row: &Row) -> bool {
    row.attrs.iter().any(|(name, _)| name.ends_with("dyDescent"))
}

/// `part` split into its rows and the rest, when every row can be read here.
pub fn split(part: &[u8]) -> Option<Split<'_>> {
    let text = std::str::from_utf8(part).ok()?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // Comments, CDATA and document types.
    if text.contains("<!") {
        return None;
    }
    let at = text.find("sheetData>")?;
    let head = text.get(..at)?;
    let open = head.rfind('<')?;
    let prefix = head.get(open + 1..)?;
    let named = prefix.is_empty() || prefix.strip_suffix(':').is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric()));
    if !named {
        return None;
    }
    let rest = text.get(at + "sheetData>".len()..)?;
    let end = rest.rfind("sheetData>")?;
    let data = rest.get(..end)?.strip_suffix(prefix)?.strip_suffix("</")?;
    // The root is spelled with the same prefix, so in the same namespace.
    head.get(..head.find("worksheet")?)?.strip_suffix(prefix)?.strip_suffix('<')?;
    // A row that goes after one of another stretch: all of them as one.
    let mut found = checked(cut(data, prefix), prefix).or_else(|| checked(vec![data], prefix))?;
    let after = rest.get(end + "sheetData>".len()..)?;
    found.shell = [head.get(..open)?, "<", prefix, "sheetData/>", after].concat().into_bytes();
    Some(found)
}

/// `data` cut before some of its rows. A `<` is always a tag's here: [`attrs`] takes none.
fn cut<'a>(data: &'a str, prefix: &str) -> Vec<&'a str> {
    let open = format!("<{prefix}row");
    let (mut found, mut rest) = (vec![], data);
    while rest.len() > 2 * STRETCH {
        let from = (STRETCH..STRETCH + 4).find(|i| rest.is_char_boundary(*i)).unwrap_or(STRETCH);
        let next = rest.get(from..).and_then(|r| {
            r.match_indices(&open)
                .map(|(i, _)| from + i)
                .find(|i| rest.as_bytes().get(i + open.len()).is_some_and(|b| space(*b) || matches!(b, b'>' | b'/')))
        });
        let Some((stretch, after)) = next.and_then(|at| rest.split_at_checked(at)) else { break };
        found.push(stretch);
        rest = after;
    }
    found.push(rest);
    found
}

/// The stretches once every row in them is read, `None` when one is for `craft-xlsx`.
fn checked<'a>(stretches: Vec<&'a str>, prefix: &'a str) -> Option<Split<'a>> {
    let mut found = Split { shell: vec![], stretches, prefix, cells: 0, unsized_rows: vec![], marked: false };
    let next = AtomicUsize::new(0);
    // Those a thread takes, with their places, until none is left.
    let some = || {
        let mut out = vec![];
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(mut rows) = found.rows(i) else { return Some(out) };
            rows.check = true;
            let (mut cells, mut unsized_rows, mut any_marked, mut row) = (0, vec![], false, Row::default());
            while rows.next(&mut row).or_else(|| {
                next.store(found.stretches.len(), Ordering::Relaxed);
                None
            })? {
                cells += row.cells.len() as u64;
                let marked = marked(&row);
                any_marked |= marked;
                if row.height.is_none() {
                    unsized_rows.push((row.index, marked));
                }
            }
            out.push((i, cells, unsized_rows, any_marked));
        }
    };
    let mut parts = std::thread::scope(|scope| {
        let others: Vec<_> = (1..threads().min(found.stretches.len())).filter_map(|_| spawn(scope, some)).collect();
        let mine = some();
        // Joined all, whatever the first says.
        let others: Vec<_> = others.into_iter().map(|t| t.join().unwrap_or(None)).collect();
        let mut parts = mine?;
        for other in others {
            parts.extend(other?);
        }
        Some(parts)
    })?;
    parts.sort_unstable_by_key(|(i, ..)| *i);
    // One that a thread left when another gave up.
    if parts.len() != found.stretches.len() {
        return None;
    }
    for (_, cells, unsized_rows, marked) in parts {
        found.cells += cells;
        found.unsized_rows.extend(unsized_rows);
        found.marked |= marked;
    }
    Some(found)
}

/// How many threads read a sheet.
fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().min(8))
}

/// A thread with the stack of the first one: formulas nest. `None` when the system gives no more.
fn spawn<'s, T: Send + 's>(
    scope: &'s std::thread::Scope<'s, '_>,
    run: impl FnOnce() -> T + Send + 's,
) -> Option<std::thread::ScopedJoinHandle<'s, T>> {
    std::thread::Builder::new().name("rows".into()).stack_size(8 * 1024 * 1024).spawn_scoped(scope, run).ok()
}

/// The text of the formula a cell has, when it has any.
pub fn formula_text(cell: &Cell) -> Option<&str> {
    cell.formula.as_ref().map(|f| f.text.trim()).filter(|text| !text.is_empty())
}

/// A stretch read: its rows, and what the formulas in them say, in order.
type Read = (Vec<Row>, Vec<FileFormula>);

impl<'a> Split<'a> {
    fn rows(&self, stretch: usize) -> Option<Rows<'a>> {
        // Only the first one knows which row it starts at.
        let rest = *self.stretches.get(stretch)?;
        Some(Rows { rest, prefix: self.prefix, next_row: (stretch == 0).then_some(0), check: false })
    }

    fn read(&self, stretch: usize) -> Read {
        let (mut read, mut formulas, mut row) = (vec![], vec![], Row::default());
        if let Some(mut rows) = self.rows(stretch) {
            while rows.next(&mut row) == Some(true) {
                formulas.extend(row.cells.iter().filter_map(formula_text).map(FileFormula::read));
                // The next one likely has as many cells.
                let next = Row { cells: Vec::with_capacity(row.cells.len()), ..Row::default() };
                read.push(std::mem::replace(&mut row, next));
            }
        }
        (read, formulas)
    }

    /// Gives every row, in order, with what the formulas of its stretch that are still to come say.
    pub fn each<E>(&self, mut each: impl FnMut(&Row, &mut std::vec::IntoIter<FileFormula>) -> Result<(), E>) -> Result<(), E> {
        let mut take = |(rows, formulas): Read| {
            let mut formulas = formulas.into_iter();
            rows.iter().try_for_each(|row| each(row, &mut formulas))
        };
        // One thread takes what the others read.
        let count = (threads() - 1).min(self.stretches.len());
        if self.stretches.len() < 3 || count == 0 {
            return (0..self.stretches.len()).try_for_each(|i| take(self.read(i)));
        }
        std::thread::scope(|scope| {
            // Each reads one in `count`, and waits when it is ahead.
            let readers: Vec<_> = (0..count)
                .map(|first| {
                    let (send, receive) = sync_channel(1);
                    let run = move || (first..self.stretches.len()).step_by(count).try_for_each(|i| send.send(self.read(i)));
                    spawn(scope, run).map(|_| receive)
                })
                .collect();
            for i in 0..self.stretches.len() {
                let read = readers.get(i % count).and_then(Option::as_ref).and_then(|r| r.recv().ok());
                take(read.unwrap_or_else(|| self.read(i)))?;
            }
            Ok(())
        })
    }
}

/// Reads one row after another. See [`Split::rows`].
pub struct Rows<'a> {
    rest: &'a str,
    prefix: &'a str,
    /// Where a row without a number goes, when that is known.
    next_row: Option<u32>,
    /// Only to know that they can be read: leaves out the texts.
    check: bool,
}

/// The attributes of a tag, with those in a namespace of their own by their whole name.
type Attrs<'a, const MAX: usize> = ([(&'a str, &'a str); MAX], usize);

struct Tag<'a> {
    name: &'a str,
    attrs: &'a str,
    /// `<a/>`.
    empty: bool,
}

fn space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

fn attrs<const MAX: usize>(text: &str) -> Option<Attrs<'_, MAX>> {
    let mut found = ([("", ""); MAX], 0);
    let mut rest = text.trim_ascii_start();
    while !rest.is_empty() {
        let (name, after) = rest.split_once('=')?;
        let quote = *after.as_bytes().first().filter(|q| matches!(q, b'"' | b'\''))?;
        let after = after.get(1..)?;
        let end = after.bytes().position(|b| b == quote)?;
        let value = after.get(..end)?;
        // An escaped value, or one with white space that isn't a space, reads as another text.
        if value.bytes().any(|b| matches!(b, b'&' | b'<' | b'\t' | b'\r' | b'\n')) || name.bytes().any(space) || name.starts_with("xmlns") {
            return None;
        }
        let (list, n) = &mut found;
        // One that is there twice, or that could be spelled two ways.
        let named = |k: &str| k == name || name.split_once(':').is_some_and(|(_, local)| k == local);
        if name.is_empty() || list.iter().take(*n).any(|(k, _)| named(k)) || name.contains(':') && READ.iter().any(|k| named(k)) {
            return None;
        }
        *list.get_mut(*n)? = (name, value);
        *n += 1;
        let next = after.get(end + 1..)?;
        rest = next.trim_ascii_start();
        // Attributes are apart.
        if !rest.is_empty() && rest.len() == next.len() {
            return None;
        }
    }
    Some(found)
}

impl<'a> Rows<'a> {
    /// The tag that opens or closes next, past white space. Text before it is something this
    /// reader doesn't expect.
    fn tag(&mut self) -> Option<Tag<'a>> {
        let rest = self.rest.trim_ascii_start().strip_prefix('<')?;
        // A `>` in an attribute's value ends the tag early, which `attrs` refuses.
        let end = rest.bytes().position(|b| b == b'>')?;
        let inside = rest.get(..end)?;
        self.rest = rest.get(end + 1..)?;
        let (inside, empty) = inside.strip_suffix('/').map_or((inside, false), |i| (i, true));
        let cut = inside.bytes().position(space).unwrap_or(inside.len());
        let (name, attrs) = inside.split_at_checked(cut)?;
        Some(Tag { name, attrs, empty })
    }

    /// Whether `name` is `local` with the part's prefix.
    fn is(&self, name: &str, local: &str) -> bool {
        name.strip_prefix(self.prefix) == Some(local)
    }

    /// Whether `name` closes `local`.
    fn closes(&self, tag: &Tag<'_>, local: &str) -> bool {
        !tag.empty && tag.attrs.trim_ascii().is_empty() && tag.name.strip_prefix('/').is_some_and(|n| self.is(n, local))
    }

    /// The text up to the tag that closes `local`, past which it leaves the reader.
    fn text(&mut self, tag: &Tag<'_>, local: &str) -> Option<&'a str> {
        if tag.empty {
            return Some("");
        }
        let end = self.rest.bytes().position(|b| b == b'<')?;
        let text = self.rest.get(..end)?;
        self.rest = self.rest.get(end..)?;
        let close = self.tag()?;
        (self.closes(&close, local) && !text.contains('\r')).then_some(text)
    }

    /// Reads the next row into `row`: `Some(false)` after the last one, `None` when it is something
    /// for `craft-xlsx`.
    pub fn next(&mut self, row: &mut Row) -> Option<bool> {
        if self.rest.trim_ascii_start().is_empty() {
            return Some(false);
        }
        let tag = self.tag()?;
        if !self.is(tag.name, "row") {
            return None;
        }
        let mut cells = std::mem::take(&mut row.cells);
        cells.clear();
        *row = Row { cells, ..Row::default() };
        let (list, n) = attrs::<ROW_ATTRS>(tag.attrs)?;
        let mut index = None;
        let (mut style, mut formatted) = (None, false);
        for &(name, value) in list.iter().take(n) {
            match name {
                "r" => index = Some(number(value)?),
                "ht" => row.height = craft_xml::value::to_f64(value),
                "customHeight" => row.custom_height = flag(value),
                "hidden" => row.hidden = flag(value),
                "outlineLevel" => row.outline_level = craft_xml::value::to_u32(value).unwrap_or(0).min(7) as u8,
                "collapsed" => row.collapsed = flag(value),
                "s" => style = craft_xml::value::to_u32(value),
                "customFormat" => formatted = flag(value),
                "spans" => {}
                // Only its name says something to GridCraft.
                _ => row.attrs.push((name.to_string(), String::new())),
            }
        }
        row.style = style.filter(|_| formatted);
        row.index = match index {
            Some(r) => r.checked_sub(1)?,
            None => self.next_row?,
        };
        if row.index >= MAX_ROWS {
            return None;
        }
        self.next_row = Some(row.index + 1);
        if tag.empty {
            return Some(true);
        }
        let mut next_col = 0;
        loop {
            let tag = self.tag()?;
            if self.closes(&tag, "row") {
                return Some(true);
            }
            if !self.is(tag.name, "c") || row.cells.len() >= MAX_ROW_CELLS {
                return None;
            }
            let cell = self.cell(&tag, row.index, next_col)?;
            next_col = cell.at.col + 1;
            row.cells.push(cell);
        }
    }

    fn cell(&mut self, tag: &Tag<'_>, row: u32, next_col: u32) -> Option<Cell> {
        let mut cell = Cell::default();
        let mut at = None;
        let mut kind = "n";
        let (list, n) = attrs::<CELL_ATTRS>(tag.attrs)?;
        for &(name, value) in list.iter().take(n) {
            match name {
                "r" => at = Some(address(value).or_else(|| CellRef::parse(value.trim()))?),
                "s" => cell.style = craft_xml::value::to_u32(value).unwrap_or(0),
                "t" => kind = value,
                "vm" => cell.value_metadata = craft_xml::value::to_u32(value),
                "cm" => cell.cell_metadata = craft_xml::value::to_u32(value),
                "ph" => cell.phonetic = flag(value),
                _ => {}
            }
        }
        cell.at = match at {
            Some(at) => at,
            None if next_col < MAX_COLS => CellRef::new(row, next_col),
            None => return None,
        };
        let (mut value, mut inline) = (None, None);
        while !tag.empty {
            let child = self.tag()?;
            if self.closes(&child, "c") {
                break;
            }
            if self.is(child.name, "v") && value.is_none() {
                value = Some(self.text(&child, "v")?);
            } else if self.is(child.name, "f") && cell.formula.is_none() {
                cell.formula = Some(self.formula(&child)?);
            } else if self.is(child.name, "is") && inline.is_none() && !child.empty {
                // One plain text: formats and phonetic readings are for `craft-xlsx`.
                let text = self.tag()?;
                if !self.is(text.name, "t") {
                    return None;
                }
                inline = Some(StringItem::plain(&decode_xstring(&unescape(self.text(&text, "t")?)?)));
                let close = self.tag()?;
                if !self.closes(&close, "is") {
                    return None;
                }
            } else {
                return None;
            }
        }
        // Only text has references.
        if value.is_some_and(|v| v.contains('&')) && !matches!(kind, "str" | "inlineStr" | "d") {
            return None;
        }
        cell.value = match (kind, value) {
            ("inlineStr", _) if inline.is_some() => CellValue::Inline(inline?),
            (_, None) => CellValue::Empty,
            ("s", Some(v)) => CellValue::Shared(number(v)?),
            ("str" | "inlineStr", Some(v)) if self.check => {
                unescape(v)?;
                CellValue::Empty
            }
            ("str" | "inlineStr", Some(v)) => CellValue::Text(decode_xstring(&unescape(v)?).into()),
            ("b", Some(v)) => CellValue::Bool(matches!(v.trim(), "1" | "true" | "TRUE")),
            ("e", Some(v)) => CellValue::Error(CellError::parse(v.trim()).unwrap_or(CellError::Value)),
            ("d", Some(v)) => match unescape(v)?.trim() {
                "" => CellValue::Empty,
                d => CellValue::Date(d.to_string()),
            },
            (_, Some(v)) => match v.trim() {
                "" => CellValue::Empty,
                // A number that isn't one is reported as `craft-xlsx` reads it.
                t => match t.parse::<f64>().ok().filter(|n| n.is_finite())? {
                    0.0 => CellValue::Number(0.0),
                    n => CellValue::Number(n),
                },
            },
        };
        Some(cell)
    }

    fn formula(&mut self, tag: &Tag<'_>) -> Option<CellFormula> {
        let (list, n) = attrs::<FORMULA_ATTRS>(tag.attrs)?;
        let mut f = CellFormula::default();
        for &(name, value) in list.iter().take(n) {
            match name {
                "t" => {
                    f.kind = match value {
                        "shared" => FormulaKind::Shared,
                        "array" => FormulaKind::Array,
                        "dataTable" => FormulaKind::DataTable,
                        _ => FormulaKind::Normal,
                    }
                }
                "si" => f.shared_index = craft_xml::value::to_u32(value),
                "ref" => f.range = Range::parse(value),
                // GridCraft reads no other one.
                _ => {}
            }
        }
        let text = unescape(self.text(tag, "f")?)?;
        if !self.check {
            f.text = text.trim().to_string();
        }
        Some(f)
    }
}

/// Whole and spelled with digits alone, as programs write row numbers and string indexes.
fn number(text: &str) -> Option<u32> {
    text.parse().ok().filter(|_| !text.starts_with('+'))
}

fn flag(value: &str) -> bool {
    craft_xml::value::to_bool(value).unwrap_or(false)
}

/// `BC12`, in capitals and without a `$`.
fn address(text: &str) -> Option<CellRef> {
    let (mut col, mut row, mut digits) = (0u32, 0u32, 0);
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' if digits == 0 && col < MAX_COLS => col = col * 26 + u32::from(b - b'A') + 1,
            b'0'..=b'9' if digits < 7 => {
                row = row * 10 + u32::from(b - b'0');
                digits += 1;
            }
            _ => return None,
        }
    }
    let inside = (1..=MAX_COLS).contains(&col) && (1..=MAX_ROWS).contains(&row);
    inside.then(|| CellRef::new(row - 1, col - 1))
}

/// Text with its references read. One of a name that XML doesn't define is for `craft-xlsx`.
fn unescape(text: &str) -> Option<std::borrow::Cow<'_, str>> {
    if !text.contains('&') {
        return Some(text.into());
    }
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    while let Some((before, after)) = rest.split_once('&') {
        let (name, after) = after.split_once(';')?;
        out.push_str(before);
        out.push(craft_xml::entity(name)?);
        rest = after;
    }
    out.push_str(rest);
    Some(out.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NS: &str = r#"xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:x14ac="http://schemas.microsoft.com/office/spreadsheetml/2009/9/ac""#;

    /// What `craft-xlsx` reads.
    fn slowly(xml: &str) -> Vec<Row> {
        let mut zip = craft_opc::ZipOut::new();
        zip.add("xl/worksheets/sheet1.xml", xml.as_bytes(), craft_opc::Compression::Store).unwrap();
        let bytes = zip.finish().unwrap();
        let entry = craft_xlsx::SheetEntry {
            name: "A".into(),
            sheet_id: 1,
            visibility: Default::default(),
            rel_id: String::new(),
            kind: craft_xlsx::SheetKind::Worksheet,
            part: Some("xl/worksheets/sheet1.xml".into()),
        };
        let mut rows = vec![];
        let mut package = crate::package::Package::open_alone(&bytes).unwrap();
        let _ = package.sheet(&entry, |row| {
            rows.push(row);
            Ok(())
        });
        rows
    }

    fn fast(xml: &str) -> Option<Vec<Row>> {
        let split = split(xml.as_bytes())?;
        let mut out = vec![];
        let each = split.each(|row, _| {
            out.push(row.clone());
            Ok::<_, ()>(())
        });
        each.unwrap();
        assert_eq!(out.iter().map(|r| r.cells.len() as u64).sum::<u64>(), split.cells);
        assert_eq!(out.iter().filter(|r| r.height.is_none()).map(|r| (r.index, marked(r))).collect::<Vec<_>>(), split.unsized_rows);
        Some(out)
    }

    /// Without what the reader of sheets doesn't look at.
    fn seen(mut rows: Vec<Row>) -> Vec<Row> {
        for row in &mut rows {
            row.attrs.retain(|(name, _)| name.ends_with("dyDescent"));
            row.attrs.iter_mut().for_each(|(_, value)| value.clear());
            for f in row.cells.iter_mut().filter_map(|c| c.formula.as_mut()) {
                f.attrs.clear();
            }
        }
        rows
    }

    #[test]
    fn rows_read_as_the_tree_reads_them() {
        for data in [
            r#"<row r="1" spans="1:3" ht="22.5" customHeight="1" x14ac:dyDescent="0.25"><c r="A1" s="2" t="s"><v>0</v></c><c r="C1"><v>-1.5E-3</v></c></row>"#,
            r#"<row r="2" hidden="1" outlineLevel="2" collapsed="1" s="3" customFormat="1"/><row r="9"></row>"#,
            r#"<row><c><v>1</v></c><c><v>2</v></c></row><row><c/><c t="b"><v>1</v></c></row>"#,
            r#"<row r="1"><c r="A1" t="str"><f>A2&amp;"&lt;&#233;"</f><v> x &gt; y </v></c><c r="B1" t="e"><v>#DIV/0!</v></c></row>"#,
            r#"<row r="1"><c r="A1"><f t="shared" ref="A1:A3" si="0">B1*2</f><v>4</v></c></row><row r="2"><c r="A2"><f t="shared" si="0"/><v>6</v></c></row>"#,
            r#"<row r="1"><c r="A1" cm="1"><f t="array" ref="A1:A2">B1:B2</f><v>4</v></c><c r="B1" t="d"><v>2024-01-02</v></c></row>"#,
            r#"<row r="1"><c r="A1" t="inlineStr"><is><t xml:space="preserve"> a_x0041_ </t></is></c><c r="B1" t="n"><v></v></c></row>"#,
            "<row r=\"1\">\n  <c r=\"A1\">\n    <v>7</v>\n  </c>\n</row>\n",
        ] {
            let xml = format!("<?xml version=\"1.0\"?>\n<worksheet {NS}><sheetData>{data}</sheetData><pageMargins left=\"1\"/></worksheet>");
            let rows = fast(&xml).unwrap_or_else(|| panic!("{data}"));
            assert_eq!(seen(rows), seen(slowly(&xml)), "{data}");
        }
        let prefixed = r#"<x:worksheet xmlns:x="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><x:sheetData><x:row r="4"><x:c r="B4"><x:v>3</x:v></x:c></x:row></x:sheetData></x:worksheet>"#;
        assert_eq!(seen(fast(prefixed).unwrap()), seen(slowly(prefixed)));
    }

    /// What is odd is read by `craft-xlsx`, so it must not be read here as something else.
    #[test]
    fn odd_rows_are_left_to_the_tree() {
        for data in [
            r#"<row r="1"><c r="A1"><v>1</v><!-- x --></c></row>"#,
            r#"<row r="1"><c r="A1" t="str"><v><![CDATA[1]]></v></c></row>"#,
            r#"<row r="1"><c r="A1" r="B1"><v>1</v></c></row>"#,
            r#"<row r="1"><c r="A1"><v>1x</v></c></row>"#,
            r#"<row r="1"><c r="A1" t="str"><v>&unknown;</v></c></row>"#,
            r#"<row r="1"><c r="A1"><v>1</v></row>"#,
            r#"<row r="1"><c r="A1" xmlns:y="z"><v>1</v></c></row>"#,
            r#"<row r="1"><other/></row>"#,
            r#"<row r="1"><c r="ZZZZ1"><v>1</v></c></row>"#,
            r#"<row r="9999999"/>"#,
        ] {
            let xml = format!("<worksheet {NS}><sheetData>{data}</sheetData></worksheet>");
            assert!(fast(&xml).is_none_or(|rows| seen(rows) == seen(slowly(&xml))), "{data}");
        }
        for cut in ["<worksheet", "<worksheet><sheetData>", "<worksheet><sheetData><row r=\"1\">", ""] {
            assert!(split(cut.as_bytes()).is_none(), "{cut}");
        }
    }
}
