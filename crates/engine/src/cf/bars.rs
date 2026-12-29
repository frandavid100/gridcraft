//! Where the data bar of a cell goes, and its colors.

use gridcraft_model::{DataBarAxis, DataBarDirection, DataBarLook, Workbook};

/// A cell's data bar for painters. Lengths are parts (0..=1) of the cell's width, from the side
/// the columns start on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DataBar {
    pub start: f32,
    pub end: f32,
    pub color: [u8; 3],
    /// It fades towards the end that is away from where bars start.
    pub gradient: bool,
    /// The bar grows towards the start.
    pub backwards: bool,
    pub border: Option<[u8; 3]>,
    /// The axis between positive and negative numbers: where, and its color.
    pub axis: Option<(f32, [u8; 3])>,
}

impl DataBar {
    /// The fill at `t`, from 0 (`start`) to 1 (`end`).
    pub fn color_at(&self, t: f32) -> [u8; 3] {
        if !self.gradient {
            return self.color;
        }
        let t = if self.backwards { 1.0 - t } else { t }.clamp(0.0, 1.0) * 0.75;
        self.color.map(|c| (f32::from(c) + (255.0 - f32::from(c)) * t).round() as u8)
    }
}

/// A bar without what Excel 2010 added.
pub(super) fn plain((part, color, gradient): (f32, [u8; 3], bool)) -> DataBar {
    DataBar { start: 0.0, end: part.clamp(0.0, 1.0), color, gradient, backwards: false, border: None, axis: None }
}

/// The bar of `n` in a range whose bars go from `lo` to `hi`.
pub(super) fn bar(wb: &Workbook, look: &DataBarLook, (_, color, gradient): (f32, [u8; 3], bool), (lo, hi): (f64, f64), n: f64) -> DataBar {
    let lo = if look.auto_min { lo.min(0.0) } else { lo };
    let hi = if look.auto_max { hi.max(0.0) } else { hi };
    let part = |v: f64, of: f64| if of > 0.0 { (v / of).clamp(0.0, 1.0) as f32 } else { 1.0 };
    let n = if hi > lo { n.clamp(lo, hi) } else { n };
    let least = f32::from(look.min_length.min(100)) / 100.0;
    let most = (f32::from(look.max_length.min(100)) / 100.0).max(least);
    let negative = n < 0.0;
    let axis = match look.axis {
        DataBarAxis::Automatic if lo < 0.0 && hi > lo => Some(part(-lo, hi.max(0.0) - lo)),
        DataBarAxis::Middle => Some(0.5),
        DataBarAxis::Automatic | DataBarAxis::None => None,
    };
    let (start, end) = match axis {
        Some(axis) => {
            // On both sides the same length is the same number.
            let one = if look.axis == DataBarAxis::Middle { 0.5 / lo.abs().max(hi.abs()) } else { 1.0 / (hi.max(0.0) - lo) };
            let long = if one.is_finite() { (n.abs() * one) as f32 * most } else { 0.0 };
            if negative { ((axis - long).max(0.0), axis) } else { (axis, (axis + long).min(1.0)) }
        }
        None => (0.0, least + part(n - lo, hi - lo) * (most - least)),
    };
    let rgb = |c: gridcraft_model::Color| c.resolve(&wb.theme);
    let own = |c: Option<gridcraft_model::Color>| c.filter(|_| negative).and_then(rgb);
    let bar = DataBar {
        start,
        end,
        color: own(look.negative).unwrap_or(color),
        gradient,
        backwards: negative && axis.is_some(),
        border: look.border.and_then(rgb).map(|b| own(look.negative_border).unwrap_or(b)),
        axis: axis.map(|at| (at, rgb(look.axis_color).unwrap_or([0, 0, 0]))),
    };
    if look.direction == DataBarDirection::RightToLeft { mirrored(bar) } else { bar }
}

fn mirrored(bar: DataBar) -> DataBar {
    DataBar { start: 1.0 - bar.end, end: 1.0 - bar.start, backwards: !bar.backwards, axis: bar.axis.map(|(at, color)| (1.0 - at, color)), ..bar }
}
