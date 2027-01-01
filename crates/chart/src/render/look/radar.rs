//! Radar charts.

use std::f32::consts::TAU;

use gridcraft_model::chart_look::{AxesLook, Blanks, ChartLook, GroupKind, GroupLook, LabelSide};

use super::super::frame::{Bx, value_range};
use super::super::legend::cat_label;
use super::super::{MAX_MARKERS, Prim};
use super::labels::{self, Label};
use super::points::marker;
use super::scale::{Span, ValueScale};
use super::{ChartData, Ctx, GREY, HAlign, LINE, VAlign, colored, draw_box, placed, put, segment, stroke, width, wrap};

/// Most spokes, and most categories that are drawn.
const MOST_SPOKES: usize = 360;
const MOST: usize = 2000;

pub(super) fn draw(ctx: &mut Ctx, data: &ChartData, look: &ChartLook, whole: Bx, area: Bx) {
    let own = look.plot_place.as_ref().filter(|p| p.w.is_some() && p.h.is_some()).map(|p| (placed(p, whole), p.inner)).filter(|(b, _)| b.ok());
    let plot = own.map_or(area, |(b, _)| b);
    let radars: Vec<&GroupLook> = look.groups.iter().filter(|g| matches!(g.kind, GroupKind::Radar | GroupKind::RadarFilled)).collect();
    let series = || radars.iter().flat_map(|g| &g.series).filter_map(|i| data.series.get(*i));
    let n = series().map(|s| s.values.len()).max().unwrap_or(0).max(data.categories.len()).min(MOST);
    let plain = AxesLook::default();
    let axes = radars.first().and_then(|g| look.axes.get(g.axes)).unwrap_or(&plain);
    if n == 0 {
        return;
    }
    let turn = |j: usize| j as f32 / n as f32 * TAU;
    // The names of the categories go around, in several lines if they are long.
    let t = &axes.cat.text;
    let named = !axes.cat.deleted && axes.cat.labels != LabelSide::None;
    let every = n.div_ceil(72).max(1);
    let names: Vec<(usize, Vec<String>, f32)> = (0..if named { n } else { 0 })
        .step_by(every)
        .map(|j| {
            let lines = wrap(ctx, &cat_label(data, j), t, whole.w * 0.22, 3);
            let wide = lines.iter().map(|l| width(ctx, l, t)).fold(0.0, f32::max);
            (j, lines, wide)
        })
        .collect();
    let gap = t.size * 0.5;
    let full = plot.w.min(plot.h) / 2.0;
    let r = if own.is_some_and(|(_, inner)| inner) {
        full
    } else {
        let fits = names.iter().filter(|(_, lines, _)| !lines.is_empty()).map(|(j, lines, wide)| {
            let (sin, cos) = (turn(*j).sin().abs(), turn(*j).cos().abs());
            let high = lines.len() as f32 * t.size * LINE;
            let across = if sin > 0.02 { (plot.w / 2.0 - gap - wide) / sin } else { full };
            let up = if cos > 0.02 { (plot.h / 2.0 - gap - if cos > 0.98 { high } else { high / 2.0 }) / cos } else { full };
            across.min(up)
        });
        fits.fold(full, f32::min).max(full * 0.3)
    };
    let at = |j: usize, r: f32| [plot.cx() + r * turn(j).sin(), plot.cy() - r * turn(j).cos()];
    let ring = |r: f32| -> Vec<[f32; 2]> { (0..=n).map(|j| at(j % n, r)).collect() };
    let (lo, hi) = value_range(series().flat_map(|s| s.values.iter().flatten().copied())).unwrap_or((0.0, 1.0));
    let format = series().next().map_or("General", |s| s.number_format.as_str());
    let most = f64::from(r / (axes.val.text.size * 1.7).max(1.0)).clamp(2.0, 10.0);
    let scale = ValueScale::new(&axes.val, Span { lo, hi, from_zero: true, percent: false }, format, most);
    let part = |v: f64| scale.at(v).clamp(0.0, 1.0) as f32;
    if look.plot.fill != gridcraft_model::chart_look::Paint::Auto || look.plot.line != Default::default() {
        draw_box(ctx, Bx { x: plot.cx() - r, y: plot.cy() - r, w: 2.0 * r, h: 2.0 * r }, &look.plot, None, None);
    }
    let ticks = scale.ticks();
    if let Some(grid) = &axes.val.grid
        && let Some(line) = stroke(grid, Some(GREY), 1.0)
    {
        ticks.iter().map(|v| part(*v) * r).filter(|r| *r > 0.5).for_each(|r| segment(ctx, ring(r), line, grid.dash));
    }
    let spokes = stroke(&axes.val.line, Some(GREY), 1.0).filter(|_| !axes.val.deleted);
    if let Some(line) = spokes {
        for j in (0..n).step_by(n.div_ceil(MOST_SPOKES).max(1)) {
            segment(ctx, vec![[plot.cx(), plot.cy()], at(j, r)], line, axes.val.line.dash);
        }
    }
    let mut out: Vec<Label> = vec![];
    for g in &radars {
        for i in &g.series {
            group_series(ctx, (data, look), *i, g, n, &|j, v| at(j, part(v) * r), &mut out);
        }
    }
    let align = |j: usize| {
        let (sin, cos) = (turn(j).sin(), turn(j).cos());
        let across = if sin > 0.02 {
            HAlign::Left
        } else if sin < -0.02 {
            HAlign::Right
        } else {
            HAlign::Center
        };
        (
            across,
            if cos > 0.98 {
                VAlign::Bottom
            } else if cos < -0.98 {
                VAlign::Top
            } else {
                VAlign::Middle
            },
        )
    };
    for (j, lines, _) in &names {
        put(ctx, at(*j, r + gap), lines, t, align(*j), 0.0);
    }
    if !axes.val.deleted && axes.val.labels != LabelSide::None {
        let t = &axes.val.text;
        for v in &ticks {
            put(ctx, [plot.cx() - t.size * 0.4, plot.cy() - part(*v) * r], &[scale.text(*v)], t, (HAlign::Right, VAlign::Middle), 0.0);
        }
    }
    out.into_iter().for_each(|l| l.draw(ctx, whole));
}

fn group_series(
    ctx: &mut Ctx,
    (data, look): (&ChartData, &ChartLook),
    i: usize,
    group: &GroupLook,
    n: usize,
    place: &dyn Fn(usize, f64) -> [f32; 2],
    out: &mut Vec<Label>,
) {
    let (Some(s), Some(own)) = (data.series.get(i), look.series.get(i)) else { return };
    let value =
        |j: usize| s.values.get(j).copied().flatten().or((look.blanks == Blanks::Zero || group.kind == GroupKind::RadarFilled).then_some(0.0));
    let spots: Vec<Option<[f32; 2]>> = (0..n).map(|j| value(j).map(|v| place(j, v))).collect();
    if s.values.iter().all(Option::is_none) {
        return;
    }
    if group.kind == GroupKind::RadarFilled {
        let (fill, line) = (colored(own.area.fill, Some(s.color)), stroke(&own.area.line, None, 1.0));
        let pts: Vec<[f32; 2]> = spots.iter().flatten().copied().collect();
        if let Some(fill) = fill.filter(|_| pts.len() > 2) {
            ctx.out.push(Prim::Polygon { pts, fill, stroke: line });
        } else if let Some(line) = line {
            segment(ctx, pts, line, own.area.line.dash);
        }
    } else if let Some(line) = stroke(&own.area.line, Some(s.color), 3.0) {
        // Around to the first one; a missing value breaks it, unless the file says to go on.
        let mut run: Vec<[f32; 2]> = vec![];
        for p in spots.iter().chain(spots.first()).filter(|p| p.is_some() || look.blanks != Blanks::Span) {
            match p {
                Some(p) => run.push(*p),
                None => segment(ctx, std::mem::take(&mut run), line, own.area.line.dash),
            }
        }
        segment(ctx, run, line, own.area.line.dash);
    }
    for (j, p) in spots.iter().enumerate().take(MAX_MARKERS) {
        let Some(p) = p else { continue };
        let mark = own.points.iter().find(|q| q.at == j).and_then(|q| q.marker).unwrap_or(own.marker);
        if let Some(m) = mark.filter(|_| group.kind == GroupKind::Radar) {
            marker(ctx, *p, &m, s.point_color(j).unwrap_or(s.color));
        }
        if let Some(l) = labels::of(own, j).filter(|_| j < labels::MOST) {
            let lines = labels::lines(l, (data, look), i, j, None);
            let at = [p[0], p[1] - l.text.size * 0.3];
            out.push(Label { at, lines, text: l.text, align: (HAlign::Center, VAlign::Bottom), moved: l.moved });
        }
    }
}
