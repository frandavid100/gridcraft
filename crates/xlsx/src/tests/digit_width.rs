//! Column widths are stored in digits of the workbook's Normal font.
use gridcraft_model::{Style, StyleTable, Workbook};

#[test]
fn columns_are_as_wide_as_the_normal_font_makes_them() {
    let mut wb = Workbook::new();
    let mut normal = Style::default();
    normal.font.name = "Arial".into();
    normal.font.size = 12.0;
    wb.styles = StyleTable::with_default(normal);
    let sheet = wb.sheet_mut(0).unwrap();
    sheet.default_col_width = 80.0;
    sheet.cols.entry(1).or_default().size = Some(97.0);
    let bytes = crate::write_xlsx(&wb).unwrap();
    let (back, _) = crate::read_xlsx(&bytes).unwrap();
    assert_eq!(back.digit_width(), 9);
    assert_eq!(back.sheets[0].col_width(0), 80.0, "the width of a sheet that states none");
    assert_eq!(back.sheets[0].col_width(1), 97.0);
}
