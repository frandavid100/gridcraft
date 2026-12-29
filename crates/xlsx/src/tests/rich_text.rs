//! Text with several fonts in one cell survives an open + save.

use gridcraft_core::CellRef;
use gridcraft_model::{Color, Font, Workbook};

use super::minimal;
use crate::package::Package;
use crate::{read_xlsx, write_xlsx};

const SST_RELS: &str = r#"<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/>"#;

fn package(items: &str, cells: &str) -> Vec<u8> {
    let sst = format!(r#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{items}</sst>"#);
    minimal(&format!(r#"<sheetData><row r="1">{cells}</row></sheetData>"#), &[("xl/sharedStrings.xml", &sst)], SST_RELS, "")
}

fn strings(wb: &Workbook) -> String {
    let bytes = write_xlsx(wb).unwrap();
    let mut pkg = Package::open(&bytes).unwrap();
    let xml = String::from_utf8(pkg.read("xl/sharedStrings.xml").unwrap().unwrap()).unwrap();
    xml.split_once("<si>").map(|(_, s)| format!("<si>{s}")).unwrap()
}

fn fonts(wb: &Workbook, a: &str) -> Vec<(String, Option<Font>)> {
    let cell = wb.sheet(0).unwrap().cell(CellRef::parse(a).unwrap()).unwrap();
    cell.rich_text().map(|r| r.spans().into_iter().map(|(t, r)| (t.to_string(), r.font.clone())).collect()).unwrap_or_default()
}

#[test]
fn runs_are_read_and_saved_as_they_were() {
    let item = r#"<si><r><t xml:space="preserve">£M </t></r><r><rPr><b/><vertAlign val="superscript"/><sz val="10.5"/><color theme="4" tint="0.123456"/><rFont val="Calibri"/><family val="2"/><scheme val="minor"/></rPr><t>1</t></r></si>"#;
    let bytes =
        package(&format!("{item}<si><t>£M 1</t></si>"), r#"<c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c><c r="C1" t="s"><v>0</v></c>"#);
    let (wb, _) = read_xlsx(&bytes).unwrap();
    let runs = fonts(&wb, "A1");
    assert_eq!(runs[0], ("£M ".into(), None));
    let font = runs[1].1.as_ref().unwrap();
    assert!(font.bold && font.size == 10.5 && font.color == Color::Theme(4, 123));
    assert!(fonts(&wb, "B1").is_empty(), "the same text without runs stays plain");
    // The rich and the plain string are saved apart, and the rich one once.
    assert_eq!(strings(&wb), format!("{item}<si><t>£M 1</t></si></sst>"));
}

#[test]
fn runs_from_an_inline_string_and_a_palette_colour_are_kept() {
    let bytes = package("", r#"<c r="A1" t="inlineStr"><is><r><rPr><i/><color indexed="10"/></rPr><t>red</t></r><r><t> plain</t></r></is></c>"#);
    let (wb, _) = read_xlsx(&bytes).unwrap();
    assert_eq!(fonts(&wb, "A1")[0].1.as_ref().unwrap().color, Color::Rgb(0xFF0000));
    assert_eq!(strings(&wb), r#"<si><r><rPr><i/><color rgb="FFFF0000"/></rPr><t>red</t></r><r><t xml:space="preserve"> plain</t></r></si></sst>"#);
}

#[test]
fn a_run_with_a_new_font_is_saved_with_it_and_phonetic_runs_stay() {
    let item = r#"<si><r><t>東</t></r><r><rPr><b/></rPr><t>京</t></r><rPh sb="0" eb="1"><t>トウ</t></rPh></si>"#;
    let (mut wb, _) = read_xlsx(&package(item, r#"<c r="A1" t="s"><v>0</v></c>"#)).unwrap();
    assert_eq!(strings(&wb), format!("{item}</sst>"));
    let at = CellRef::new(0, 0);
    let cell = wb.sheet_mut(0).unwrap().cells.get_mut(at).unwrap();
    let new = cell.rich.as_ref().unwrap().restyled(&Font::default(), &Font { italic: true, ..Font::default() });
    cell.rich = Some(std::sync::Arc::new(new));
    let (back, _) = read_xlsx(&write_xlsx(&wb).unwrap()).unwrap();
    let runs = fonts(&back, "A1");
    assert_eq!(runs[0].1, None);
    let font = runs[1].1.as_ref().unwrap();
    assert!(font.bold && font.italic);
}

#[test]
fn the_header_of_a_table_keeps_its_runs() {
    let item = r#"<si><r><t xml:space="preserve">Production
(m</t></r><r><rPr><vertAlign val="superscript"/></rPr><t>3</t></r><r><t>)</t></r></si>"#;
    let (mut wb, _) = read_xlsx(&package(&item.replace('\n', "\r\n"), r#"<c r="A1" t="s"><v>0</v></c>"#)).unwrap();
    let sheet = wb.sheet_mut(0).unwrap();
    assert_eq!(sheet.value(CellRef::new(0, 0)), gridcraft_core::Value::text("Production\n(m3)"));
    sheet.tables.push(super::tablefilter::table("A1:A3", &["Production\n(m3)"]));
    assert_eq!(strings(&wb), format!("{item}</sst>"));
}
