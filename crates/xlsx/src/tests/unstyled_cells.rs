//! Empty cells without style in a row or a column that has one.

use crate::{read_xlsx, write_xlsx};
use gridcraft_core::CellRef;
use gridcraft_model::{Color, Sheet, StyleId, Workbook};

#[test]
fn an_unstyled_cell_keeps_the_look_of_its_column_and_row_away() {
    let mut wb = Workbook::new();
    let green = wb.styles.derive(StyleId::DEFAULT, |s| s.fill = gridcraft_model::Fill::solid(Color::Rgb(0x00CC_FFCC)));
    let at = |a1: &str| CellRef::parse(a1).unwrap();
    let sh = wb.sheet_mut(0).unwrap();
    sh.cols.entry(1).or_default().style = Some(green);
    sh.rows.entry(6).or_default().style = Some(green);
    for cell in ["B2", "D7"] {
        sh.set_style(at(cell), StyleId::DEFAULT);
    }
    // Nothing to keep away here.
    sh.set_style(at("D2"), StyleId::DEFAULT);
    let looks = |sh: &Sheet| ["B1", "B2", "D2", "D7", "E7"].map(|cell| sh.style_id(at(cell)) != StyleId::DEFAULT);
    let expected = [true, false, false, false, true];
    assert_eq!(looks(sh), expected);
    assert_eq!(sh.cells.len(), 2);
    let read = read_xlsx(&write_xlsx(&wb).unwrap()).unwrap().0;
    assert_eq!(looks(&read.sheets[0]), expected);
    assert_eq!(read.sheets[0].cells.len(), 2);
}
