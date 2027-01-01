//! Data sources and binaries: `Excel.CurrentWorkbook`, `Excel.Workbook`, `File.Contents`,
//! `Csv.Document`, `Json.Document`, `Folder.Files`, and the binary functions Enter Data tables use
//! (`Binary.FromText`, `Binary.Decompress`). Files are read as the typed sources read them: where
//! the workbook's queries and the caller may.

use std::rc::Rc;
use std::sync::Arc;

use gridcraft_core::{CellRef, RangeRef, Value};
use gridcraft_model::query::ColType;
use gridcraft_model::{Sheet, Visibility, Workbook};

use super::super::eval::{Ev, limit};
use super::super::value::{Bin, Lazy, MError, MRecord, MResult, MTable, MValue};
use super::{Args, cant};
use crate::query::ojson::Json;
use crate::query::sources::{MAX_FILE_BYTES, MAX_FOLDER_FILES};
use crate::query::{MAX_COLUMNS, MAX_ROWS, formats, unique_names};

/// Deepest JSON nesting turned into M values.
const MAX_JSON_DEPTH: usize = 256;

pub fn call(ev: &mut Ev<'_, '_>, name: &str, a: &Args<'_>) -> MResult<Option<MValue>> {
    let r = match name {
        "Excel.CurrentWorkbook" => current_workbook(ev)?,
        "Excel.Workbook" => {
            let b = binary(a.at(0))?;
            let (wb, _) =
                crate::io::open_bytes(&b.origin, &b.bytes).map_err(|e| MError::format(format!("The file isn't a workbook that can be read: {e}")))?;
            let headers = matches!(a.at(1), MValue::Logical(true));
            workbook_navigation(&wb, headers)?
        }
        "File.Contents" => {
            let path = a.text(0)?;
            bin(ev.cx.file(&path).map_err(MError::source)?, &path)
        }
        "Csv.Document" => csv_document(a)?,
        "Json.Document" => {
            let text = match a.at(0) {
                MValue::Binary(b) => formats::decode(&b.bytes, encoding_name(a.at(1))),
                MValue::Text(t) => t.to_string(),
                other => return Err(cant(other, "Binary")),
            };
            let doc = crate::query::ojson::parse(&text)
                .map_err(|e| MError::format(format!("We found extra characters at the end of JSON input, or the JSON isn't valid. {e}")))?;
            json_value(&doc, 0)?
        }
        "Folder.Files" => folder_files(ev, &a.text(0)?)?,
        "Text.FromBinary" => MValue::text(formats::decode(&binary(a.at(0))?.bytes, encoding_name(a.at(1)))),
        "Text.ToBinary" => match a.at(0) {
            MValue::Null => MValue::Null,
            MValue::Text(t) => {
                let bom = a.logical(2)? == Some(true);
                let wide = |be: bool| -> Vec<u8> {
                    let marked = bom.then_some(0xFEFF).into_iter().chain(t.encode_utf16());
                    marked.flat_map(|u| if be { u.to_be_bytes() } else { u.to_le_bytes() }).collect()
                };
                made(match a.int(1, 65001)? {
                    65001 => [if bom { "\u{feff}" } else { "" }, t].concat().into_bytes(),
                    1200 => wide(false),
                    1201 => wide(true),
                    other => return Err(MError::expr(format!("Writing text in the encoding {other} isn't supported yet."))),
                })
            }
            other => return Err(cant(other, "Text")),
        },
        "Json.FromValue" => {
            let mut out = String::new();
            json_text(ev, a.at(0), 0, &mut out)?;
            match a.int(1, 65001)? {
                65001 => made(out.into_bytes()),
                other => return Err(MError::expr(format!("Writing JSON in the encoding {other} isn't supported yet."))),
            }
        }
        "Binary.ToList" => {
            let b = binary(a.at(0))?;
            if b.bytes.len() > super::super::eval::MAX_LIST {
                return Err(limit("The binary value has too many bytes for a list."));
            }
            MValue::list(b.bytes.iter().map(|b| MValue::Number(f64::from(*b))).collect())
        }
        "Binary.FromList" => {
            let byte = |v: &MValue| match v {
                MValue::Number(n) if (0.0..=255.0).contains(n) && n.fract() == 0.0 => Ok(*n as u8),
                other => Err(cant(other, "Byte")),
            };
            made(a.list(0)?.iter().map(byte).collect::<MResult<_>>()?)
        }
        "Binary.Length" => match a.at(0) {
            MValue::Null => MValue::Null,
            v => MValue::Number(binary(v)?.bytes.len() as f64),
        },
        "Binary.Combine" => {
            let mut all = Vec::new();
            for v in a.list(0)?.iter() {
                all.extend_from_slice(&binary(&ev.force(v.clone())?)?.bytes);
                ev.tick(all.len() as u64 / 1024)?;
            }
            made(all)
        }
        "Binary.ToText" => match a.at(0) {
            MValue::Null => MValue::Null,
            v => {
                let bytes = &binary(v)?.bytes;
                super::long_text(if a.int(1, 0)? == 1 {
                    bytes.iter().map(|b| format!("{b:02x}")).collect()
                } else {
                    crate::io::base64_encode(bytes)
                })?
            }
        },
        "Text.NewGuid" => {
            let mut state = super::number::seed();
            let mut next = || super::number::next_random(&mut state);
            let (hi, lo) = (next(), next());
            MValue::text(format!(
                "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
                hi >> 32,
                (hi >> 16) & 0xffff,
                hi & 0xfff,
                (lo >> 48) & 0x3fff | 0x8000,
                lo & 0xffff_ffff_ffff
            ))
        }
        "Uri.EscapeDataString" => {
            let mut out = String::new();
            for b in a.text(0)?.bytes() {
                if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { out.push(b as char) } else { out.push_str(&format!("%{b:02X}")) }
            }
            super::long_text(out)?
        }
        "Expression.Evaluate" => ev.evaluate_text(&a.text(0)?, a.opt_record(1)?.as_deref())?,
        "Function.Invoke" => ev.call(a.at(0), a.list(1)?.to_vec())?,
        "Lines.FromBinary" | "Lines.FromText" => {
            let text = match a.at(0) {
                MValue::Text(t) if name == "Lines.FromText" => t.to_string(),
                v => formats::decode(&binary(v)?.bytes, encoding_name(a.at(3))),
            };
            let lines: Vec<MValue> = text.lines().map(MValue::text).collect();
            if lines.len() > MAX_ROWS {
                return Err(limit("The text has too many lines."));
            }
            MValue::list(lines)
        }
        "Binary.FromText" => {
            let t = a.text(0)?;
            let hex = matches!(a.at(1), MValue::Number(n) if *n == 1.0);
            let bytes = if hex { from_hex(&t) } else { crate::io::base64_decode(&t) }
                .ok_or_else(|| MError::format("The text isn't valid base64 (or hex) binary data."))?;
            bin(bytes, "")
        }
        "#binary" => match a.at(0) {
            MValue::Text(t) => bin(crate::io::base64_decode(t).ok_or_else(|| MError::format("The text isn't valid base64."))?, ""),
            MValue::List(l) => {
                let mut bytes = Vec::with_capacity(l.len());
                for x in l.iter() {
                    match x {
                        MValue::Number(n) if (0.0..=255.0).contains(n) && n.fract() == 0.0 => bytes.push(*n as u8),
                        other => return Err(cant(other, "Byte")),
                    }
                }
                bin(bytes, "")
            }
            other => return Err(cant(other, "List")),
        },
        "Binary.Decompress" => {
            let b = binary(a.at(0))?;
            let gzip = matches!(a.at(1), MValue::Number(n) if *n == 0.0);
            let body = if gzip { gzip_body(&b.bytes).ok_or_else(|| MError::format("The data isn't in the GZip format."))? } else { &b.bytes[..] };
            let out = miniz_oxide::inflate::decompress_to_vec_with_limit(body, MAX_FILE_BYTES as usize)
                .map_err(|_| MError::format("The compressed data is damaged or too large."))?;
            bin(out, &b.origin)
        }
        "Binary.Buffer" => MValue::Binary(binary(a.at(0))?),
        _ => return Ok(None),
    };
    Ok(Some(r))
}

fn bin(bytes: Vec<u8>, origin: &str) -> MValue {
    MValue::Binary(Rc::new(Bin { bytes: Arc::from(bytes), origin: origin.to_string() }))
}

/// Bytes made here, from no file.
fn made(bytes: Vec<u8>) -> MValue {
    bin(bytes, "")
}

fn binary(v: &MValue) -> MResult<Rc<Bin>> {
    match v {
        MValue::Binary(b) => Ok(b.clone()),
        MValue::Text(t) => Ok(Rc::new(Bin { bytes: Arc::from(t.as_bytes()), origin: String::new() })),
        other => Err(cant(other, "Binary")),
    }
}

/// A code page (`65001`, `1252`…) as the decoder's encoding name.
fn encoding_name(v: &MValue) -> Option<&'static str> {
    match v {
        MValue::Number(n) => match *n as i64 {
            65001 | 20127 => Some("utf-8"),
            1200 => Some("utf-16le"),
            1201 => Some("utf-16be"),
            1252 | 28591 => Some("windows-1252"),
            _ => None,
        },
        _ => None,
    }
}

// ---------------------------------------------------------------- workbooks

/// A block of cells as a table; `headers` takes the first row as column names.
fn range_table(wb: &Workbook, sh: &Sheet, r: RangeRef, headers: bool) -> MResult<MTable> {
    let width = (r.width() as usize).min(MAX_COLUMNS);
    let mut names: Vec<String> = if headers {
        (0..width).map(|i| sh.value(CellRef::new(r.start.row, r.start.col + i as u32)).display()).collect()
    } else {
        (1..=width).map(|i| format!("Column{i}")).collect()
    };
    for (i, n) in names.iter_mut().enumerate() {
        if n.is_empty() {
            *n = format!("Column{}", i + 1);
        }
    }
    unique_names(&mut names);
    let mut t = MTable::new(names.into_iter().map(Rc::from).collect());
    let first = r.start.row.saturating_add(u32::from(headers));
    if first > r.end.row {
        return Ok(t);
    }
    for row in first..=r.end.row {
        let mut cells = Vec::with_capacity(width);
        for i in 0..width {
            let c = CellRef::new(row, r.start.col + i as u32);
            let v = sh.value(c);
            // A date is a number in the cell; only its format says so.
            let date =
                matches!(v, Value::Number(n) if crate::display::parsed(wb.styles.get(sh.style_id(c)).num_fmt.as_str()).date_shape(n).is_some());
            cells.push(MValue::from_cell(&v, if date { ColType::DateTime } else { ColType::Any }, wb.date_system));
        }
        t.push(cells)?;
    }
    Ok(t)
}

fn table_content(wb: &Workbook, name: &str) -> MResult<Option<MTable>> {
    let Some((si, ti)) = wb.table(name) else { return Ok(None) };
    let Some(sh) = wb.sheet(si) else { return Ok(None) };
    let Some(t) = sh.tables.get(ti) else { return Ok(None) };
    let names: Vec<Rc<str>> = t.columns.iter().map(|c| Rc::from(c.name.as_str())).collect();
    let mut out = match t.data_range() {
        Some(r) => range_table(wb, sh, r, false)?,
        None => MTable::default(),
    };
    if out.width() != names.len() {
        out = MTable::new(names.clone());
    }
    out.names = names.into();
    Ok(Some(out))
}

fn defined_names(wb: &Workbook) -> impl Iterator<Item = &gridcraft_model::DefinedName> {
    wb.names.iter().filter(|n| !n.hidden && n.scope.is_none() && !n.name.starts_with('_'))
}

fn current_workbook(ev: &mut Ev<'_, '_>) -> MResult<MValue> {
    let wb = ev.cx.wb;
    let mut out = MTable::new(vec!["Content".into(), "Name".into()]);
    for name in wb.sheets.iter().flat_map(|s| s.tables.iter().map(|t| t.name.clone())).collect::<Vec<_>>() {
        if let Some(t) = table_content(wb, &name)? {
            out.push(vec![MValue::table(t), MValue::text(&name)])?;
        }
    }
    for n in defined_names(wb) {
        let Some((si, r)) = formats::name_range(wb, &n.formula) else { continue };
        let Some(sh) = wb.sheet(si) else { continue };
        out.push(vec![MValue::table(range_table(wb, sh, r, false)?), MValue::text(&n.name)])?;
    }
    Ok(MValue::table(out))
}

/// `Excel.Workbook`'s navigation table: sheets, tables and defined names.
fn workbook_navigation(wb: &Workbook, headers: bool) -> MResult<MValue> {
    let mut out = MTable::new(["Name", "Data", "Item", "Kind", "Hidden"].iter().map(|s| Rc::from(*s)).collect());
    for sh in &wb.sheets {
        let data = match sh.used_range() {
            Some(r) => range_table(wb, sh, r, headers)?,
            None => MTable::default(),
        };
        out.push(vec![
            MValue::text(&sh.name),
            MValue::table(data),
            MValue::text(&sh.name),
            MValue::text("Sheet"),
            MValue::Logical(sh.visibility != Visibility::Visible),
        ])?;
    }
    for name in wb.sheets.iter().flat_map(|s| s.tables.iter().map(|t| t.name.clone())).collect::<Vec<_>>() {
        if let Some(t) = table_content(wb, &name)? {
            out.push(vec![MValue::text(&name), MValue::table(t), MValue::text(&name), MValue::text("Table"), MValue::Logical(false)])?;
        }
    }
    for n in defined_names(wb) {
        let Some((si, r)) = formats::name_range(wb, &n.formula) else { continue };
        let Some(sh) = wb.sheet(si) else { continue };
        let data = range_table(wb, sh, r, headers)?;
        out.push(vec![MValue::text(&n.name), MValue::table(data), MValue::text(&n.name), MValue::text("DefinedName"), MValue::Logical(false)])?;
    }
    Ok(MValue::table(out))
}

// ---------------------------------------------------------------- text, JSON

fn csv_document(a: &Args<'_>) -> MResult<MValue> {
    let b = binary(a.at(0))?;
    let (mut columns, mut delimiter, mut encoding) = (a.at(1).clone(), a.at(2).clone(), a.at(4).clone());
    if let MValue::Record(opts) = a.at(1) {
        columns = opts.get("Columns").cloned().unwrap_or(MValue::Null);
        delimiter = opts.get("Delimiter").cloned().unwrap_or(MValue::Null);
        encoding = opts.get("Encoding").cloned().unwrap_or(MValue::Null);
    }
    let delim = match &delimiter {
        MValue::Null => ",".to_string(),
        MValue::Text(t) => t.to_string(),
        other => return Err(cant(other, "Text")),
    };
    let q = formats::csv_table(&b.bytes, Some(&delim), encoding_name(&encoding)).map_err(MError::format)?;
    let mut t = MTable::new(q.columns.iter().map(|c| Rc::from(c.as_str())).collect());
    for row in &q.rows {
        t.push(row.iter().map(|v| if let Value::Text(s) = v { MValue::Text(Rc::from(&**s)) } else { MValue::Null }).collect())?;
    }
    let names: Option<Vec<Rc<str>>> = match &columns {
        MValue::Null => None,
        MValue::Number(n) if *n >= 1.0 && n.fract() == 0.0 && *n <= MAX_COLUMNS as f64 => {
            Some((1..=*n as usize).map(|i| Rc::from(format!("Column{i}"))).collect())
        }
        v @ MValue::List(_) => Some(super::names_of(v)?),
        other => return Err(cant(other, "Number")),
    };
    if let Some(names) = names {
        let n = names.len();
        for r in t.rows.iter_mut() {
            r.resize(n, MValue::Null);
        }
        t.types = vec![ColType::Any; n];
        t.names = names.into();
    }
    Ok(MValue::table(t))
}

fn json_value(j: &Json, depth: usize) -> MResult<MValue> {
    if depth > MAX_JSON_DEPTH {
        return Err(limit("The JSON nests too deeply."));
    }
    Ok(match j {
        Json::Null => MValue::Null,
        Json::Bool(b) => MValue::Logical(*b),
        Json::Number(n) => MValue::Number(*n),
        Json::String(s) => MValue::text(s),
        Json::Array(a) => {
            if a.len() > super::super::eval::MAX_LIST {
                return Err(limit("The JSON array is too long."));
            }
            MValue::list(a.iter().map(|x| json_value(x, depth + 1)).collect::<MResult<_>>()?)
        }
        Json::Object(m) => {
            let mut fields = Vec::new();
            for (k, v) in m.iter() {
                fields.push((Rc::from(k.as_str()), json_value(v, depth + 1)?));
            }
            MValue::record(MRecord::new(fields))
        }
    })
}

/// A value written as JSON.
fn json_text(ev: &mut Ev<'_, '_>, v: &MValue, depth: usize, out: &mut String) -> MResult<()> {
    if depth > MAX_JSON_DEPTH {
        return Err(limit("The value nests too deeply for JSON."));
    }
    ev.tick(1)?;
    let quoted = |s: &str| serde_json::Value::from(s).to_string();
    match ev.force(v.clone())? {
        MValue::Null => out.push_str("null"),
        MValue::Logical(b) => out.push_str(if b { "true" } else { "false" }),
        MValue::Number(n) if n.is_finite() => out.push_str(&super::convert::number_text(n)),
        MValue::Number(_) => out.push_str("null"),
        MValue::Text(t) => out.push_str(&quoted(&t)),
        MValue::Binary(b) => out.push_str(&quoted(&crate::io::base64_encode(&b.bytes))),
        MValue::List(l) => {
            for (i, x) in l.iter().enumerate() {
                out.push(if i == 0 { '[' } else { ',' });
                json_text(ev, x, depth + 1, out)?;
            }
            out.push_str(if l.is_empty() { "[]" } else { "]" });
        }
        MValue::Record(r) => {
            for (i, (n, x)) in r.names.iter().zip(&r.values).enumerate() {
                out.push(if i == 0 { '{' } else { ',' });
                out.push_str(&quoted(n));
                out.push(':');
                json_text(ev, x, depth + 1, out)?;
            }
            out.push_str(if r.names.is_empty() { "{}" } else { "}" });
        }
        MValue::Table(t) => {
            let rows = t.rows.iter().map(|r| MValue::record(t.row_record(r))).collect();
            json_text(ev, &MValue::list(rows), depth, out)?;
        }
        other @ (MValue::Function(_) | MValue::Type(_)) => return Err(cant(&other, "JSON")),
        other => match super::convert::iso_text(&other) {
            Some(s) => out.push_str(&quoted(&s)),
            None => return Err(cant(&other, "JSON")),
        },
    }
    if out.len() > crate::query::m::MAX_TEXT {
        return Err(limit("The JSON is too long."));
    }
    Ok(())
}

// ---------------------------------------------------------------- folders

fn folder_files(ev: &mut Ev<'_, '_>, path: &str) -> MResult<MValue> {
    ev.cx.files.clone().map_err(MError::source)?;
    let files = crate::io::list_files(path, MAX_FOLDER_FILES, |_| true).map_err(|e| MError::source(e.to_string()))?;
    let names = ["Content", "Name", "Extension", "Date accessed", "Date modified", "Date created", "Attributes", "Folder Path"];
    let mut t = MTable::new(names.iter().map(|s| Rc::from(*s)).collect());
    t.types = vec![ColType::Any, ColType::Text, ColType::Text, ColType::DateTime, ColType::DateTime, ColType::DateTime, ColType::Any, ColType::Text];
    let when = |v: Option<std::time::SystemTime>| {
        let days = v.and_then(|v| v.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs_f64() / 86_400.0);
        days.map_or(MValue::Null, |d| MValue::DateTime(super::date::local(d)))
    };
    for f in files {
        let file = std::path::Path::new(&f.path);
        let text = |s: Option<&std::ffi::OsStr>| s.and_then(std::ffi::OsStr::to_str).unwrap_or_default().to_string();
        let (name, extension) = (text(file.file_name()), text(file.extension()));
        // With a separator at the end, as the steps that filter or join it expect.
        let folder = f.path.strip_suffix(name.as_str()).unwrap_or_default().to_string();
        let path = f.path.clone();
        let content = Lazy::value(Box::new(move |ev: &mut Ev<'_, '_>| Ok(bin(ev.cx.file(&path).map_err(MError::source)?, &path))));
        let attributes = MRecord::new(vec![
            ("Kind".into(), MValue::text(format!("{} File", extension.to_uppercase()))),
            ("Size".into(), MValue::Number(f.size as f64)),
            ("ReadOnly".into(), MValue::Logical(f.read_only)),
            // The queries Excel writes leave hidden files out: also the ones an open workbook
            // leaves beside it, which only Windows hides.
            ("Hidden".into(), MValue::Logical(name.starts_with(['.', '~']))),
            ("System".into(), MValue::Logical(false)),
            ("Directory".into(), MValue::Logical(false)),
        ]);
        t.push(vec![
            content,
            MValue::text(&name),
            MValue::text(if extension.is_empty() { extension } else { format!(".{extension}") }),
            when(f.accessed),
            when(f.modified),
            when(f.created),
            MValue::record(attributes),
            MValue::text(folder),
        ])?;
    }
    Ok(MValue::table(t))
}

// ---------------------------------------------------------------- binary encodings

fn from_hex(s: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = s.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
    if !digits.len().is_multiple_of(2) {
        return None;
    }
    digits.chunks(2).map(|p| std::str::from_utf8(p).ok().and_then(|h| u8::from_str_radix(h, 16).ok())).collect()
}

/// The deflate stream inside a GZip member (header fields skipped).
fn gzip_body(b: &[u8]) -> Option<&[u8]> {
    if b.get(..3)? != [0x1f, 0x8b, 8] {
        return None;
    }
    let flags = *b.get(3)?;
    let mut at = 10usize;
    if flags & 4 != 0 {
        let len = usize::from(u16::from_le_bytes([*b.get(at)?, *b.get(at + 1)?]));
        at = at.checked_add(2 + len)?;
    }
    for bit in [8u8, 16] {
        if flags & bit != 0 {
            at += b.get(at..)?.iter().position(|c| *c == 0)? + 1;
        }
    }
    if flags & 2 != 0 {
        at += 2;
    }
    b.get(at..)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_encodings() {
        assert_eq!(from_hex("0aFF").unwrap(), vec![10, 255]);
        assert!(from_hex("0").is_none());
        assert!(gzip_body(&[0x1f, 0x8b, 8, 0x1f]).is_none());
        assert!(gzip_body(&[0x1f, 0x8b, 8, 4, 0, 0, 0, 0, 0, 0, 0xff, 0xff]).is_none());
    }
}
