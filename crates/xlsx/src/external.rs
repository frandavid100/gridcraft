//! What an `externalLink` part keeps of another workbook: its sheets, names and the cells that
//! formulas here read when it was last open.

use std::sync::Arc;

use gridcraft_core::{CellError, CellRef, Value};
use gridcraft_formula::{Expr, SheetSel};
use gridcraft_model::{ExternalBook, ExternalBooks, ExternalData, Preserved, Sheet};
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

const MAX_BOOK_CELLS: usize = 8_000_000;

/// The workbooks that formulas refer to by number, from the parts kept for saving.
pub(crate) fn books(p: &Preserved) -> ExternalBooks {
    let Some(list) = p.elements.iter().find(|e| e.slot == "externalReferences").and_then(|e| crate::xml::parse(e.xml.as_bytes()).ok()) else {
        return ExternalBooks::default();
    };
    let part = |id: &str| {
        let target = &p.rels.iter().find(|r| r.id == id)?.target;
        Some(Arc::clone(&p.parts.iter().find(|part| part.name == *target)?.data))
    };
    let books = list.kids("externalReference").map(|e| {
        let data = e.attr("id").and_then(part).unwrap_or_default();
        ExternalBook::new(data, read)
    });
    ExternalBooks(Arc::new(books.collect()))
}

fn attr(e: &BytesStart<'_>, name: &str) -> Option<String> {
    let a = e.attributes().with_checks(false).flatten().find(|a| a.key.local_name().as_ref() == name)?;
    Some(a.normalized_value(XmlVersion::Implicit1_0).ok()?.into_owned())
}

/// Reads as far as the part makes sense.
fn read(part: &[u8]) -> ExternalData {
    let mut out = ExternalData::default();
    let mut names = Vec::new();
    let mut reader = Reader::from_reader(part);
    let mut sheet: Option<(usize, Sheet)> = None;
    let mut cell: Option<(CellRef, String)> = None;
    let (mut text, mut in_value, mut left) = (String::new(), false, MAX_BOOK_CELLS);
    loop {
        let event = reader.read_event();
        let empty = matches!(event, Ok(Event::Empty(_)));
        match event {
            Ok(Event::Start(e) | Event::Empty(e)) => match e.local_name().as_ref() {
                "sheetName" => out.sheets.push((attr(&e, "val").unwrap_or_default(), None)),
                "definedName" => names.push((attr(&e, "name"), attr(&e, "refersTo"), attr(&e, "sheetId"))),
                "sheetData" => {
                    let id = attr(&e, "sheetId").and_then(|id| id.parse::<usize>().ok());
                    let failed = attr(&e, "refreshError").is_some_and(|v| v == "1" || v == "true");
                    // The last time the workbook was looked for it wasn't there: only what was kept
                    // before counts.
                    sheet = id.filter(|_| !(failed && empty)).and_then(|id| Some((id, Sheet::new(out.sheets.get(id)?.0.as_str()))));
                    if empty {
                        close(&mut out, &mut sheet);
                    }
                }
                "cell" if !empty => {
                    let at = attr(&e, "r").and_then(|r| CellRef::parse(&r));
                    cell = at.map(|at| (at, attr(&e, "t").unwrap_or_default()));
                    text.clear();
                }
                "v" => in_value = !empty,
                _ => {}
            },
            // XML reads a line break as `\n`, however it is written.
            Ok(Event::Text(t)) if in_value => text.push_str(&t.replace("\r\n", "\n")),
            Ok(Event::CData(t)) if in_value => text.push_str(&&t),
            Ok(Event::GeneralRef(r)) if in_value => {
                let name = r.to_string();
                match r.resolve_char_ref() {
                    Ok(Some(c)) => text.push(c),
                    _ => text.push_str(quick_xml::escape::resolve_predefined_entity(&name).unwrap_or_default()),
                }
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                "v" => in_value = false,
                "cell" => {
                    if let (Some((at, kind)), Some((_, sheet))) = (cell.take(), &mut sheet)
                        && let Some(value) = value(&kind, &text)
                        && left > 0
                    {
                        left -= 1;
                        sheet.set_value(at, value);
                    }
                }
                "sheetData" => close(&mut out, &mut sheet),
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
    }
    for (name, refers_to, scope) in names {
        let Some((name, refers_to)) = name.zip(refers_to) else { continue };
        if let Ok(Expr::Ref(r)) = gridcraft_formula::parse(refers_to.trim_start_matches('='))
            && let SheetSel::Named(on) = &r.sheet
            && let Some(on) = out.sheets.iter().position(|(n, _)| n.eq_ignore_ascii_case(on))
        {
            out.names.push((name, scope.and_then(|s| s.parse().ok()), on, r.range()));
        }
    }
    out
}

fn close(out: &mut ExternalData, sheet: &mut Option<(usize, Sheet)>) {
    if let Some((id, sheet)) = sheet.take()
        && let Some(slot) = out.sheets.get_mut(id)
    {
        slot.1 = Some(Arc::new(sheet));
    }
}

fn value(kind: &str, text: &str) -> Option<Value> {
    Some(match kind {
        "str" | "s" | "inlineStr" => Value::text(craft_xlsx::decode_xstring(text)),
        "b" => Value::Bool(matches!(text.trim(), "1" | "true")),
        "e" => Value::Error(CellError::parse(text.trim()).unwrap_or(CellError::Ref)),
        _ => Value::Number(text.trim().parse().ok().filter(|n: &f64| n.is_finite())?),
    })
}
