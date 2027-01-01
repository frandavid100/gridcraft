//! What the second pass over an `.xls` reads: runs, links, the view, the page setup, protection,
//! conditional formats and what is only counted.

use super::xls_tests::{cat, compound, rec, u16s};
use crate::{LeftOut, read_xls, read_xlsx, write_xlsx};
use gridcraft_core::{CellRef, RangeRef};
use gridcraft_model::{AnchorMode, ControlKind, KeptControlKind, Orientation, Workbook};

fn utf16(s: &str) -> Vec<u8> {
    u16s(&s.encode_utf16().chain([0]).collect::<Vec<_>>())
}

fn counted(s: &str) -> Vec<u8> {
    let text = utf16(s);
    cat(&[&(text.len() as u32 / 2).to_le_bytes(), &text])
}

/// A HLINK record over a range, to a place of the workbook or to an address.
fn link(range: [u16; 4], url: Option<&str>, place: &str) -> Vec<u8> {
    let flags = u32::from(url.is_some()) | 2 | if place.is_empty() { 0 } else { 8 };
    let mut v = cat(&[&u16s(&range), &[0; 16], &2u32.to_le_bytes(), &flags.to_le_bytes()]);
    if let Some(url) = url {
        v.extend([0xE0, 0xC9, 0xEA, 0x79, 0xF9, 0xBA, 0xCE, 0x11, 0x8C, 0x82, 0, 0xAA, 0, 0x4B, 0xA9, 0x0B]);
        v.extend((utf16(url).len() as u32).to_le_bytes());
        v.extend(utf16(url));
    }
    if !place.is_empty() {
        v.extend(counted(place));
    }
    rec(0x01B8, &v)
}

pub(super) fn book(body: &[u8]) -> Vec<u8> {
    let bof = |kind: u16| rec(0x0809, &cat(&[&u16s(&[0x0600, kind, 0x0DBB, 0x07CC]), &[0; 8]]));
    let font = |bold: u16, name: &str| rec(0x0031, &cat(&[&u16s(&[200, 0, 0x7FFF, bold, 0]), &[0, 0, 0, 0, name.len() as u8, 0], name.as_bytes()]));
    let eof = rec(0x000A, &[]);
    // "Hello" with its last two letters in the second font.
    let sst = rec(0x00FC, &cat(&[&1u32.to_le_bytes(), &1u32.to_le_bytes(), &u16s(&[5]), &[8], &u16s(&[1]), b"Hello", &u16s(&[3, 1])]));
    let globals = |at: u32| {
        let sheet = rec(0x0085, &cat(&[&at.to_le_bytes(), &[0, 0, 1, 0], b"S"]));
        cat(&[&bof(0x0005), &font(400, "Arial"), &font(700, "Arial"), &rec(0x00E0, &[0; 20]), &sheet, &sst, &eof])
    };
    let at = globals(0).len() as u32;
    cat(&[&globals(at), &bof(0x0010), body, &eof])
}

fn body() -> Vec<u8> {
    let less = cat(&[&[1, 6], &u16s(&[3, 0]), &0u32.to_le_bytes(), &u16s(&[0]), &[0x1E], &u16s(&[5])]);
    cat(&[
        &rec(0x0014, &cat(&[&u16s(&[7]), &[0], b"&CTitle"])),
        &rec(0x001B, &u16s(&[1, 20, 0, 255])),
        &rec(0x00A1, &cat(&[&u16s(&[9, 80, 1, 1, 1, 0, 600, 600]), &0.5f64.to_le_bytes(), &0.5f64.to_le_bytes(), &u16s(&[1])])),
        &rec(0x0012, &u16s(&[1])),
        &rec(0x00FD, &cat(&[&u16s(&[0, 0, 0]), &0u32.to_le_bytes()])),
        // Frozen, one row and two columns.
        &rec(0x023E, &cat(&[&u16s(&[0x06BE, 0, 0, 64, 0, 0, 0]), &[0; 4]])),
        &rec(0x00A0, &u16s(&[3, 2])),
        &rec(0x0041, &u16s(&[2, 1, 1, 2, 0])),
        &rec(0x01B0, &cat(&[&u16s(&[1, 2, 0, 9, 1, 1]), &u16s(&[1, 0, 9, 1, 1])])),
        &rec(0x01B1, &less),
        &link([3, 4, 0, 1], None, "S!B2"),
        &link([6, 6, 0, 0], Some("https://example.com/"), ""),
        &rec(0x0800, &cat(&[&u16s(&[0x0800, 6, 6, 0, 0]), &utf16("Go")])),
        // A drawn rectangle.
        &rec(0x005D, &u16s(&[0x15, 18, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0])),
    ])
}

fn check(wb: &Workbook) {
    let sheet = &wb.sheets[0];
    let at = |a: &str| CellRef::parse(a).unwrap();
    let rich = sheet.cell(at("A1")).unwrap().rich_text().expect("two formats");
    let runs: Vec<_> = rich.runs.iter().map(|r| (r.len, r.font.as_ref().is_some_and(|f| f.bold))).collect();
    assert_eq!(runs, [(3, false), (2, true)]);
    assert_eq!((sheet.freeze, sheet.zoom), (Some((1, 2)), 150));
    assert_eq!((sheet.print.header.as_str(), &sheet.print.row_breaks[..]), ("&CTitle", &[20][..]));
    assert_eq!((sheet.print.orientation, sheet.print.scale), (Orientation::Landscape, 80));
    assert!(sheet.protection.is_some());
    for cell in ["A4", "B4", "A5", "B5"] {
        let link = &sheet.hyperlinks[&at(cell)];
        assert_eq!((link.target.as_str(), link.external), ("S!B2", false));
    }
    let link = &sheet.hyperlinks[&at("A7")];
    assert_eq!((link.target.as_str(), link.external, link.tooltip.as_deref()), ("https://example.com/", true, Some("Go")));
    assert_eq!(sheet.hyperlinks.len(), 5);
    assert_eq!(sheet.cond_formats.len(), 1);
    assert_eq!(sheet.cond_formats[0].ranges, [RangeRef::new(at("B1"), at("B10"))]);
}

#[test]
fn reads_what_the_first_pass_leaves_out_and_saves_it() {
    let (wb, report) = read_xls(&compound("Workbook", &book(&body()))).unwrap();
    check(&wb);
    assert_eq!(report.left_out.get(&LeftOut::Shapes), Some(&1));
    let (again, _) = read_xlsx(&write_xlsx(&wb).unwrap()).unwrap();
    check(&again);
}

/// Objects of a drawing, each with what its Obj record says after its first part, and a text.
fn drawing(objects: &[(u16, u16, Vec<u8>, &str)]) -> Vec<u8> {
    let part = |kind: u16, id: u16, body: &[u8]| cat(&[&u16s(&[kind, id]), &(body.len() as u32).to_le_bytes(), body]);
    let shape = |row: u16| {
        let inner = cat(&[
            &part(201 << 4 | 2, 0xF00A, &[0; 8]),
            // Two rows high, and moved with its cells without changing size.
            &part(0, 0xF010, &u16s(&[2, 1, 0, row, 0, 3, 0, row + 2, 0])),
            &part(0, 0xF011, &[]),
            &part(0, 0xF00D, &[]),
        ]);
        part(0x0F, 0xF004, &inner)
    };
    let shapes: Vec<Vec<u8>> = (0..objects.len() as u16).map(|i| shape(i * 3)).collect();
    let total = shapes.concat().len() as u32;
    let mut out = vec![];
    for (i, ((kind, flags, parts, text), shape)) in objects.iter().zip(&shapes).enumerate() {
        let head = if i == 0 { cat(&[&u16s(&[0x0F, 0xF002]), &total.to_le_bytes()]) } else { vec![] };
        let (most, end) = shape.split_at(shape.len() - 8);
        out.extend(rec(0x00EC, &cat(&[&head, most])));
        out.extend(rec(0x005D, &cat(&[&u16s(&[0x15, 18, *kind, 1, *flags, 0, 0, 0, 0, 0, 0]), parts, &u16s(&[0, 0])])));
        out.extend(rec(0x00EC, end));
        out.extend(rec(0x01B6, &cat(&[&u16s(&[2 << 1, 0, 0, 0, 0, text.len() as u16, 16, 0, 0])])));
        if !text.is_empty() {
            out.extend(rec(0x003C, &cat(&[&[0], text.as_bytes()])));
            out.extend(rec(0x003C, &u16s(&[0, 1, 0, 0, text.len() as u16, 0, 0, 0])));
        }
    }
    out
}

fn controls() -> Vec<u8> {
    let sized = |id: u16, body: &[u8]| cat(&[&u16s(&[id, body.len() as u16]), body]);
    // The cell C1, or A1:A3, of the same sheet.
    let fmla = |tokens: &[u8]| cat(&[&u16s(&[tokens.len() as u16, 0, 0]), tokens]);
    let cell = fmla(&cat(&[&[0x44], &u16s(&[0, 2])]));
    let cells = fmla(&cat(&[&[0x25], &u16s(&[0, 2, 0, 0])]));
    let numbers = |v: [u16; 6]| sized(0x0C, &cat(&[&[0; 4], &u16s(&v), &[0; 4]]));
    let list = |kind: u16| {
        cat(&[&numbers([1, 0, 2, 1, 8, 0]), &sized(0x0E, &cell), &u16s(&[0x13, 0x1FEE, cells.len() as u16]), &cells, &u16s(&[3, 2, kind, 0])])
    };
    let lost = fmla(&[0x23, 9, 0, 0, 0]);
    drawing(&[
        (0x07, 0x01, sized(0x04, &lost), "Go on"),
        (0x0B, 0x11, cat(&[&sized(0x14, &cell), &sized(0x12, &u16s(&[1, 0, 0, 0]))]), "Yes"),
        (0x0C, 0x11, cat(&[&sized(0x11, &u16s(&[0, 1])), &sized(0x12, &u16s(&[1, 0, 0, 0]))]), "One"),
        (0x14, 0x11, list(0), ""),
        (0x11, 0x11, cat(&[&numbers([40, 10, 90, 5, 20, 1]), &sized(0x0E, &cell)]), ""),
        // A list with several chosen, one whose cell can't be told and a text field.
        (0x12, 0x11, list(0x10), ""),
        (0x0B, 0x11, sized(0x14, &lost), "No"),
        (0x0D, 0x11, vec![], "Text"),
    ])
}

fn check_controls(wb: &Workbook) {
    let sheet = &wb.sheets[0];
    let [button, slider] = &sheet.controls[..] else { panic!("{:?}", sheet.controls) };
    assert_eq!((button.kind, button.text.as_str(), button.print, button.locked), (ControlKind::Button, "Go on", false, true));
    assert_eq!((button.anchor.cell, button.anchor.mode), (CellRef::new(0, 1), AnchorMode::MoveOnly));
    assert_eq!((slider.kind, slider.horizontal, slider.link.as_deref()), (ControlKind::Slider, true, Some("S!$C$1")));
    assert_eq!((slider.value, slider.min, slider.max, slider.step, slider.page), (40, 10, 90, 5, 20));
    let shown: Vec<_> = sheet.kept_objects.iter().map(|o| (o.anchor.cell.row, o.control.as_deref().unwrap())).collect();
    let [(3, check), (6, radio), (9, list)] = shown[..] else { panic!("{shown:?}") };
    assert_eq!((check.kind, check.text.as_str(), check.state, check.link.as_deref()), (KeptControlKind::CheckBox, "Yes", 1, Some("S!$C$1")));
    assert_eq!((check.size, check.font.as_deref()), (10.0, Some("Arial")));
    assert_eq!((radio.kind, radio.text.as_str(), radio.state, radio.first), (KeptControlKind::Radio, "One", 1, true));
    assert_eq!((list.kind, list.state, list.top), (KeptControlKind::DropDown, 2, 1));
    assert_eq!((list.link.as_deref(), list.items.as_deref()), (Some("S!$C$1"), Some("S!$A$1:$A$3")));
}

#[test]
fn reads_form_controls_and_saves_them() {
    let (wb, report) = read_xls(&compound("Workbook", &book(&controls()))).unwrap();
    check_controls(&wb);
    assert_eq!(report.left_out.get(&LeftOut::Controls), Some(&3));
    let (again, _) = read_xlsx(&write_xlsx(&wb).unwrap()).unwrap();
    check_controls(&again);
}

/// A record cut anywhere leaves what it says as it was, and never panics.
#[test]
fn cut_records_are_skipped() {
    let whole = book(&body());
    for end in (0..whole.len()).step_by(3) {
        let _ = read_xls(&compound("Workbook", &whole[..end]));
    }
    let body = cat(&[&body(), &controls()]);
    let mut at = 0;
    while at + 4 <= body.len() {
        let len = usize::from(u16::from_le_bytes([body[at + 2], body[at + 3]]));
        let payload = &body[at + 4..at + 4 + len];
        let id = u16::from_le_bytes([body[at], body[at + 1]]);
        for n in 0..len {
            let _ = read_xls(&compound("Workbook", &book(&rec(id, &payload[..n]))));
            let mut bad = payload.to_vec();
            bad[n] = 0xFF;
            let _ = read_xls(&compound("Workbook", &book(&rec(id, &bad))));
        }
        at += 4 + len;
    }
}
