//! Cells filled with a gradient.

use crate::{read_xlsx, write_xlsx};
use gridcraft_core::CellRef;
use gridcraft_model::{Color, Fill, GradientFill, GradientPath, StyleId, Workbook};

#[test]
fn gradients_are_kept_and_give_their_colors() {
    let mut wb = Workbook::new();
    let (white, red) = (Color::Rgb(0x00FF_FFFF), Color::Rgb(0x00FF_0000));
    let across = GradientFill { path: GradientPath::Linear(180), stops: [Some((0, white)), Some((1000, red)), None] };
    let middle = GradientFill { path: GradientPath::Linear(90), stops: [Some((0, white)), Some((500, red)), Some((1000, white))] };
    let out = GradientFill { path: GradientPath::From([500; 4]), stops: [Some((0, red)), Some((1000, white)), None] };
    let all = [across, middle, out];
    for (row, gradient) in all.into_iter().enumerate() {
        let Some((_, first)) = gradient.stops[0] else { panic!() };
        let style = wb.styles.derive(StyleId::DEFAULT, |s| s.fill = Fill { gradient: Some(gradient), ..Fill::solid(first) });
        wb.sheet_mut(0).unwrap().set_style(CellRef::new(row as u32, 0), style);
    }
    let read = read_xlsx(&write_xlsx(&wb).unwrap()).unwrap().0;
    for (row, gradient) in all.iter().enumerate() {
        let id = read.sheets[0].style_id(CellRef::new(row as u32, 0));
        assert_eq!(read.styles.get(id).fill.gradient, Some(*gradient));
    }
    let color = |g: &GradientFill, x, y| g.color_at(x, y, &wb.theme);
    // From right to left.
    assert_eq!([color(&across, 0.0, 0.3), color(&across, 0.5, 0.0), color(&across, 1.0, 1.0)], [[255, 0, 0], [255, 127, 127], [255; 3]]);
    assert_eq!([color(&middle, 0.2, 0.0), color(&middle, 0.9, 0.5), color(&middle, 0.0, 1.0)], [[255; 3], [255, 0, 0], [255; 3]]);
    assert_eq!([color(&out, 0.5, 0.5), color(&out, 0.0, 0.5), color(&out, 1.0, 0.0)], [[255, 0, 0], [255; 3], [255; 3]]);
}
