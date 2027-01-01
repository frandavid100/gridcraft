//! A long sheet is written a few thousand cells at a time: no row is lost, repeated or moved where
//! one batch ends, and what goes around the rows stays in its place.

use gridcraft_core::{CellRef, Value};
use gridcraft_model::{LineInfo, Workbook};

use super::controls_tests::note;
use crate::package::Package;
use crate::{read_xlsx, write_xlsx};

const ROWS: u32 = 9_000;

fn sheet_xml(bytes: &[u8]) -> String {
    String::from_utf8(Package::open(bytes).unwrap().read("xl/worksheets/sheet1.xml").unwrap().unwrap()).unwrap()
}

#[test]
fn every_row_of_a_long_sheet_is_written_once_and_in_order() {
    let mut wb = Workbook::new();
    let sheet = wb.sheet_mut(0).unwrap();
    for row in 0..ROWS {
        sheet.set_value(CellRef::new(row + 2, 1), Value::Number(f64::from(row)));
        sheet.set_value(CellRef::new(row + 2, 3), Value::text(format!("</sheetData> {row}")));
    }
    // Rows that only have a height, and a note, which is written after the rows.
    for row in ROWS + 10..ROWS * 2 {
        sheet.rows.insert(row, LineInfo { size: Some(40.0), custom: true, ..Default::default() });
    }
    sheet.comments.insert(CellRef::new(2, 1), note("me", "note"));

    let bytes = write_xlsx(&wb).unwrap();
    let xml = sheet_xml(&bytes);
    assert!(xml.contains("<dimension ref=\"B3:D9002\"/>"), "{}", xml.get(..600).unwrap_or(&xml));
    assert_eq!(xml.matches("<sheetData>").count(), 1);
    assert_eq!(xml.matches("</sheetData>").count(), 1);
    assert!(xml.find("<legacyDrawing") > xml.find("</sheetData>"));
    let rows: Vec<u32> = xml.split("<row r=\"").skip(1).map(|r| r.split('"').next().unwrap().parse().unwrap()).collect();
    assert_eq!(rows, (3..ROWS + 3).chain(ROWS + 11..ROWS * 2 + 1).collect::<Vec<_>>());

    let (read, _) = read_xlsx(&bytes).unwrap();
    let (was, now) = (wb.sheet(0).unwrap(), read.sheet(0).unwrap());
    assert!(was.cells.iter().map(|(c, x)| (c, &x.value)).eq(now.cells.iter().map(|(c, x)| (c, &x.value))));
    assert_eq!(now.rows.get(&(ROWS + 10)).and_then(|r| r.size), Some(40.0));
}

#[test]
fn a_sheet_with_rows_and_no_cells_keeps_them() {
    let mut wb = Workbook::new();
    wb.sheet_mut(0).unwrap().rows.insert(4, LineInfo { size: Some(40.0), custom: true, ..Default::default() });
    let xml = sheet_xml(&write_xlsx(&wb).unwrap());
    assert!(xml.contains("<dimension ref=\"A1\"/>"), "{xml}");
    assert!(xml.contains("<sheetData><row r=\"5\" ht=\"30\" customHeight=\"1\"/></sheetData>"), "{xml}");
}
