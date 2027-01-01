//! Error bars: how far they go, and their drawing.

use gridcraft_model::{ChartKind, ErrorAmount, ErrorSides, LineDash};

use super::{Ctx, MAX_MARKERS, Prim, Rgba, SeriesData};
use crate::ErrorData;

/// Half the stroke across the end of an error bar.
const CAP: f32 = 4.0;

/// Whether series drawn as `k` can have error bars (Excel offers them on 2-D column, bar, line,
/// area, scatter and bubble charts, stacked ones too).
pub fn supports_error_bars(k: ChartKind) -> bool {
    use ChartKind::*;
    matches!(
        k,
        ColumnClustered
            | ColumnStacked
            | ColumnStacked100
            | BarClustered
            | BarStacked
            | BarStacked100
            | Line
            | LineMarkers
            | LineStacked
            | LineStacked100
            | LineStacked100Markers
            | Area
            | AreaStacked
            | AreaStacked100
            | Scatter
            | ScatterLines
            | Bubble
    )
}

/// Where the error bars `e` of the values `own` end, up and down. `at` is where each value is
/// drawn: the top of its pile, and how much a unit of it takes there (less than one where values
/// are parts of a whole).
pub(super) fn ends(e: &ErrorData, own: &[Option<f64>], at: &dyn Fn(usize) -> Option<(f64, f64)>) -> Vec<[Option<f64>; 2]> {
    let n = own.iter().flatten().count() as f64;
    let mean = own.iter().flatten().sum::<f64>() / n.max(1.0);
    let deviation = (own.iter().flatten().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1.0).max(1.0)).sqrt();
    let end = |j: usize, v: f64, side: usize| {
        let sign = if side == 0 { 1.0 } else { -1.0 };
        Some(match &e.spec.amount {
            ErrorAmount::Fixed(a) => v + sign * a,
            ErrorAmount::Percentage(p) => v + sign * v.abs() * p / 100.0,
            ErrorAmount::StandardDeviation(k) => mean + sign * k * deviation,
            ErrorAmount::StandardError => v + sign * deviation / n.max(1.0).sqrt(),
            // One amount can be for every point.
            ErrorAmount::Cells { .. } => {
                let each = e.each.get(side)?;
                v + sign * if each.len() == 1 { each.first() } else { each.get(j) }.copied().flatten()?
            }
        })
    };
    let sides = match e.spec.sides {
        ErrorSides::Both => [true, true],
        ErrorSides::Plus => [true, false],
        ErrorSides::Minus => [false, true],
    };
    own.iter()
        .enumerate()
        .take(MAX_MARKERS)
        .map(|(j, v)| {
            let Some((v, (top, unit))) = v.and_then(|v| Some((v, at(j)?))) else { return [None, None] };
            [0, 1].map(|side| {
                let end = end(j, v, side).filter(|_| sides.get(side) == Some(&true))?;
                Some(top + (end - v) * unit).filter(|to| to.is_finite() && *to != top)
            })
        })
        .collect()
}

/// Draws an error bar from the point to its end, both in parts of the plot, which `xy` turns into
/// pixels. What is outside of the plot is left out, the stroke at the end with it.
pub(super) fn bar(
    ctx: &mut Ctx,
    (from, to): ((f64, f64), (f64, f64)),
    caps: bool,
    xy: &dyn Fn((f64, f64)) -> [f32; 2],
    stroke: &dyn Fn(&mut Ctx, Vec<[f32; 2]>),
) {
    let inside = |p: (f64, f64)| (p.0.clamp(0.0, 1.0), p.1.clamp(0.0, 1.0));
    // The place the bar doesn't move along has to be in the plot.
    let still = if from.0 == to.0 { from.0 } else { from.1 };
    let (a, b) = (inside(from), inside(to));
    if !(0.0..=1.0).contains(&still) || (a == b && from != to && b != to) {
        return;
    }
    let (p, q) = (xy(a), xy(b));
    stroke(ctx, vec![p, q]);
    if caps && b == to {
        let upright = (p[0] - q[0]).abs() < (p[1] - q[1]).abs();
        let (dx, dy) = if upright { (CAP, 0.0) } else { (0.0, CAP) };
        stroke(ctx, vec![[q[0] - dx, q[1] - dy], [q[0] + dx, q[1] + dy]]);
    }
}

/// The line the model gives to `e`.
pub(super) fn line(e: &ErrorData) -> impl Fn(&mut Ctx, Vec<[f32; 2]>) + use<> {
    const PX: f32 = 96.0 / 72.0;
    let color: Rgba = e.color;
    let width = e.spec.width.filter(|w| w.is_finite()).map_or(1.0, |w| (w * PX).clamp(0.25, 12.0));
    let dash = e.spec.dash.is_some_and(|d| d != LineDash::Solid);
    move |ctx, pts| ctx.out.push(Prim::Line { pts, color, width, dash })
}

/// The ends of all the error bars of `s` along its values (or its x ones, `across`).
pub(super) fn all_ends(s: &SeriesData, across: bool, own: &[Option<f64>], at: &dyn Fn(usize) -> Option<(f64, f64)>) -> Vec<f64> {
    s.errors.iter().filter(|e| e.spec.across == across).flat_map(|e| ends(e, own, at)).flatten().flatten().collect()
}
