//! Pies and doughnuts.

use std::f64::consts::TAU;

use gridcraft_model::chart_look::{ChartLook, GroupKind, LabelPlace, Paint, SeriesLook};

use super::super::frame::Bx;
use super::super::{MAX_WEDGES, Prim, Rgba};
use super::labels::{self, Label};
use super::{Chart, ChartData, Ctx, HAlign, LINE, VAlign, colored, draw_box, placed, stroke, width};

/// The color of slice `j` of series `i`.
pub(super) fn color(data: &ChartData, i: usize, j: usize) -> Rgba {
    let own = data.series.get(i).and_then(|s| s.point_color(j));
    let palette = || j.checked_rem(data.palette.len()).and_then(|k| data.palette.get(k)).copied();
    own.or_else(palette).or_else(|| data.series.get(i).map(|s| s.color)).unwrap_or(super::GREY)
}

pub(super) fn draw(ctx: &mut Ctx, chart: &Chart, data: &ChartData, look: &ChartLook, whole: Bx, area: Bx) {
    let Some(group) = look.groups.first() else { return };
    let own = look.plot_place.as_ref().filter(|p| p.w.is_some() && p.h.is_some()).map(|p| placed(p, whole)).filter(Bx::ok);
    let mut plot = own.unwrap_or(area);
    draw_box(ctx, plot, &look.plot, None, None);
    let ring = group.kind == GroupKind::Doughnut;
    let shown: Vec<usize> = if ring { group.series.clone() } else { group.series.first().copied().into_iter().collect() };
    // Labels outside of a pie need room when it has no place of its own.
    let outside = |s: &SeriesLook| !ring && s.labels.as_ref().is_some_and(|l| matches!(l.place, LabelPlace::OutsideEnd | LabelPlace::Auto));
    if own.is_none()
        && let Some(s) = shown.first().and_then(|i| look.series.get(*i)).filter(|s| outside(s))
        && let Some(l) = &s.labels
    {
        let (x, y) = (l.text.size * 3.0, l.text.size * LINE * 1.5);
        let (x, y) = (x.min(plot.w * 0.2), y.min(plot.h * 0.2));
        plot = Bx { x: plot.x + x, y: plot.y + y, w: plot.w - 2.0 * x, h: plot.h - 2.0 * y };
    }
    let r = plot.w.min(plot.h) / 2.0;
    let hole = if ring { r * f32::from(chart.hole_size.clamp(10, 90)) / 100.0 } else { 0.0 };
    let band = (r - hole) / shown.len().max(1) as f32;
    let mut out = vec![];
    for (k, i) in shown.iter().enumerate() {
        let inner = hole + k as f32 * band;
        slices(ctx, chart, (data, look), *i, (plot, inner, inner + band), &mut out);
    }
    out.into_iter().for_each(|l: Label| l.draw(ctx, whole));
}

fn slices(
    ctx: &mut Ctx,
    chart: &Chart,
    (data, look): (&ChartData, &ChartLook),
    i: usize,
    (plot, inner, outer): (Bx, f32, f32),
    out: &mut Vec<Label>,
) {
    let (Some(s), Some(own)) = (data.series.get(i), look.series.get(i)) else { return };
    let vary = look.groups.first().is_some_and(|g| g.vary) && own.area.fill == Paint::Auto;
    let total: f64 = s.values.iter().flatten().map(|v| v.abs()).sum();
    if !(total.is_finite() && total > 0.0) {
        return;
    }
    let mut from = f64::from(chart.first_slice_angle % 360) / 360.0 * TAU;
    for (j, v) in s.values.iter().enumerate().take(MAX_WEDGES) {
        let share = v.unwrap_or(0.0).abs() / total;
        let sweep = share * TAU;
        let middle = (from + sweep / 2.0) as f32;
        let area = own.points.iter().find(|p| p.at == j).map_or(own.area, |p| p.area);
        let fill = colored(area.fill, Some(if vary { color(data, i, j) } else { s.point_color(j).unwrap_or(s.color) }));
        let line = stroke(&area.line, None, 1.0);
        if sweep > 1e-4 && (fill.is_some() || line.is_some()) {
            let fill = fill.unwrap_or([0, 0, 0, 0]);
            ctx.out.push(Prim::Wedge {
                cx: plot.cx(),
                cy: plot.cy(),
                r_outer: outer,
                r_inner: inner,
                a0: from as f32,
                a1: (from + sweep) as f32,
                fill,
                stroke: line,
            });
        }
        from += sweep;
        if j >= labels::MOST || v.is_none() {
            continue;
        }
        let Some(l) = labels::of(own, j) else { continue };
        let lines = labels::lines(l, (data, look), i, j, Some(share));
        let (sin, cos) = middle.sin_cos();
        let (w, h) = (lines.iter().map(|t| width(ctx, t, &l.text)).fold(0.0, f32::max), lines.len() as f32 * l.text.size * LINE);
        let at = |r: f32| [plot.cx() + r * sin, plot.cy() - r * cos];
        // Half of the label towards the centre.
        let half = (w / 2.0 * sin.abs()).max(h / 2.0 * cos.abs()).min(w / 2.0 + h / 2.0);
        let fits = f64::from(w.max(h)) < sweep * f64::from(outer) * 0.6 && w < outer * 0.7;
        let place = match l.place {
            _ if inner > 0.0 => LabelPlace::Center,
            LabelPlace::Auto if fits => LabelPlace::InsideEnd,
            LabelPlace::Auto => LabelPlace::OutsideEnd,
            p => p,
        };
        let r = match place {
            LabelPlace::OutsideEnd => outer + half + l.text.size * 0.3,
            LabelPlace::InsideEnd => (outer - half - l.text.size * 0.3).max(outer * 0.5),
            _ => (inner + outer) / 2.0,
        };
        out.push(Label { at: at(r), lines, text: l.text, align: (HAlign::Center, VAlign::Middle), moved: l.moved });
    }
}
