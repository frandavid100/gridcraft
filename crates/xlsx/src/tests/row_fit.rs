//! Which rows a file leaves to be fitted to their text when it opens.

use super::kept_groups::with_parts;
use crate::{read_xlsx, write_xlsx};
use gridcraft_core::{CellRef, Value};
use gridcraft_model::Workbook;

fn part(bytes: &[u8], name: &str) -> String {
    let mut text = String::new();
    std::io::Read::read_to_string(&mut zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap().by_name(name).unwrap(), &mut text).unwrap();
    text
}

fn to_fit(file_version: &str, rows: &str) -> Option<Vec<u32>> {
    let sheet = format!(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:x14ac="http://schemas.microsoft.com/office/spreadsheetml/2009/9/ac"><sheetData>{rows}</sheetData></worksheet>"#
    );
    let mut wb = Workbook::new();
    wb.sheet_mut(0).unwrap().set_value(CellRef::new(0, 0), Value::text("x"));
    let bytes = write_xlsx(&wb).unwrap();
    let bytes = with_parts(&bytes, &[("xl/worksheets/sheet1.xml", sheet)]);
    let book = part(&bytes, "xl/workbook.xml").replace(r#"<fileVersion appName="gridcraft"/>"#, file_version);
    let read = read_xlsx(&with_parts(&bytes, &[("xl/workbook.xml", book)])).unwrap().0;
    read.sheets[0].rows_to_fit.clone()
}

#[test]
fn rows_excel_wrote_are_of_the_height_they_state_or_the_default_one() {
    let excel = r#"<fileVersion appName="xl" lastEdited="7" lowestEdited="7" rupBuild="22228"/>"#;
    let other = r#"<fileVersion appName="xl" lastEdited="4" lowestEdited="4" rupBuild="4505"/>"#;
    let cell = |r: u32, attrs: &str| format!(r#"<row r="{r}" {attrs}><c r="A{r}"><v>1</v></c></row>"#);
    let marked = r#"x14ac:dyDescent="0.25""#;
    let rows = cell(1, marked) + &cell(2, r#"ht="30""#) + &cell(3, "");
    assert_eq!(to_fit(excel, &rows), Some(vec![2]), "another program added the third row");
    assert_eq!(to_fit(excel, &(cell(1, "") + &cell(2, r#"ht="30""#))), Some(vec![]), "Excel 2007 marks no row");
    assert_eq!(to_fit(other, &rows), Some(vec![0, 2]));
}

/// Who opens the file fits a row that states no height to its text, so a saved row states the one
/// it shows, unless it still waits to be fitted.
#[test]
fn a_row_with_cells_states_the_height_it_shows() {
    let mut wb = Workbook::new();
    let sheet = wb.sheet_mut(0).unwrap();
    for row in 0..2 {
        sheet.set_value(CellRef::new(row, 0), Value::text("x"));
    }
    sheet.rows_to_fit = Some(vec![1]);
    let read = read_xlsx(&write_xlsx(&wb).unwrap()).unwrap().0;
    assert_eq!(read.sheets[0].rows_to_fit, Some(vec![1]));
    assert!(!read.sheets[0].rows.contains_key(&0), "it is of the default height");
}

/// `zeroHeight` hides the rows the file doesn't write: one that is written says it is hidden.
#[test]
fn a_cell_in_a_row_hidden_by_default_does_not_show_it() {
    let mut wb = Workbook::new();
    let sheet = wb.sheet_mut(0).unwrap();
    sheet.set_value(CellRef::new(0, 0), Value::text("x"));
    sheet.rows.entry(0).or_default().size = Some(30.0);
    sheet.hide_other_rows();
    sheet.set_value(CellRef::new(5, 0), Value::text("y"));
    let hidden = |wb: &Workbook| [0, 5, 9].map(|r| wb.sheets[0].row_height(r) == 0.0);
    assert_eq!(hidden(&wb), [false, true, true]);
    assert_eq!(hidden(&read_xlsx(&write_xlsx(&wb).unwrap()).unwrap().0), [false, true, true]);
}
