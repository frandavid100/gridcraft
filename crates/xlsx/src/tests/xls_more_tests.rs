//! What the second pass over an `.xls` reads: runs, links, the view, the page setup, protection,
//! conditional formats and what is only counted.

use super::xls_tests::{cat, compound, rec, u16s};
use crate::{LeftOut, read_xls, read_xlsx, write_xlsx};
use gridcraft_core::{CellRef, RangeRef};
use gridcraft_model::{Orientation, Workbook};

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

fn book(body: &[u8]) -> Vec<u8> {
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

/// A record cut anywhere leaves what it says as it was, and never panics.
#[test]
fn cut_records_are_skipped() {
    let whole = book(&body());
    for end in (0..whole.len()).step_by(3) {
        let _ = read_xls(&compound("Workbook", &whole[..end]));
    }
    let body = body();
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
