//! References to other workbooks in an `.xls`, and what it keeps of them.

use super::xls_tests::{cat, compound, rec, u16s};
use crate::{read_xls, read_xlsx, write_xlsx};
use gridcraft_core::{CellRef, Value};
use gridcraft_model::Workbook;

fn text(s: &str) -> Vec<u8> {
    cat(&[&u16s(&[s.len() as u16]), &[0], s.as_bytes()])
}

/// A name of the other workbook, of it or of one of its sheets.
fn name(sheet: u16, s: &str) -> Vec<u8> {
    rec(0x0023, &cat(&[&u16s(&[0, sheet, 0]), &[s.len() as u8, 0], s.as_bytes(), &u16s(&[2, 0x171C])]))
}

/// A formula in row `row` of column A whose saved result is `v`.
fn formula(row: u16, v: f64, tokens: &[u8]) -> Vec<u8> {
    let end = cat(&[&u16s(&[0, 0, 0, tokens.len() as u16]), tokens]);
    rec(0x0006, &cat(&[&u16s(&[row, 0, 0]), &v.to_le_bytes(), &end]))
}

/// A workbook whose links to others are `links`, with a name that refers to the first.
fn book(links: &[u8], body: &[u8]) -> Vec<u8> {
    let bof = |kind: u16| rec(0x0809, &cat(&[&u16s(&[0x0600, kind, 0x0DBB, 0x07CC]), &[0; 8]]));
    let eof = rec(0x000A, &[]);
    // Rate, which is B2 of the first sheet of the other workbook.
    let rate = cat(&[&u16s(&[0]), &[0, 4], &u16s(&[7, 0, 0]), &[0; 4], &[0], b"Rate", &[0x3A], &u16s(&[1, 1, 1])]);
    let globals = |at: u32| {
        let font = rec(0x0031, &cat(&[&u16s(&[200, 0, 0x7FFF, 400, 0]), &[0, 0, 0, 0, 5, 0], b"Arial"]));
        let sheet = rec(0x0085, &cat(&[&at.to_le_bytes(), &[0, 0, 4, 0], b"Here"]));
        cat(&[&bof(0x0005), &font, &rec(0x00E0, &[0; 20]), &sheet, links, &rec(0x0018, &rate), &eof])
    };
    let at = globals(0).len() as u32;
    compound("Workbook", &cat(&[&globals(at), &bof(0x0010), body, &eof]))
}

fn link(path: &str) -> Vec<u8> {
    rec(0x01AE, &cat(&[&u16s(&[3]), &text(path), &text("Jan"), &text("It's, so"), &text("Mar")]))
}

/// The links of a workbook to itself and to another, and the cells of this that it keeps.
fn links(path: &str) -> Vec<u8> {
    let cells = cat(&[&[2, 1], &u16s(&[1]), &[1], &2.5f64.to_le_bytes(), &[2], &text("a & b")]);
    cat(&[
        &rec(0x01AE, &u16s(&[1, 0x0401])),
        &link(path),
        &name(0, "Total"),
        &name(2, "Part"),
        &rec(0x0059, &u16s(&[1, 0])),
        &rec(0x005A, &cells),
        // This sheet, Jan, the second, Jan to Mar, a deleted one and the workbook itself.
        &rec(0x0017, &u16s(&[6, 0, 0, 0, 1, 0, 0, 1, 1, 1, 1, 0, 2, 1, 0xFFFF, 0xFFFF, 1, 0xFFFE, 0xFFFE])),
    ])
}

fn body() -> Vec<u8> {
    let cell = |link: u16, row: u16, column: u16| cat(&[&[0x3A], &u16s(&[link, row, column])]);
    let named = |link: u16, n: u16| cat(&[&[0x39], &u16s(&[link, n, 0])]);
    let sum = cat(&[&[0x3B], &u16s(&[3, 0, 1, 1, 1]), &[0x22, 1, 4, 0]]);
    cat(&[
        &formula(0, 2.5, &cell(1, 1, 1)),
        &formula(1, 9.0, &cell(2, 0, 0xC000)),
        &formula(2, 8.0, &sum),
        &formula(3, 7.0, &cell(4, 0, 0)),
        &formula(4, 6.0, &named(5, 1)),
        &formula(5, 2.5, &cell(0, 0, 0)),
    ])
}

fn formulas(wb: &Workbook) -> Vec<(String, Value)> {
    let of = |(_, c): (CellRef, &gridcraft_model::Cell)| c.formula.as_ref().map(|f| (f.text.to_string(), c.value.clone()));
    wb.sheets[0].cells.iter().filter_map(of).collect()
}

fn check(wb: &Workbook) {
    let n = |f: &str, v: f64| (f.to_string(), Value::Number(v));
    let expected = [
        n("[1]Jan!$B$2", 2.5),
        n("'[1]It''s, so'!A1", 9.0),
        n("SUM([1]Jan:Mar!$B$1:$B$2)", 8.0),
        n("#REF!", 7.0),
        n("[1]!Total", 6.0),
        n("Here!$A$1", 2.5),
    ];
    assert_eq!(formulas(wb), expected);
    let rate = wb.names[0].formula.replace('\'', "");
    assert_eq!((wb.names[0].name.as_str(), rate.as_str()), ("Rate", "[1]Jan!$B$2"));
    // The cells kept of the other workbook.
    let jan = wb.sheet(wb.external.sheet_index("[1]Jan").unwrap()).unwrap();
    let at = |a: &str| jan.cell(CellRef::parse(a).unwrap()).unwrap().value.clone();
    assert_eq!((at("B2"), at("C2")), (Value::Number(2.5), Value::Text("a & b".into())));
    assert_eq!(wb.sheets.len(), 1);
}

fn target(wb: &Workbook) -> String {
    wb.preserved.as_ref().unwrap().parts[0].rels[0].target.clone()
}

#[test]
fn reads_the_references_to_other_workbooks_and_saves_them() {
    let (wb, report) = read_xls(&book(&links("\u{1}\u{1}Cmy books\u{3}a#1.xls"), &body())).unwrap();
    check(&wb);
    assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
    assert!(report.left_out.is_empty());
    assert_eq!(target(&wb), "file:///C:\\my%20books\\a%231.xls");
    let (again, _) = read_xlsx(&write_xlsx(&wb).unwrap()).unwrap();
    check(&again);
    assert_eq!(target(&again), target(&wb));
}

#[test]
fn reads_where_the_other_workbook_is() {
    for (path, expected) in [
        ("\u{1}b.xls", "b.xls"),
        ("b.xls", "b.xls"),
        ("\u{1}\u{4}x\u{3}b.xls", "../x/b.xls"),
        ("\u{1}\u{2}x\u{3}b.xls", "/x/b.xls"),
        ("\u{1}\u{1}@host\u{3}x\u{3}b.xls", "file:///\\\\host\\x\\b.xls"),
        ("\u{1}\u{5}\u{14}http://a.org/b c.xls", "http://a.org/b%20c.xls"),
    ] {
        let (wb, _) = read_xls(&book(&links(path), &body())).unwrap();
        assert_eq!(target(&wb), expected);
    }
}

#[test]
fn leaves_links_to_other_programs_as_values() {
    // An item of another program, and a link to nothing.
    for path in ["Excel\u{3}System", " "] {
        let (wb, report) = read_xls(&book(&links(path), &body())).unwrap();
        assert_eq!(formulas(&wb), [("Here!$A$1".to_string(), Value::Number(2.5))]);
        assert_eq!(wb.sheets[0].cell(CellRef::parse("A1").unwrap()).unwrap().value, Value::Number(2.5));
        assert!(wb.preserved.is_none() && report.warnings.len() > 1);
    }
}

#[test]
fn opens_a_workbook_with_damaged_links() {
    let whole = links("\u{1}b.xls");
    for at in 0..whole.len() {
        let mut hurt = whole.clone();
        hurt[at] ^= 0xFF;
        // One that hides a record the workbook needs is refused, as before.
        let _ = read_xls(&book(&hurt, &body()));
    }
}
