//! Lines, areas, scattered points and bubbles, with their markers, error bars and trendlines.

use gridcraft_model::ChartKind;
use gridcraft_model::chart_look::{Blanks, ChartLook, ErrorAmount, GroupKind, GroupLook, LabelPlace, MarkerLook, MarkerShape, Paint, Stacking};

use super::super::frame::Bx;
use super::super::lines::{decimate, decimate_area, smooth_run};
use super::super::trend::{clip_unit, draw_trend_labels, draw_trendlines};
use super::super::{MAX_LINE_PTS, MAX_MARKERS, Prim, Rgba, SeriesData, TEXT};
use super::labels::{self, Label};
use super::plot::{Across, Pair, piled};
use super::{ChartData, Ctx, HAlign, VAlign, colored, segment, stroke};
use crate::LookData;

/// What a group is drawn with.
pub(super) struct Scene<'a> {
    pub(super) data: &'a ChartData,
    pub(super) look: &'a ChartLook,
    pub(super) more: &'a LookData,
    pub(super) plot: Bx,
    pub(super) pair: &'a Pair<'a>,
    pub(super) group: &'a GroupLook,
    pub(super) blanks: Blanks,
}

/// A point as drawn: its place on the axis across, its x and its value.
#[derive(Clone, Copy)]
pub(super) struct Spot {
    pub(super) c: f64,
    pub(super) x: f64,
    pub(super) v: f64,
}

impl Scene<'_> {
    /// The color of point `j` of series `i`.
    pub(super) fn color(&self, i: usize, j: usize) -> Rgba {
        let Some(s) = self.data.series.get(i) else { return TEXT };
        let varied = || {
            let own = self.group.vary && self.group.series.len() == 1 && self.look.series.get(i).is_some_and(|l| l.area.fill == Paint::Auto);
            own.then(|| j.checked_rem(self.data.palette.len()).and_then(|k| self.data.palette.get(k)).copied()).flatten()
        };
        s.point_color(j).or_else(varied).unwrap_or(s.color)
    }
}

/// The x of a point: its own, or its number.
pub(super) fn x_of(s: &SeriesData, j: usize) -> Option<f64> {
    match &s.x {
        Some(x) => x.get(j).copied().flatten(),
        None => Some(j as f64 + 1.0),
    }
}

fn spots(scene: &Scene, i: usize, values: &[Option<(Option<f64>, f64)>]) -> Vec<Option<Spot>> {
    let Some(s) = scene.data.series.get(i) else { return vec![] };
    values
        .iter()
        .enumerate()
        .map(|(j, v)| {
            let v = match (v, scene.blanks) {
                (Some(v), _) => v.1,
                (None, Blanks::Zero) => 0.0,
                (None, _) => return None,
            };
            match &scene.pair.across {
                Across::Cats(c) => Some(Spot { c: c.point(j)?, x: j as f64 + 1.0, v }),
                Across::Values(x) => {
                    let at = x_of(s, j)?;
                    Some(Spot { c: x.at(at), x: at, v })
                }
            }
        })
        .collect()
}

pub(super) fn areas(ctx: &mut Ctx, scene: &Scene, out: &mut Vec<Label>) {
    let g = scene.group;
    let piles = piled(g, scene.data, Some(scene.pair.base()));
    let clamp = |v: f64| scene.pair.val.at(v).clamp(0.0, 1.0);
    for (i, points) in g.series.iter().zip(&piles) {
        let Some(look) = scene.look.series.get(*i) else { continue };
        let tops = spots(scene, *i, points);
        let mut both: Vec<([f32; 2], [f32; 2])> = tops
            .iter()
            .zip(points)
            .filter_map(|(s, p)| {
                let s = (*s)?;
                let from = p.and_then(|p| p.0).unwrap_or(scene.pair.base());
                Some((scene.pair.xy(scene.plot, (s.c, clamp(s.v))), scene.pair.xy(scene.plot, (s.c, clamp(from)))))
            })
            .collect();
        // Dates come in any order.
        both.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]));
        let (top, base): (Vec<_>, Vec<_>) = both.into_iter().unzip();
        if top.len() >= 2 {
            let line = stroke(&look.area.line, None, 1.0);
            let pts = decimate_area(top, base, MAX_LINE_PTS);
            if let Some(fill) = colored(look.area.fill, Some(scene.color(*i, usize::MAX))) {
                ctx.out.push(Prim::Polygon { pts, fill, stroke: line });
            } else if let Some(s) = line {
                segment(ctx, pts, s, look.area.line.dash);
            }
        }
        // The label of an area stands in the middle of its height.
        let middle = |j: usize, s: &Spot| {
            let from = points.get(j).copied().flatten().and_then(|p| p.0).unwrap_or(scene.pair.base());
            (s.c, (clamp(s.v) + clamp(from)) / 2.0)
        };
        write(scene, *i, &tops, out, (LabelPlace::Center, 0.0), &middle);
    }
}

pub(super) fn lines(ctx: &mut Ctx, scene: &Scene, out: &mut Vec<Label>) {
    let g = scene.group;
    let piles = piled(g, scene.data, None);
    let mut equations = vec![];
    for (i, points) in g.series.iter().zip(&piles) {
        let (Some(look), Some(s)) = (scene.look.series.get(*i), scene.data.series.get(*i)) else { continue };
        let spots = spots(scene, *i, points);
        let at = |s: &Spot| (s.c, scene.pair.val.at(s.v));
        if g.kind == GroupKind::Bubble {
            bubbles(ctx, scene, *i, &spots);
            write(scene, *i, &spots, out, (LabelPlace::Right, 0.0), &|_, s| at(s));
            continue;
        }
        let drawn = g.kind == GroupKind::Line || s.kind != ChartKind::Scatter || matches!(look.area.line.paint, Paint::Color(_));
        if let Some(line) = stroke(&look.area.line, Some(s.color), 3.0).filter(|_| drawn) {
            let joined = |s: &&Option<Spot>| s.is_some() || scene.blanks != Blanks::Span;
            let path: Vec<Option<(f64, f64)>> = spots.iter().filter(joined).map(|s| s.as_ref().map(at)).collect();
            for run in clip_unit(&path) {
                let mut pts = decimate(run.into_iter().map(|p| scene.pair.xy(scene.plot, p)).collect(), MAX_LINE_PTS);
                if s.smooth {
                    pts = smooth_run(pts, scene.plot, MAX_LINE_PTS * 2);
                }
                segment(ctx, pts, line, look.area.line.dash);
            }
        }
        errors(ctx, scene, *i, &spots);
        equations.extend(trends(ctx, scene, *i, &spots));
        let mut last = None;
        for (j, s) in spots.iter().enumerate().take(MAX_MARKERS * 4) {
            let own = look.points.iter().find(|p| p.at == j).and_then(|p| p.marker);
            let (Some(s), Some(m)) = (s, own.unwrap_or(look.marker)) else { continue };
            let p = at(s);
            let xy = scene.pair.xy(scene.plot, p);
            // One for each half pixel.
            let cell = ((xy[0] * 2.0) as i32, (xy[1] * 2.0) as i32);
            if (-0.001..=1.001).contains(&p.0) && (-0.001..=1.001).contains(&p.1) && last != Some(cell) {
                last = Some(cell);
                marker(ctx, xy, &m, scene.color(*i, j));
            }
        }
        let radius = look.marker.map_or(0.0, |m| m.size / 2.0);
        write(scene, *i, &spots, out, (LabelPlace::Right, radius), &|_, s| at(s));
    }
    draw_trend_labels(ctx, scene.plot, &equations);
}

pub(super) fn marker(ctx: &mut Ctx, [x, y]: [f32; 2], m: &MarkerLook, auto: Rgba) {
    let r = m.size / 2.0;
    let fill = colored(m.area.fill, Some(auto));
    let line = stroke(&m.area.line, Some(auto), 1.0);
    let shape = |ctx: &mut Ctx, pts: Vec<[f32; 2]>| match (fill, line) {
        (Some(fill), stroke) => ctx.out.push(Prim::Polygon { pts, fill, stroke }),
        (None, Some(s)) => {
            let mut pts = pts;
            pts.extend(pts.first().copied());
            segment(ctx, pts, s, false);
        }
        _ => {}
    };
    let strokes: &[[f32; 4]] = match m.shape {
        MarkerShape::Circle => {
            if fill.is_some() || line.is_some() {
                ctx.out.push(Prim::Circle { cx: x, cy: y, r, fill, stroke: line });
            }
            return;
        }
        MarkerShape::Square => return shape(ctx, vec![[x - r, y - r], [x + r, y - r], [x + r, y + r], [x - r, y + r]]),
        MarkerShape::Diamond => return shape(ctx, vec![[x, y - r], [x + r, y], [x, y + r], [x - r, y]]),
        MarkerShape::Triangle => return shape(ctx, vec![[x, y - r], [x + r, y + r], [x - r, y + r]]),
        MarkerShape::Dash => return shape(ctx, vec![[x - r, y - r / 3.0], [x + r, y - r / 3.0], [x + r, y + r / 3.0], [x - r, y + r / 3.0]]),
        MarkerShape::Cross => &[[-1.0, -1.0, 1.0, 1.0], [-1.0, 1.0, 1.0, -1.0]],
        MarkerShape::Plus => &[[-1.0, 0.0, 1.0, 0.0], [0.0, -1.0, 0.0, 1.0]],
        MarkerShape::Star => &[[-1.0, -1.0, 1.0, 1.0], [-1.0, 1.0, 1.0, -1.0], [0.0, -1.0, 0.0, 1.0]],
    };
    if let Some(s) = line {
        for [a, b, c, d] in strokes {
            segment(ctx, vec![[x + a * r, y + b * r], [x + c * r, y + d * r]], s, false);
        }
    }
}

fn bubbles(ctx: &mut Ctx, scene: &Scene, i: usize, spots: &[Option<Spot>]) {
    let (Some(s), Some(look)) = (scene.data.series.get(i), scene.look.series.get(i)) else { return };
    let sizes = |s: &SeriesData| s.sizes.iter().flatten().flatten().copied().fold(0.0, f64::max);
    let largest = scene.group.series.iter().filter_map(|i| scene.data.series.get(*i)).map(sizes).fold(0.0, f64::max);
    let most = scene.plot.w.min(scene.plot.h) / 8.0;
    let mut order: Vec<(f64, Spot, usize)> = spots
        .iter()
        .enumerate()
        .take(MAX_MARKERS)
        .filter_map(|(j, p)| Some((s.sizes.as_ref()?.get(j).copied().flatten().filter(|v| *v > 0.0)?, (*p)?, j)))
        .collect();
    order.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (size, p, j) in order {
        let area = look.points.iter().find(|p| p.at == j).map_or(look.area, |p| p.area);
        let (fill, line) = (colored(area.fill, Some(scene.color(i, j))), stroke(&area.line, None, 1.0));
        let v = scene.pair.val.at(p.v);
        if (fill.is_some() || line.is_some()) && (0.0..=1.0).contains(&p.c) && (0.0..=1.0).contains(&v) {
            let [cx, cy] = scene.pair.xy(scene.plot, (p.c, v));
            ctx.out.push(Prim::Circle { cx, cy, r: most * (size / largest).sqrt() as f32, fill, stroke: line });
        }
    }
}

/// The labels of a series; `at` says where each point is.
fn write(
    scene: &Scene,
    i: usize,
    spots: &[Option<Spot>],
    out: &mut Vec<Label>,
    (auto, radius): (LabelPlace, f32),
    at: &dyn Fn(usize, &Spot) -> (f64, f64),
) {
    let Some(look) = scene.look.series.get(i) else { return };
    if spots.len() > labels::MOST && look.labels.is_some() {
        return;
    }
    for (j, s) in spots.iter().enumerate() {
        let (Some(s), Some(l)) = (s, labels::of(look, j)) else { continue };
        if scene.data.series.get(i).and_then(|d| d.values.get(j).copied().flatten()).is_none() {
            continue;
        }
        let p = at(j, s);
        if !((-0.001..=1.001).contains(&p.0) && (-0.001..=1.001).contains(&p.1)) {
            continue;
        }
        let [x, y] = scene.pair.xy(scene.plot, p);
        let gap = radius + 3.0;
        let (at, align) = match if l.place == LabelPlace::Auto { auto } else { l.place } {
            LabelPlace::Above => ([x, y - gap], (HAlign::Center, VAlign::Bottom)),
            LabelPlace::Below => ([x, y + gap], (HAlign::Center, VAlign::Top)),
            LabelPlace::Left => ([x - gap, y], (HAlign::Right, VAlign::Middle)),
            LabelPlace::Right => ([x + gap, y], (HAlign::Left, VAlign::Middle)),
            _ => ([x, y], (HAlign::Center, VAlign::Middle)),
        };
        out.push(Label { at, lines: labels::lines(l, (scene.data, scene.look), i, j, None), text: l.text, align, moved: l.moved });
    }
}

/// Fits and draws the trendlines of a series, and gives their equations.
pub(super) fn trends(ctx: &mut Ctx, scene: &Scene, i: usize, spots: &[Option<Spot>]) -> Vec<String> {
    let Some(s) = scene.data.series.get(i).filter(|s| !s.trendlines.is_empty() && scene.group.stacking == Stacking::None) else {
        return vec![];
    };
    let pts: Vec<(f64, f64)> = spots.iter().flatten().map(|s| (s.x, s.v)).collect();
    let across = |x: f64| match &scene.pair.across {
        Across::Cats(c) => c.at(x - 1.0),
        Across::Values(v) => v.at(x),
    };
    let window = match &scene.pair.across {
        Across::Cats(c) => (0.5, c.slots as f64 + 0.5),
        Across::Values(v) => (v.min, v.max),
    };
    let mut equations = vec![];
    draw_trendlines(ctx, s, &pts, &|x, y| (across(x), scene.pair.val.at(y)), &|p| scene.pair.xy(scene.plot, p), &mut equations, window);
    equations
}

/// Draws the error bars of a series.
pub(super) fn errors(ctx: &mut Ctx, scene: &Scene, i: usize, spots: &[Option<Spot>]) {
    let Some(look) = scene.look.series.get(i) else { return };
    for (e, bars) in look.errors.iter().enumerate() {
        let Some(line) = stroke(&bars.line, Some([0, 0, 0, 0xFF]), 1.0) else { continue };
        let Across::Values(x) = &scene.pair.across else {
            if !bars.across {
                along(ctx, scene, spots, bars, (line, scene.more.errors.get(i).and_then(|s| s.get(e))), &|s| s.v, &|s, v| {
                    (s.c, scene.pair.val.at(v))
                });
            }
            continue;
        };
        let own = (line, scene.more.errors.get(i).and_then(|s| s.get(e)));
        if bars.across {
            along(ctx, scene, spots, bars, own, &|s| s.x, &|s, v| (x.at(v), scene.pair.val.at(s.v)));
        } else {
            along(ctx, scene, spots, bars, own, &|s| s.v, &|s, v| (s.c, scene.pair.val.at(v)));
        }
    }
}

type Each<'a> = Option<&'a [Vec<Option<f64>>; 2]>;

fn along(
    ctx: &mut Ctx,
    scene: &Scene,
    spots: &[Option<Spot>],
    bars: &gridcraft_model::chart_look::ErrorLook,
    (line, each): ((Rgba, f32), Each),
    value: &dyn Fn(&Spot) -> f64,
    at: &dyn Fn(&Spot, f64) -> (f64, f64),
) {
    let all: Vec<f64> = spots.iter().flatten().map(value).collect();
    let n = all.len() as f64;
    let mean = all.iter().sum::<f64>() / n.max(1.0);
    let deviation = (all.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1.0).max(1.0)).sqrt();
    let end = |amount: &Option<ErrorAmount>, own: Option<&Vec<Option<f64>>>, j: usize, v: f64, sign: f64| {
        Some(match amount.as_ref()? {
            ErrorAmount::Fixed(a) => v + sign * a,
            ErrorAmount::Share(p) => v + sign * v.abs() * p,
            ErrorAmount::Deviation(k) => mean + sign * k * deviation,
            ErrorAmount::StandardError => v + sign * deviation / n.max(1.0).sqrt(),
            // One amount can be for every point.
            ErrorAmount::Each(_) => v + sign * own.and_then(|o| if o.len() == 1 { o.first() } else { o.get(j) }).copied().flatten()?,
        })
    };
    for (j, s) in spots.iter().enumerate().take(MAX_MARKERS) {
        let Some(s) = s else { continue };
        let v = value(s);
        let ends = [end(&bars.plus, each.map(|e| &e[0]), j, v, 1.0), end(&bars.minus, each.map(|e| &e[1]), j, v, -1.0)];
        let from = at(s, v);
        for to in ends.into_iter().flatten().filter(|to| *to != v) {
            let to = at(s, to);
            let inside = |p: (f64, f64)| (p.0.clamp(0.0, 1.0), p.1.clamp(0.0, 1.0));
            if !((0.0..=1.0).contains(&from.0) || from.1 != to.1) {
                continue;
            }
            let (p, q) = (scene.pair.xy(scene.plot, inside(from)), scene.pair.xy(scene.plot, inside(to)));
            segment(ctx, vec![p, q], line, bars.line.dash);
            if bars.caps && inside(to) == to {
                let upright = (p[0] - q[0]).abs() < (p[1] - q[1]).abs();
                let (dx, dy) = if upright { (4.0, 0.0) } else { (0.0, 4.0) };
                segment(ctx, vec![[q[0] - dx, q[1] - dy], [q[0] + dx, q[1] + dy]], line, false);
            }
        }
    }
}
