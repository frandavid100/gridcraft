use super::frame::{Bx, value_range};
use super::lines::decimate;
use super::{
    ChartKind, Ctx, HAlign, LABEL_SIZE, LineDash, MAX_LINE_PTS, MAX_POINTS, MAX_TRENDLINES, Prim, Rgba, SeriesData, TrendlineKind, VAlign,
    fit_trendline, moving_average,
};

// ---------------------------------------------------------------- trendlines

/// Samples along a regression trendline.
const TREND_STEPS: usize = 200;

/// Whether series drawn as `k` show trendlines (Excel offers them on 2-D unstacked column,
/// bar, line, area, scatter and bubble charts).
pub fn supports_trendline(k: ChartKind) -> bool {
    use ChartKind::*;
    matches!(k, ColumnClustered | BarClustered | Line | LineMarkers | Area | Scatter | ScatterLines | Bubble)
}

/// A forecast distance as drawn: finite, non-negative and bounded.
fn forecast(v: f64) -> f64 {
    if v.is_finite() && v > 0.0 { v.min(1e9) } else { 0.0 }
}

/// Most empty category slots a forward forecast may add after `ncat` categories: four times the
/// data (at least 32), and never past `MAX_POINTS` (the most points a series keeps; fewer once a
/// chart has more than 20 series, see `points_per_series`) in total. A
/// larger forecast would shrink every column to nothing.
pub(super) fn max_forward_slots(ncat: usize) -> f64 {
    (ncat.saturating_mul(4).max(32)).min(MAX_POINTS.saturating_sub(ncat)) as f64
}

/// Longest forward forecast among `s`'s regression trendlines.
pub(super) fn max_forward(s: &SeriesData) -> f64 {
    s.trendlines.iter().filter(|t| !matches!(t.spec.kind, TrendlineKind::MovingAverage(_))).map(|t| forecast(t.spec.forward)).fold(0.0, f64::max)
}

/// Longest backward forecast among `s`'s regression trendlines.
pub(super) fn max_backward(s: &SeriesData) -> f64 {
    s.trendlines.iter().filter(|t| !matches!(t.spec.kind, TrendlineKind::MovingAverage(_))).map(|t| forecast(t.spec.backward)).fold(0.0, f64::max)
}

type ClippedSegment = ((f64, f64), (f64, f64), bool, bool);

/// Liang–Barsky: the part of segment `a`–`b` inside the unit square, with whether the start and
/// end were cut.
fn clip_segment(a: (f64, f64), b: (f64, f64)) -> Option<ClippedSegment> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for (p, q) in [(-dx, a.0), (dx, 1.0 - a.0), (-dy, a.1), (dy, 1.0 - a.1)] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                t0 = t0.max(r);
            } else {
                if r < t0 {
                    return None;
                }
                t1 = t1.min(r);
            }
        }
    }
    Some(((a.0 + t0 * dx, a.1 + t0 * dy), (a.0 + t1 * dx, a.1 + t1 * dy), t0 > 0.0, t1 < 1.0))
}

/// Clips a sampled polyline in plot fractions (`None` = gap) to the plot box (the unit
/// square), returning the visible runs.
pub(super) fn clip_unit(pts: &[Option<(f64, f64)>]) -> Vec<Vec<(f64, f64)>> {
    const LIM: f64 = 1e9;
    let ok = |p: &(f64, f64)| p.0.is_finite() && p.1.is_finite();
    let cl = |p: (f64, f64)| (p.0.clamp(-LIM, LIM), p.1.clamp(-LIM, LIM));
    let mut runs: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut run: Vec<(f64, f64)> = Vec::new();
    for w in pts.windows(2) {
        let seg = match w {
            [Some(a), Some(b)] if ok(a) && ok(b) => clip_segment(cl(*a), cl(*b)),
            _ => None,
        };
        match seg {
            Some((p, q, cut_start, cut_end)) => {
                if cut_start || run.is_empty() {
                    if run.len() >= 2 {
                        runs.push(std::mem::take(&mut run));
                    }
                    run.clear();
                    run.push(p);
                }
                run.push(q);
                if cut_end {
                    runs.push(std::mem::take(&mut run));
                }
            }
            None => {
                if run.len() >= 2 {
                    runs.push(std::mem::take(&mut run));
                }
                run.clear();
            }
        }
    }
    if run.len() >= 2 {
        runs.push(run);
    }
    runs
}

/// Draws `s`'s trendlines fitted to its plotted points `pts` (data x, y). `frac` maps data to
/// fractions of the plot box (0..1 inside, along the x and y axes), `px` fractions to pixels.
/// Its equation and R² are appended to `labels`. Degenerate fits draw nothing.
pub(super) fn draw_trendlines(
    ctx: &mut Ctx,
    s: &SeriesData,
    pts: &[(f64, f64)],
    frac: &dyn Fn(f64, f64) -> (f64, f64),
    px: &dyn Fn((f64, f64)) -> [f32; 2],
    labels: &mut Vec<TrendLabel>,
    window: (f64, f64),
) {
    let Some((xlo, xhi)) = value_range(pts.iter().map(|p| p.0)) else { return };
    for t in s.trendlines.iter().take(MAX_TRENDLINES) {
        let spec = &t.spec;
        let mut texts = vec![];
        let samples: Vec<Option<(f64, f64)>> = match spec.kind {
            TrendlineKind::MovingAverage(p) => moving_average(pts, p).into_iter().map(|(x, y)| Some(frac(x, y))).collect(),
            _ => {
                let Some(fit) = fit_trendline(spec, pts) else { continue };
                // Sample only the part of the forecast that is on the plot.
                let (lo, hi) = ((xlo - forecast(spec.backward)).max(window.0), (xhi + forecast(spec.forward)).min(window.1));
                if spec.display_equation {
                    texts.push(fit.equation());
                }
                if spec.display_r_squared {
                    texts.push(fit.r_squared());
                }
                (0..=TREND_STEPS)
                    .map(|i| {
                        let x = lo + (hi - lo) * i as f64 / TREND_STEPS as f64;
                        fit.eval(x).map(|y| frac(x, y))
                    })
                    .collect()
            }
        };
        let width = spec.width.filter(|w| w.is_finite()).unwrap_or(1.5).clamp(0.25, 12.0);
        let dash = spec.dash != Some(LineDash::Solid);
        let mut end = None;
        for run in clip_unit(&samples) {
            let line = decimate(run.into_iter().map(px).collect(), MAX_LINE_PTS);
            if line.len() >= 2 {
                end = line.last().copied();
                ctx.out.push(Prim::Line { pts: line, color: t.color, width, dash });
            }
        }
        // (A line that is all out of the plot has its label at the right.)
        if !texts.is_empty() {
            labels.push(TrendLabel { lines: texts, end: end.unwrap_or_else(|| px((1.0, 1.0))), color: t.color });
        }
    }
}

/// The equation and R² of a trendline, which go at the end of its line in its color.
pub(super) struct TrendLabel {
    lines: Vec<String>,
    end: [f32; 2],
    color: Rgba,
}

/// Most points of what is drawn that labels look at.
const MOST_SEEN: usize = 20_000;

/// Text in `c` that can be read on white.
fn readable(c: Rgba) -> Rgba {
    const MOST: f32 = 120.0;
    let [r, g, b, a] = c.map(f32::from);
    let light = 0.3 * r + 0.59 * g + 0.11 * b;
    let k = if light > MOST { MOST / light } else { 1.0 };
    [(r * k) as u8, (g * k) as u8, (b * k) as u8, a as u8]
}

/// What is already drawn in the plot, which a label should not cover: points of its lines, bars
/// and markers, and its texts as boxes.
fn drawn(ctx: &Ctx, plot: Bx) -> (Vec<[f32; 2]>, Vec<Bx>) {
    let (mut points, mut texts) = (vec![], vec![]);
    for p in &ctx.out {
        match p {
            Prim::Circle { cx, cy, .. } => points.push([*cx, *cy]),
            // Not the back of the plot.
            Prim::Rect { x, y, w, h, .. } if *w < plot.w * 0.9 && *h < plot.h * 0.9 || w.min(*h) < plot.w.min(plot.h) * 0.3 => {
                points.extend(
                    (0..=8)
                        .flat_map(|i| (0..=2).map(move |j| (i as f32 / 8.0, j as f32 / 2.0)))
                        .map(|(i, j)| if w > h { [x + w * i, y + h * j] } else { [x + w * j, y + h * i] }),
                );
            }
            // Not the gridlines.
            Prim::Line { pts, .. } if pts.len() > 2 || pts.windows(2).all(|w| matches!(w, [a, b] if a[0] != b[0] && a[1] != b[1])) => {
                for w in pts.windows(2) {
                    let [a, b] = w else { continue };
                    let n = ((b[0] - a[0]).hypot(b[1] - a[1]) / 6.0).ceil().clamp(1.0, 60.0) as usize;
                    points.extend((0..=n).map(|i| i as f32 / n as f32).map(|t| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]));
                }
            }
            Prim::Text { x, y, text, size, align, valign, .. } => {
                let (w, h) = (ctx.tw(text, *size), size * 1.2);
                let x = match align {
                    HAlign::Left => *x,
                    HAlign::Center => x - w / 2.0,
                    HAlign::Right => x - w,
                };
                let y = match valign {
                    VAlign::Top => *y,
                    VAlign::Middle => y - h / 2.0,
                    VAlign::Bottom => y - h,
                };
                texts.push(Bx { x, y, w, h });
            }
            _ => {}
        }
        if points.len() > MOST_SEEN {
            break;
        }
    }
    (points, texts)
}

/// Draws each label by the end of its line, where it covers least of what is drawn.
pub(super) fn draw_trend_labels(ctx: &mut Ctx, plot: Bx, labels: &[TrendLabel]) {
    const GAP: f32 = 5.0;
    if labels.is_empty() {
        return;
    }
    let lh = LABEL_SIZE * 1.3;
    let (points, mut texts) = drawn(ctx, plot);
    for l in labels {
        let lines: Vec<String> = l.lines.iter().map(|t| ctx.fit(t, LABEL_SIZE, plot.w - 8.0)).collect();
        let w = lines.iter().map(|t| ctx.tw(t, LABEL_SIZE)).fold(0.0, f32::max);
        let h = lh * lines.len() as f32;
        let cost = |b: &Bx| {
            let over = |t: &&Bx| t.x < b.x + b.w && b.x < t.x + t.w && t.y < b.y + b.h && b.y < t.y + t.h;
            let inside = |p: &&[f32; 2]| p[0] > b.x - 2.0 && p[0] < b.x + b.w + 2.0 && p[1] > b.y - 1.0 && p[1] < b.y + b.h + 1.0;
            let far = (b.x + b.w - l.end[0]).abs() * 0.5 + (b.cy() - l.end[1]).abs();
            texts.iter().filter(over).count() as f32 * 1000.0 + points.iter().filter(inside).count() as f32 * 12.0 + far
        };
        let right = plot.right() - 4.0 - w;
        let (top, bottom) = (plot.y + 2.0, (plot.bottom() - h - 2.0).max(plot.y + 2.0));
        let best = (0..=3)
            .flat_map(|i| (-8i16..=8).map(move |j| (i as f32, f32::from(j))))
            .map(|(i, j)| {
                let y = if j > 0.0 { l.end[1] + GAP + (j - 1.0) * lh } else { l.end[1] - GAP - h + j * lh };
                Bx { x: (l.end[0].min(right + w) - w - i * w / 2.0).max(plot.x + 2.0), y: y.clamp(top, bottom), w, h }
            })
            .map(|b| (cost(&b), b))
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let Some((_, b)) = best else { continue };
        // It can be read over a bar or a dark plot.
        ctx.rect(b.x - 2.0, b.y, b.w + 4.0, b.h, [0xFF, 0xFF, 0xFF, 0xD8], None);
        for (i, t) in lines.iter().enumerate() {
            let y = b.y + i as f32 * lh;
            if y + lh <= plot.bottom() + 1.0 {
                ctx.text(b.right(), y, t, LABEL_SIZE, readable(l.color), (HAlign::Right, VAlign::Top));
            }
        }
        texts.push(b);
    }
}
