//! Text in the fonts installed in the system. Alone in its process: the switch is for all of it.
use gridcraft_pdf::{Font, PdfDoc, text_width, use_installed_fonts};

#[test]
fn text_is_set_in_an_installed_font_and_embedded() {
    let standard = Font::named("Arial", false, false);
    assert_eq!(standard, Font::Helvetica, "nothing changes until it is asked for");
    use_installed_fonts(true);
    let font = Font::named("Arial", false, false);
    let Font::Installed(_) = font else {
        eprintln!("no font to test with");
        return;
    };
    assert_eq!(font, Font::named("Arial", false, false), "a font is loaded once");
    assert!(text_width(font, 10.0, "0123") > 15.0);
    assert_eq!(text_width(font, 10.0, "a\u{200B}b"), text_width(font, 10.0, "ab"), "what takes no room");

    let mut doc = PdfDoc::new();
    let page = doc.add_page(300.0, 300.0);
    page.text(10.0, 20.0, 12.0, font, [0, 0, 0], "Łódź 12 €");
    page.text(10.0, 40.0, 12.0, Font::named("Arial", true, true), [0, 0, 0], "Bold");
    let bytes = doc.finish().expect("a document");
    let has = |needle: &str| bytes.windows(needle.len()).any(|w| w == needle.as_bytes());
    assert!(has("/Subtype /Type0") && has("/Encoding /Identity-H") && has("/FontFile"), "embedded");
    assert!(has("<0141>"), "the text can be copied: Ł is in the character map");
    assert!(bytes.len() < 200_000, "only the letters in use are embedded: {} bytes", bytes.len());
}
