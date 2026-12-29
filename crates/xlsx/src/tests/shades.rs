//! Colors of charts and shapes that are lighter or darker than the theme's.

use gridcraft_model::Color;

use crate::chart::read_chart;
use crate::xml::parse;

fn color(xml: &str) -> Color {
    let fill = parse(format!("<a:solidFill xmlns:a=\"a\">{xml}</a:solidFill>").as_bytes()).unwrap();
    crate::drawing::dml_color(&fill).unwrap()
}

#[test]
fn shades_of_the_theme_are_tints() {
    let accent = |mods: &str| color(&format!("<a:schemeClr val=\"accent1\">{mods}</a:schemeClr>"));
    // Excel's palette: darker 25% and 50%, lighter 40% and 80%.
    assert_eq!(accent(r#"<a:lumMod val="75000"/>"#), Color::Theme(4, -250));
    assert_eq!(accent(r#"<a:lumMod val="50000"/>"#), Color::Theme(4, -500));
    assert_eq!(accent(r#"<a:lumMod val="60000"/><a:lumOff val="40000"/>"#), Color::Theme(4, 400));
    assert_eq!(accent(r#"<a:lumMod val="20000"/><a:lumOff val="80000"/>"#), Color::Theme(4, 800));
    // The darkest is black already: only the offset can lighten it.
    assert_eq!(color(r#"<a:schemeClr val="tx1"><a:lumMod val="65000"/><a:lumOff val="35000"/></a:schemeClr>"#), Color::Theme(1, 350));
    assert_eq!(accent(r#"<a:satMod val="105000"/><a:alpha val="50000"/>"#), Color::Theme(4, 0));
    assert!(matches!(accent(r#"<a:shade val="50000"/>"#), Color::Theme(4, -300..-200)));
    assert!(matches!(accent(r#"<a:tint val="50000"/>"#), Color::Theme(4, 500..700)));
    // A color of its own is worked out.
    assert_eq!(color(r#"<a:srgbClr val="808080"><a:lumMod val="50000"/></a:srgbClr>"#), Color::Rgb(0x404040));
    assert_eq!(color(r#"<a:srgbClr val="808080"/>"#), Color::Rgb(0x808080));
}

#[test]
fn a_gradient_shows_as_its_first_color() {
    let stop = |at: u32, c: &str| format!("<a:gs pos=\"{at}\"><a:srgbClr val=\"{c}\"/></a:gs>");
    let xml = format!(
        "<c:chartSpace xmlns:c=\"http://schemas.openxmlformats.org/drawingml/2006/chart\" xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\"><c:chart><c:plotArea><c:barChart><c:barDir val=\"col\"/><c:grouping val=\"clustered\"/><c:ser><c:idx val=\"0\"/><c:order val=\"0\"/><c:spPr><a:gradFill><a:gsLst>{}{}</a:gsLst></a:gradFill></c:spPr><c:val><c:numRef><c:f>A!$A$1</c:f></c:numRef></c:val></c:ser><c:axId val=\"1\"/><c:axId val=\"2\"/></c:barChart></c:plotArea></c:chart></c:chartSpace>",
        stop(0, "112233"),
        stop(100_000, "FFFFFF")
    );
    let (chart, _) = read_chart(&parse(xml.as_bytes()).unwrap()).unwrap();
    assert_eq!(chart.series[0].color, Some(Color::Rgb(0x112233)));
}
