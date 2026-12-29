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
