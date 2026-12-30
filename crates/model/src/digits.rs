//! How wide a digit of the workbook's Normal font is: the unit column widths are stored in.

use crate::{Font, StyleId, Workbook};

/// Pixels of the widest digit of Calibri 11, the font of a new workbook.
pub const DEFAULT_DIGIT_WIDTH: u32 = 7;

/// Digit advances of common fonts, in 1/1000 em.
const DIGITS: [(&str, f64); 34] = [
    ("calibri", 507.0),
    ("calibri light", 507.0),
    ("carlito", 507.0),
    ("arial", 556.0),
    ("helvetica", 556.0),
    ("helvetica neue", 556.0),
    ("liberation sans", 556.0),
    ("microsoft sans serif", 556.0),
    ("ms sans serif", 556.0),
    ("frutiger 45 light", 556.0),
    ("arial black", 667.0),
    ("arial narrow", 456.0),
    ("times new roman", 500.0),
    ("times", 500.0),
    ("liberation serif", 500.0),
    ("garamond", 469.0),
    ("palatino linotype", 500.0),
    ("book antiqua", 500.0),
    ("gill sans", 500.0),
    ("gill sans mt", 500.0),
    ("cambria", 554.0),
    ("century gothic", 554.0),
    ("century", 556.0),
    ("bookman old style", 620.0),
    ("georgia", 614.0),
    ("tahoma", 546.0),
    ("verdana", 636.0),
    ("trebuchet ms", 524.0),
    ("segoe ui", 539.0),
    ("open sans", 572.0),
    ("roboto", 562.0),
    ("courier", 600.0),
    ("courier new", 600.0),
    ("consolas", 550.0),
];

/// Pixels at 96 dpi of the widest digit of `font`, as Excel for Windows sizes columns by it.
///
/// Checked against the column widths Excel stored in thousands of workbooks, which are whole
/// numbers of pixels only for the right digit width: letters are drawn at a whole number of
/// pixels per em, and three of the fonts are hinted narrower than that gives.
pub fn digit_width(font: &Font) -> u32 {
    let name = font.name.trim().to_ascii_lowercase();
    let size = f64::from(font.size);
    match (name.as_str(), size) {
        ("times new roman", 10.0) => return 6,
        ("ms sans serif" | "aptos narrow", 11.0) => return 7,
        _ => {}
    }
    let known = DIGITS.iter().find(|(known, _)| *known == name).map_or(507.0, |(_, w)| *w);
    if known == 507.0 && size == 11.0 {
        return DEFAULT_DIGIT_WIDTH;
    }
    let em = (size * 96.0 / 72.0).round().clamp(1.0, 546.0);
    ((em * known / 1000.0).round() as u32).max(1)
}

/// How much wider than Excel draws them a font's digits come out where letters take their exact
/// width (1.06 is 6 %). A number up to that much wider than its cell fits in Excel: it is to be
/// drawn a little smaller, not as `####`.
pub fn digit_slack(font: &Font) -> f32 {
    let name = font.name.trim().to_ascii_lowercase();
    let known = DIGITS.iter().find(|(known, _)| *known == name).map_or(507.0, |(_, w)| *w);
    let exact = f64::from(font.size) * 96.0 / 72.0 * known / 1000.0;
    (exact / f64::from(digit_width(font))).clamp(1.0, 1.15) as f32
}

/// How much wider Excel prints columns than it shows them, for a workbook with this Normal font.
///
/// A column holds its number of digits on both, and a printer (600 dots per inch) draws letters
/// closer to their exact width than a screen: a digit of Calibri 11 takes 47 dots, 7.52 pixels
/// instead of 7. Checked against the scale that Excel stored in thousands of sheets fitted to a page.
pub fn print_stretch(font: &Font) -> f32 {
    let name = font.name.trim().to_ascii_lowercase();
    let Some((_, known)) = DIGITS.iter().find(|(known, _)| *known == name) else { return 1.0 };
    let em = (f64::from(font.size) * 600.0 / 72.0).round();
    let dots = (em * known / 1000.0).round();
    (dots * 96.0 / 600.0 / f64::from(digit_width(font))).clamp(0.8, 1.25) as f32
}

/// The room a column keeps beside its text: two pixels or more at each side, and one for the line.
fn padding(digit: u32) -> u32 {
    2 * digit.div_ceil(4) + 1
}

/// The width in pixels of a column of `chars` digits, as the Column Width dialog states it.
pub fn chars_to_px(chars: f64, digit: u32) -> f64 {
    let (d, pad) = (f64::from(digit), f64::from(padding(digit)));
    if chars <= 0.0 {
        0.0
    } else if chars < 1.0 {
        (chars * (d + pad)).round()
    } else {
        (chars * d + pad).round()
    }
}

/// The digits that fit in a column `px` pixels wide: the number the Column Width dialog shows.
pub fn px_to_chars(px: f64, digit: u32) -> f64 {
    let (d, pad) = (f64::from(digit), f64::from(padding(digit)));
    if px <= d + pad { (px / (d + pad) * 100.0).round() / 100.0 } else { ((px - pad) / d * 100.0 + 0.5).trunc() / 100.0 }
}

/// The width of the columns of a sheet that states none: `chars` digits (8 unless it says so), made
/// up to a multiple of 8 pixels.
pub fn standard_col_width(chars: u32, digit: u32) -> f32 {
    let px = chars.min(255) * digit + padding(digit);
    (px.div_ceil(8) * 8) as f32
}

impl Workbook {
    /// [`digit_width`] of the Normal font.
    pub fn digit_width(&self) -> u32 {
        digit_width(&self.styles.get(StyleId::DEFAULT).font)
    }
    /// [`print_stretch`] of the Normal font.
    pub fn print_stretch(&self) -> f32 {
        print_stretch(&self.styles.get(StyleId::DEFAULT).font)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_are_wider_on_paper() {
        let stretch = |name: &str, size: f32| print_stretch(&Font { name: name.into(), size, ..Font::default() });
        for (name, size, wide) in
            [("Calibri", 11.0, 1.074), ("Arial", 10.0, 1.051), ("Arial", 12.0, 0.996), ("Times New Roman", 8.0, 0.907), ("Nobody Sans", 11.0, 1.0)]
        {
            assert!((stretch(name, size) - wide).abs() < 0.001, "{name} {size}: {}", stretch(name, size));
        }
    }

    #[test]
    fn digits_are_as_wide_as_excel_takes_them() {
        let width = |name: &str, size: f32| digit_width(&Font { name: name.into(), size, ..Font::default() });
        for (name, size, px) in [
            ("Calibri", 11.0, 7),
            ("Aptos Narrow", 11.0, 7),
            ("Calibri", 9.0, 6),
            ("Calibri", 10.0, 7),
            ("Calibri", 12.0, 8),
            ("Arial", 8.0, 6),
            ("ARIAL", 10.0, 7),
            ("Arial", 11.0, 8),
            ("Arial", 12.0, 9),
            ("Times New Roman", 8.0, 6),
            ("Times New Roman", 10.0, 6),
            ("Verdana", 10.0, 8),
            ("Verdana", 11.0, 10),
            ("Tahoma", 10.0, 7),
            ("Segoe UI", 9.0, 6),
            ("Cambria", 16.0, 12),
        ] {
            assert_eq!(width(name, size), px, "{name} {size}");
        }
    }

    #[test]
    fn digits_drawn_exactly_are_a_little_wider() {
        assert_eq!((digit_slack(&Font::default()) * 100.0).round(), 106.0);
        assert_eq!(digit_slack(&Font { name: "Verdana".into(), size: 11.0, ..Font::default() }), 1.0);
    }

    #[test]
    fn a_sheet_that_states_no_width_has_excels() {
        assert_eq!([6, 7, 8, 9, 11, 12, 13].map(|d| standard_col_width(8, d)), [56.0, 64.0, 72.0, 80.0, 96.0, 104.0, 120.0]);
    }

    #[test]
    fn the_dialogs_number_gives_the_width_back() {
        for digit in 5..15 {
            for px in 1..400 {
                assert_eq!(chars_to_px(px_to_chars(f64::from(px), digit), digit), f64::from(px), "{px} px with digits of {digit}");
            }
        }
    }
}
