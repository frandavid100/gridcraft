//! References to other workbooks in an `.xls`, which `craft-xls` refuses: a formula with one was
//! kept as its value, and a name with one was skipped.
//!
//! The Workbook stream ([MS-XLS] 2.1.7) is given to `craft-xls` with the sheets of those
//! workbooks at the end of its own ones, without contents and called as formulas name them
//! (`[1]Sheet1`), and with the links to them turned into links to these. What the file keeps of
//! each workbook (its address, sheets, names and the cells that formulas read) goes to the same
//! parts an `.xlsx` has.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use gridcraft_core::{CellError, CellRef, Value};

use crate::ods::links::{Book, saved_cells};
use crate::xls_more::{Data, MAX_RECORDS, Records, bound_sheet, stream};
use crate::xml::esc_attr;

const SUP_BOOK: u16 = 0x01AE;
const EXTERN_SHEET: u16 = 0x0017;
const EXTERN_NAME: u16 = 0x0023;
const BOUND_SHEET: u16 = 0x0085;
/// The length a supporting link gives when it is to this workbook, and to the add-ins.
const OWN: u16 = 0x0401;
const ADD_INS: u16 = 0x3A01;
/// Sheets and cells of other workbooks kept at most; `craft-xls` takes 4,096 sheets.
const MAX_SHEETS: usize = 4_000;
const MAX_CELLS: usize = 4_000_000;
/// No record is longer.
const MAX_RECORD: usize = 8_224;

/// A workbook with its references to others in a way `craft-xls` reads.
pub(crate) struct Linked {
    pub bytes: Vec<u8>,
    pub books: Vec<Book>,
    /// It has sheets of its own that are neither cells nor charts nor macros.
    pub others: bool,
}

/// A supporting link.
struct Link {
    /// Its number in formulas, when it is a workbook.
    number: Option<usize>,
    sheets: Vec<String>,
}

#[derive(Default)]
struct Kept {
    target: String,
    names: String,
    cells: BTreeMap<usize, BTreeMap<CellRef, Value>>,
}

fn supporting(d: &mut Data<'_>) -> Option<(String, Vec<String>)> {
    let (sheets, length) = (d.u16()?, d.u16()?);
    if matches!(length, OWN | ADD_INS) {
        return None;
    }
    let path = d.text(length)?;
    // The others are links to other programs, or to nothing.
    let plain = sheets > 0 && !path.trim().is_empty() && !path.contains(char::is_control);
    (plain || path.starts_with('\u{1}')).then_some(())?;
    let target = crate::xls_pivot::path(&path).filter(|p| !p.is_empty())?;
    let sheets = (0..sheets).map_while(|_| d.string()).collect();
    Some((crate::xls_pivot::address(&target), sheets))
}

/// A SerAr: a saved value.
fn value(d: &mut Data<'_>) -> Option<Value> {
    let kind = d.u8()?;
    if kind == 2 {
        return Some(Value::Text(d.string()?.into()));
    }
    if kind == 1 {
        return Some(Value::Number(d.f64()?));
    }
    let code = d.u8()?;
    d.skip(7)?;
    Some(match kind {
        4 => Value::Bool(code != 0),
        16 => Value::Error(match code {
            0x00 => CellError::Null,
            0x07 => CellError::Div0,
            0x0F => CellError::Value,
            0x17 => CellError::Ref,
            0x1D => CellError::Name,
            0x24 => CellError::Num,
            _ => CellError::NA,
        }),
        _ => Value::Empty,
    })
}

/// A CRN record: the saved cells of a part of a row.
fn cells(d: &mut Data<'_>, to: &mut BTreeMap<CellRef, Value>, left: &mut usize) -> Option<()> {
    let (last, first, row) = (d.u8()?, d.u8()?, d.u16()?);
    for column in first..=last {
        let v = value(d)?;
        if *left == 0 {
            return None;
        }
        if !matches!(v, Value::Empty) {
            to.insert(CellRef::new(row.into(), column.into()), v);
            *left -= 1;
        }
    }
    Some(())
}

/// How a formula names a sheet of another workbook, or its workbook for a name of it.
fn qualifier(number: usize, sheet: &str) -> String {
    let plain = sheet.chars().all(|c| c.is_alphanumeric() || c == '_');
    if plain { format!("[{number}]{sheet}!") } else { format!("'[{number}]{}'!", sheet.replace('\'', "''")) }
}

fn record(id: u16, body: &[u8], out: &mut Vec<u8>) {
    let mut id = id;
    for part in body.chunks(MAX_RECORD) {
        out.extend(id.to_le_bytes());
        out.extend((part.len() as u16).to_le_bytes());
        out.extend(part);
        id = 0x003C;
    }
}

/// A ShortXLUnicodeString; `None` for one too long.
fn short(text: &str) -> Option<Vec<u8>> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut out = vec![u8::try_from(units.len()).ok()?, 1];
    out.extend(units.iter().flat_map(|u| u.to_le_bytes()));
    Some(out)
}

/// `None` when the workbook has no references to others, or is encrypted.
pub(crate) fn read(bytes: &[u8]) -> Option<Linked> {
    // Most have none, and the globals are at the start.
    let stream = stream(bytes)?;
    let mut links: Vec<Link> = vec![];
    let mut kept: Vec<Kept> = vec![];
    let mut own = None;
    let (mut real, mut others) = (0usize, false);
    let mut globals: Vec<u8> = Vec::new();
    // Where the globals say each sheet starts.
    let mut places: Vec<usize> = vec![];
    let mut added: Vec<String> = vec![];
    let mut of: HashMap<(u16, u16, u16), [u16; 2]> = HashMap::new();
    let mut saved = None;
    let mut left = MAX_CELLS;
    let mut records = Records { stream: &stream, at: 0, left: MAX_RECORDS };
    let mut at = 0;
    let end = loop {
        let (id, mut d) = records.next()?;
        let whole = stream.get(at..records.at)?;
        at = records.at;
        // Of the other workbook the last link is to.
        let last = links.last().and_then(|l| l.number);
        match id {
            0x000A => break at,
            0x002F => return None,
            BOUND_SHEET => {
                real += 1;
                places.push(globals.len() + 4);
                others |= bound_sheet(&mut d).is_some_and(|s| s.kind > 2);
            }
            SUP_BOOK => {
                let mut start = d.clone();
                start.skip(2)?;
                if start.u16()? == OWN {
                    own = Some(links.len() as u16);
                }
                let link = supporting(&mut d);
                let number = link.is_some().then(|| kept.len() + 1);
                let sheets = match link {
                    Some((target, sheets)) => {
                        kept.push(Kept { target, ..Kept::default() });
                        // As a link to add-ins it gives the names it has.
                        record(SUP_BOOK, &[1u16.to_le_bytes(), ADD_INS.to_le_bytes()].concat(), &mut globals);
                        sheets
                    }
                    None => {
                        globals.extend(whole);
                        vec![]
                    }
                };
                links.push(Link { number, sheets });
                continue;
            }
            EXTERN_NAME => {
                let (Some(number), Some(link)) = (last, links.last()) else {
                    globals.extend(whole);
                    continue;
                };
                let (_, scope, _) = (d.u16()?, d.u16()?, d.u16()?);
                let n = d.u8()?;
                let name = d.text(n.into()).unwrap_or_default();
                let sheet = usize::from(scope).checked_sub(1).and_then(|s| Some((s, link.sheets.get(s)?)));
                let as_written = format!("{}{name}", qualifier(number, sheet.map_or("", |(_, s)| s)));
                let body = [&[0; 6][..], &short(&as_written).unwrap_or(vec![0, 0])].concat();
                record(EXTERN_NAME, &body, &mut globals);
                if let Some(k) = kept.get_mut(number - 1).filter(|_| !name.is_empty() && !name.contains(char::is_control)) {
                    let of = sheet.map(|(i, _)| format!(" sheetId=\"{i}\"")).unwrap_or_default();
                    let _ = write!(k.names, "<definedName name=\"{}\"{of}/>", esc_attr(&name));
                }
                continue;
            }
            // XCT: the saved cells that follow are of one sheet.
            0x0059 => {
                d.skip(2)?;
                saved = last.zip(d.u16().map(usize::from));
                if let Some((number, sheet)) = saved.filter(|(_, s)| links.last().is_some_and(|l| *s < l.sheets.len())) {
                    kept.get_mut(number - 1)?.cells.entry(sheet).or_default();
                }
                continue;
            }
            0x005A => {
                if let Some(to) = saved.and_then(|(number, sheet)| kept.get_mut(number - 1)?.cells.get_mut(&sheet)) {
                    cells(&mut d, to, &mut left);
                }
                continue;
            }
            EXTERN_SHEET if !kept.is_empty() => {
                let own = match own {
                    Some(own) => own,
                    None => {
                        record(SUP_BOOK, &[1u16.to_le_bytes(), OWN.to_le_bytes()].concat(), &mut globals);
                        let at = links.len() as u16;
                        links.push(Link { number: None, sheets: vec![] });
                        own = Some(at);
                        at
                    }
                };
                let n = d.u16()?;
                let mut body = n.to_le_bytes().to_vec();
                for _ in 0..n {
                    let (Some(book), Some(first), Some(last)) = (d.u16(), d.u16(), d.u16()) else { break };
                    let to = of.get(&(book, first, last)).copied().or_else(|| {
                        let link = links.get(usize::from(book))?;
                        let number = link.number?;
                        // A sheet that was deleted.
                        if first == 0xFFFF {
                            return Some([first, first]);
                        }
                        let (a, b) = (link.sheets.get(usize::from(first))?, link.sheets.get(usize::from(last))?);
                        let to = u16::try_from(real + added.len()).ok()?;
                        added.push(format!("[{number}]{a}"));
                        // Sheets one after another are named `[1]Jan:Dec`.
                        if first != last {
                            added.push(b.clone());
                        }
                        Some([to, to + u16::from(first != last)])
                    });
                    let words = match to {
                        Some([a, b]) => {
                            of.insert((book, first, last), [a, b]);
                            [own, a, b]
                        }
                        None => [book, first, last],
                    };
                    body.extend(words.iter().flat_map(|w| w.to_le_bytes()));
                }
                record(EXTERN_SHEET, &body, &mut globals);
                continue;
            }
            _ => {}
        }
        globals.extend(whole);
    };
    if kept.is_empty() || real + added.len() > MAX_SHEETS {
        return None;
    }
    for (i, name) in added.iter().enumerate() {
        // Nobody goes where they start, but no two can start in one place.
        let mut body = (u32::MAX - i as u32).to_le_bytes().to_vec();
        body.extend([0, 6]);
        body.extend(short(name)?);
        record(BOUND_SHEET, &body, &mut globals);
    }
    record_end(&mut globals);
    let (before, after) = (end as u32, u32::try_from(globals.len()).ok()?);
    for place in places {
        let at = globals.get_mut(place..place + 4)?;
        let start = u32::from_le_bytes([at[0], at[1], at[2], at[3]]);
        at.copy_from_slice(&start.checked_sub(before)?.checked_add(after)?.to_le_bytes());
    }
    globals.extend(stream.get(end..)?);
    let bytes = craft_cfb::write_streams(craft_cfb::Version::V3, &[("Workbook", &globals)]).ok()?;
    let sheets = links.into_iter().filter(|l| l.number.is_some()).map(|l| l.sheets);
    let books = kept.into_iter().zip(sheets).map(|(k, sheets)| {
        let mut data = String::new();
        for (i, cells) in &k.cells {
            let _ = write!(data, "<sheetData sheetId=\"{i}\">");
            saved_cells(&mut data, cells.iter().map(|(at, v)| (*at, v)));
            data.push_str("</sheetData>");
        }
        Book { target: k.target, sheets, names: k.names, data }
    });
    Some(Linked { bytes, books: books.collect(), others })
}

fn record_end(out: &mut Vec<u8>) {
    out.extend([0x0A, 0, 0, 0]);
}
