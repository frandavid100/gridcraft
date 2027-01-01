//! The plot: the pairs of axes, its place and what is drawn in it.

use gridcraft_model::chart_look::{AxesLook, Blanks, ChartLook, Crossing, GroupKind, GroupLook, Stacking};

use super::super::errors;
use super::super::frame::{Bx, value_range};
use super::super::trend::draw_trend_labels;
use super::axes::{Axis, axis_across, axis_values, draw_axis, draw_grid, margins};
use super::cats::Cats;
use super::scale::{Span, ValueScale};
use super::{Chart, ChartData, Ctx, axes, bars, draw_box, placed, points};
use crate::LookData;

pub(super) enum Across {
    Cats(Cats),
    Values(ValueScale),
}

impl Across {
    pub(super) fn crossing(&self, c: Crossing) -> f64 {
        match self {
            Across::Cats(k) => k.crossing(c),
            Across::Values(s) => s.at(s.crossing(c)),
        }
    }
    pub(super) fn reversed(&self) -> bool {
        match self {
            Across::Cats(k) => k.reversed,
            Across::Values(s) => s.reversed,
        }
    }
}

/// Two axes and the series drawn on them.
pub(super) struct Pair<'a> {
    /// The categories go up.
    pub(super) flip: bool,
    pub(super) look: &'a AxesLook,
    pub(super) across: Across,
    pub(super) val: ValueScale,
}

impl Pair<'_> {
    pub(super) fn xy(&self, plot: Bx, (c, v): (f64, f64)) -> [f32; 2] {
        let (x, y) = if self.flip { (v, c) } else { (c, v) };
        [plot.x + x as f32 * plot.w, plot.bottom() - y as f32 * plot.h]
    }
    /// Where bars and areas stand.
    pub(super) fn base(&self) -> f64 {
        self.val.crossing(self.look.cat.crosses)
    }
}

/// The values of a group as they pile up: for each series, where each point starts and ends.
pub(super) fn piled(group: &GroupLook, data: &ChartData, base: Option<f64>) -> Vec<Vec<Option<(Option<f64>, f64)>>> {
    let series = || group.series.iter().filter_map(|i| data.series.get(*i));
    let n = series().map(|s| s.values.len()).max().unwrap_or(0);
    let bars = matches!(group.kind, GroupKind::Column | GroupKind::Bar);
    let totals: Vec<f64> = if group.stacking == Stacking::Percent {
        (0..n).map(|j| series().filter_map(|s| s.values.get(j).copied().flatten()).map(f64::abs).sum()).collect()
    } else {
        vec![]
    };
    let mut up = vec![0.0; n];
    let mut down = vec![0.0; n];
    series()
        .map(|s| {
            (0..n)
                .map(|j| {
                    let v = s.values.get(j).copied().flatten();
                    if group.stacking == Stacking::None {
                        return v.map(|v| (base, v));
                    }
                    // A missing value leaves a pile as it was.
                    let mut v = if bars { v? } else { v.unwrap_or(0.0) };
                    if let Some(t) = totals.get(j) {
                        v = if *t > 0.0 { v / t } else { 0.0 };
                    }
                    let pile = if bars && v < 0.0 { down.get_mut(j)? } else { up.get_mut(j)? };
                    let from = *pile;
                    *pile += v;
                    Some((Some(from), *pile))
                })
                .collect()
        })
        .collect()
}

/// What a unit of the values of a group takes on its axis at point `j`: less than one where they
/// are parts of a whole.
pub(super) fn unit(group: &GroupLook, data: &ChartData, j: usize) -> f64 {
    if group.stacking != Stacking::Percent {
        return 1.0;
    }
    let total: f64 = group.series.iter().filter_map(|i| data.series.get(*i)?.values.get(j).copied().flatten()).map(f64::abs).sum();
    if total > 0.0 { 1.0 / total } else { 0.0 }
}

fn span(groups: &[&GroupLook], data: &ChartData) -> Span {
    let percent = groups.iter().any(|g| g.stacking == Stacking::Percent);
    let mut from_zero = false;
    let mut all: Vec<f64> = vec![];
    for g in groups {
        from_zero |= g.stacking == Stacking::Stacked || g.kind == GroupKind::Area;
        let piles = piled(g, data, None);
        // The axis also takes in the error bars.
        for (s, pile) in g.series.iter().filter_map(|i| data.series.get(*i)).zip(&piles).filter(|(s, _)| !s.errors.is_empty()) {
            all.extend(errors::all_ends(s, false, &s.values, &|j| Some((pile.get(j).copied().flatten()?.1, unit(g, data, j)))));
        }
        all.extend(piles.into_iter().flatten().flatten().map(|(_, v)| v));
    }
    let (lo, hi) = value_range(all.into_iter()).unwrap_or((0.0, 1.0));
    Span { lo, hi, from_zero, percent }
}

fn x_span(groups: &[&GroupLook], data: &ChartData) -> Span {
    let xs = groups.iter().flat_map(|g| &g.series).filter_map(|i| data.series.get(*i)).flat_map(|s| {
        let n = s.values.len();
        (0..n).filter(|j| s.values.get(*j).copied().flatten().is_some()).filter_map(move |j| points::x_of(s, j))
    });
    let ends = groups.iter().flat_map(|g| &g.series).filter_map(|i| data.series.get(*i)).filter(|s| !s.errors.is_empty()).flat_map(|s| {
        let own: Vec<Option<f64>> =
            (0..s.values.len()).map(|j| points::x_of(s, j).filter(|_| s.values.get(j).copied().flatten().is_some())).collect();
        errors::all_ends(s, true, &own, &|j| Some((own.get(j).copied().flatten()?, 1.0)))
    });
    let (lo, hi) = value_range(xs.chain(ends)).unwrap_or((0.0, 1.0));
    Span { lo, hi, from_zero: false, percent: false }
}

struct Maker<'a> {
    chart: &'a Chart,
    data: &'a ChartData,
    look: &'a ChartLook,
    more: &'a LookData,
    groups: Vec<Vec<&'a GroupLook>>,
    spans: Vec<(Span, Option<Span>)>,
}

impl<'a> Maker<'a> {
    /// The plot has its place whatever its labels take.
    fn fixed(&self) -> bool {
        self.look.plot_place.as_ref().is_some_and(|p| p.inner && p.w.is_some() && p.h.is_some())
    }

    fn pair(&self, ctx: &Ctx, at: usize, plot: Bx) -> Option<Pair<'a>> {
        let (look, groups, (span, x)) = (self.look.axes.get(at)?, self.groups.get(at)?, self.spans.get(at)?);
        let flip = groups.iter().any(|g| g.kind == GroupKind::Bar);
        let format = groups.iter().flat_map(|g| &g.series).find_map(|i| self.data.series.get(*i)).map_or("General", |s| s.number_format.as_str());
        let val = axes::fitted(ctx, &look.val, *span, format, if flip { plot.w } else { plot.h }, flip);
        let across = match x {
            Some(x) => Across::Values(axes::fitted(ctx, &look.cat, *x, &self.more.cat_format, plot.w, true)),
            None => {
                let n = groups.iter().flat_map(|g| &g.series).filter_map(|i| self.data.series.get(*i)).map(|s| s.values.len()).max().unwrap_or(0);
                Across::Cats(Cats::new(self.data, self.more, &look.cat, n, look.val.mid_category))
            }
        };
        Some(Pair { flip, look, across, val })
    }

    fn pairs(&self, ctx: &Ctx, plot: Bx) -> Vec<(Pair<'a>, [Axis; 2])> {
        (0..self.look.axes.len())
            .filter_map(|i| self.pair(ctx, i, plot))
            .enumerate()
            .map(|(i, p)| {
                let table = if i == 0 { axes::table_height(ctx, self.chart, self.data, &p) } else { None };
                let axes = [axis_across(ctx, &p, (plot, self.fixed()), table), axis_values(ctx, &p, plot)];
                (p, axes)
            })
            .collect()
    }

    /// What the axes take outside of a plot of this size: left, top, right and bottom.
    fn outside(&self, ctx: &Ctx, plot: Bx, whole: Bx) -> [f32; 4] {
        margins(ctx, self.pairs(ctx, plot).iter().flat_map(|(_, a)| a), plot, whole)
    }

    fn place(&self, ctx: &Ctx, whole: Bx, area: Bx) -> Bx {
        let area = match &self.look.plot_place {
            Some(p) if p.w.is_some() && p.h.is_some() => {
                let b = placed(p, whole);
                if p.inner && b.ok() {
                    return b;
                }
                if b.ok() { b } else { area }
            }
            _ => area,
        };
        let mut plot = Bx { x: area.x + area.w * 0.1, y: area.y, w: area.w * 0.9, h: area.h * 0.85 };
        for _ in 0..3 {
            let [l, t, r, b] = self.outside(ctx, plot, whole);
            // Never less than a third for the plot.
            let fit = |a: f32, b: f32, room: f32| if a + b > room * 0.67 { room * 0.67 / (a + b) } else { 1.0 };
            let (h, v) = (fit(l, r, area.w), fit(t, b, area.h));
            plot = Bx { x: area.x + l * h, y: area.y + t * v, w: area.w - (l + r) * h, h: area.h - (t + b) * v };
        }
        plot
    }
}

pub(super) fn draw(ctx: &mut Ctx, chart: &Chart, data: &ChartData, (look, more): (&ChartLook, &LookData), whole: Bx, area: Bx) {
    let groups: Vec<Vec<&GroupLook>> = (0..look.axes.len()).map(|i| look.groups.iter().filter(|g| g.axes == i).collect()).collect();
    let numeric = |g: &&&GroupLook| matches!(g.kind, GroupKind::Scatter | GroupKind::Bubble);
    let spans = groups.iter().map(|g| (span(g, data), g.iter().any(|g| numeric(&g)).then(|| x_span(g, data)))).collect();
    let maker = Maker { chart, data, look, more, groups, spans };
    let plot = maker.place(ctx, whole, area);
    if !plot.ok() {
        return;
    }
    let pairs = maker.pairs(ctx, plot);
    draw_box(ctx, plot, &look.plot, None, None);
    for (p, a) in &pairs {
        draw_grid(ctx, p, a, plot);
    }
    let mut labels = vec![];
    let mut equations = vec![];
    let mut order: Vec<&GroupLook> = look.groups.iter().collect();
    order.sort_by_key(|g| match g.kind {
        GroupKind::Area => 0,
        GroupKind::Column | GroupKind::Bar => 1,
        GroupKind::Line => 2,
        _ => 3,
    });
    for g in order {
        let Some((pair, _)) = pairs.get(g.axes) else { continue };
        let scene =
            points::Scene { data, look, more, plot, pair, group: g, blanks: if g.kind == GroupKind::Area { Blanks::Zero } else { look.blanks } };
        match g.kind {
            GroupKind::Column | GroupKind::Bar => bars::draw(ctx, &scene, &mut labels, &mut equations),
            GroupKind::Area => points::areas(ctx, &scene, &mut labels, &mut equations),
            _ => points::lines(ctx, &scene, &mut labels, &mut equations),
        }
    }
    let outside = margins(ctx, pairs.iter().flat_map(|(_, a)| a), plot, whole);
    for (p, a) in &pairs {
        for one in a {
            draw_axis(ctx, one, plot, whole, outside);
        }
        let _ = p;
    }
    if let Some((p, _)) = pairs.first() {
        axes::table(ctx, chart, data, look, p, plot);
    }
    labels.into_iter().for_each(|l| l.draw(ctx, whole));
    draw_trend_labels(ctx, plot, &equations);
}
