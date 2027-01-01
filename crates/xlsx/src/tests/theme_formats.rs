//! The fills, lines and effects of the theme, that shapes refer to by number.

use gridcraft_model::Workbook;

use crate::package::Package;
use crate::{read_xlsx, write_xlsx};

fn has(xml: &str, pieces: &[&str]) {
    for piece in pieces {
        assert!(xml.contains(piece), "{piece} not in {xml}");
    }
}

#[test]
fn the_theme_keeps_its_effects() {
    let theme = r#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="Office"><a:themeElements><a:fmtScheme name="Office"><a:fillStyleLst><a:solidFill/><a:gradFill rotWithShape="1"/><a:solidFill/></a:fillStyleLst><a:lnStyleLst><a:ln w="9525"/><a:ln w="25400"/><a:ln w="38100"/></a:lnStyleLst><a:effectStyleLst><a:effectStyle/><a:effectStyle/><a:effectStyle/></a:effectStyleLst><a:bgFillStyleLst><a:solidFill/><a:solidFill/><a:solidFill/></a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"#;
    let rel =
        r#"<Relationship Id="rIdTheme" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="theme/theme1.xml"/>"#;
    let part = |wb: &Workbook| {
        let bytes = write_xlsx(wb).unwrap();
        String::from_utf8(Package::open(&bytes).unwrap().read("xl/theme/theme1.xml").unwrap().unwrap()).unwrap()
    };
    let (mut wb, _) = read_xlsx(&super::minimal("<sheetData/>", &[("xl/theme/theme1.xml", theme)], rel, "")).unwrap();
    has(&part(&wb), &["<a:fmtScheme name=\"Office\">", "<a:gradFill rotWithShape=\"1\"/>", "<a:ln w=\"25400\"/>"]);
    wb.theme.formats = None;
    has(&part(&wb), &["<a:fmtScheme name=\"Craft\">"]);
}

#[test]
fn the_colors_of_a_window_are_white_and_black() {
    let theme = r#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="T"><a:themeElements><a:clrScheme name="T"><a:dk1><a:sysClr val="windowText" lastClr="203040"/></a:dk1><a:lt1><a:sysClr val="window" lastClr="B3FFFF"/></a:lt1><a:dk2><a:sysClr val="btnFace" lastClr="112233"/></a:dk2></a:clrScheme></a:themeElements></a:theme>"#;
    let theme = crate::theme::read_theme(&crate::xml::parse(theme.as_bytes()).unwrap());
    let color = |i| gridcraft_model::Color::Theme(i, 0).resolve(&theme);
    assert_eq!([0, 1, 3].map(color), [Some([255; 3]), Some([0; 3]), Some([0x11, 0x22, 0x33])]);
}
