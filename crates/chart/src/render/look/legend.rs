//! The legend.

use gridcraft_model::LegendPos;
use gridcraft_model::chart_look::{ChartLook, GroupKind, MarkerLook, Paint, Stacking};

use super::super::frame::Bx;
use super::super::legend::cat_label;
use super::super::trend::supports_trendline;
use super::super::{Prim, Rgba, auto_name};
use super::points::marker;
use super::{Chart, ChartData, Ctx, HAlign, LINE, VAlign, colored, draw_box, placed, put, segment, stroke, width, wrap};

/// Most entries that are looked at.
const MOST: usize = 1000;

type Stroke = Option<(Rgba, f32)>;

/// The mark of an entry.
pub(super) enum Key {
    Box(Option<Rgba>, Stroke),
    Line { line: Stroke, dash: &'static [f32], marker: Option<MarkerLook>, color: Rgba },
}

pub(super) fn key_width(k: &Key, size: f32) -> f32 {
    match k {
        Key::Box(..) => size * 0.55,
        Key::Line { line: None, .. } => size,
        Key::Line { .. } => size * 2.0,
    }
}

impl Key {
    /// Draws it about a point.
    pub(super) fn draw(&self, ctx: &mut Ctx, x: f32, y: f32, size: f32) {
        let half = key_width(self, size) / 2.0;
        match self {
            Key::Box(fill, line) => {
                if fill.is_some() || line.is_some() {
                    ctx.out.push(Prim::Rect { x: x - half, y: y - half, w: 2.0 * half, h: 2.0 * half, fill: *fill, stroke: *line, radius: 0.0 });
                }
            }
            Key::Line { line, dash, marker: m, color } => {
                if let Some(s) = line {
                    segment(ctx, vec![[x - half, y], [x + half, y]], *s, *dash);
                }
                if let Some(m) = m {
                    marker(ctx, [x, y], &MarkerLook { size: m.size.min(size), ..*m }, *color);
                }
            }
        }
    }
}

/// The mark of series `i`, or of one of its points.
pub(super) fn key(data: &ChartData, look: &ChartLook, i: usize, point: Option<usize>) -> Option<Key> {
    let (s, own) = (data.series.get(i)?, look.series.get(i)?);
    let group = look.groups.iter().find(|g| g.series.contains(&i))?;
    Some(match group.kind {
        GroupKind::Line | GroupKind::Scatter => {
            let bare = group.kind == GroupKind::Scatter && s.kind == crate::ChartKind::Scatter && !matches!(own.area.line.paint, Paint::Color(_));
            let line = stroke(&own.area.line, Some(s.color), 3.0).filter(|_| !bare);
            Key::Line { line, dash: own.area.line.dash, marker: own.marker, color: s.color }
        }
        _ => {
            let area = point.and_then(|j| own.points.iter().find(|p| p.at == j)).map_or(own.area, |p| p.area);
            let auto = point.map_or(s.color, |j| super::pie::color(data, i, j));
            Key::Box(colored(area.fill, Some(auto)), stroke(&area.line, None, 1.0))
        }
    })
}

fn entries(chart: &Chart, data: &ChartData, look: &ChartLook) -> Vec<(String, Key)> {
    let varied = match look.groups.as_slice() {
        [g] if matches!(g.kind, GroupKind::Pie | GroupKind::Doughnut) => g.vary,
        [g] => {
            g.vary
                && g.series.len() == 1
                && matches!(g.kind, GroupKind::Column | GroupKind::Bar)
                && look.series.first().is_some_and(|s| s.area.fill == Paint::Auto)
        }
        _ => false,
    };
    let mut out: Vec<(String, Key)> = vec![];
    if varied {
        let n = data.series.first().map_or(0, |s| s.values.len()).min(MOST);
        out.extend((0..n).filter_map(|j| Some((cat_label(data, j).into_owned(), key(data, look, 0, Some(j))?))));
    } else {
        // Areas, bars, lines and points, and within each those of the first axes.
        let rank = |k: GroupKind| match k {
            GroupKind::Area => 0,
            GroupKind::Column | GroupKind::Bar => 1,
            GroupKind::Line => 2,
            _ => 3,
        };
        let mut groups: Vec<_> = look.groups.iter().collect();
        groups.sort_by_key(|g| (rank(g.kind), g.axes));
        for i in groups.iter().flat_map(|g| &g.series) {
            if let (Some(s), Some(k)) = (data.series.get(*i), key(data, look, *i, None)) {
                out.push((s.name.clone(), k));
            }
        }
        for s in data.series.iter().filter(|s| supports_trendline(s.kind)) {
            for t in &s.trendlines {
                let name = t.spec.name.clone().unwrap_or_else(|| auto_name(t.spec.kind, &s.name));
                out.push((name, Key::Line { line: Some((t.color, 1.5)), dash: &[2.0, 1.0], marker: None, color: t.color }));
            }
        }
    }
    let mut at = 0;
    out.retain(|_| {
        at += 1;
        !look.legend.hidden.contains(&(at - 1))
    });
    // Beside a pile they go in the same order as in it.
    let piled = |k: GroupKind| look.groups.iter().any(|g| g.stacking != Stacking::None && g.kind == k);
    if !varied
        && look.groups.len() == 1
        && matches!(chart.legend, LegendPos::Left | LegendPos::Right)
        && (piled(GroupKind::Column) || piled(GroupKind::Area))
    {
        out.reverse();
    }
    out
}

/// Draws the legend and gives what is left for the plot.
pub(super) fn draw(ctx: &mut Ctx, chart: &Chart, data: &ChartData, look: &ChartLook, whole: Bx, area: Bx) -> Bx {
    if chart.legend == LegendPos::None {
        return area;
    }
    let entries = entries(chart, data, look);
    let t = look.legend.text;
    let line = t.size * LINE;
    let keys = entries.iter().map(|(_, k)| key_width(k, t.size)).fold(0.0, f32::max);
    let pad = t.size * 0.35;
    // Mark, space and words, and the space before the next one.
    let own = |ctx: &Ctx, text: &str| keys + pad * 2.5 + width(ctx, text, &t);
    let widths: Vec<f32> = entries.iter().map(|(s, _)| own(ctx, s)).collect();
    let (n, widest, total) = (entries.len(), widths.iter().copied().fold(0.0, f32::max), widths.iter().sum::<f32>());
    if n == 0 {
        return area;
    }
    let beside = matches!(chart.legend, LegendPos::Left | LegendPos::Right);
    let inside = |b: Bx| if look.legend.overlay { area } else { b };
    let (b, rest) = match &look.legend.place {
        Some(p) if p.w.is_some_and(|w| w > 0.0) && p.h.is_some_and(|h| h > 0.0) => {
            let b = placed(p, whole);
            let rest = match chart.legend {
                LegendPos::Right if b.x > area.cx() => Bx { w: (b.x - area.x).min(area.w), ..area },
                LegendPos::Left if b.right() < area.cx() => Bx { x: b.right(), w: area.right() - b.right(), ..area },
                LegendPos::Bottom if b.y > area.cy() => Bx { h: (b.y - area.y).min(area.h), ..area },
                LegendPos::Top if b.bottom() < area.cy() => Bx { y: b.bottom(), h: area.bottom() - b.bottom(), ..area },
                _ => area,
            };
            (b, rest)
        }
        at => {
            let mut b = if beside {
                let w = (widest + pad).min(area.w * 0.45);
                let room = w - keys - pad * 2.4;
                let lines: usize = entries.iter().map(|(s, _)| wrap(ctx, s, &t, room, 3).len()).sum();
                let h = (lines as f32 * line * 1.15 + pad).min(area.h);
                Bx { x: if chart.legend == LegendPos::Left { area.x } else { area.right() - w }, y: area.cy() - h / 2.0, w, h }
            } else {
                let columns = if total <= area.w { n } else { ((area.w / widest) as usize).clamp(1, n) };
                let w = if columns == n { total + pad } else { (columns as f32 * widest + pad).min(area.w) };
                let h = (n.div_ceil(columns) as f32 * line * 1.15 + pad).min(area.h * 0.5);
                Bx { x: area.cx() - w / 2.0, y: if chart.legend == LegendPos::Top { area.y } else { area.bottom() - h }, w, h }
            };
            if let Some(p) = at {
                (b.x, b.y) = (whole.x + p.x * whole.w, whole.y + p.y * whole.h);
            }
            let gap = pad * 1.5;
            let rest = match chart.legend {
                LegendPos::Left => Bx { x: area.x + b.w + gap, w: area.w - b.w - gap, ..area },
                LegendPos::Right => Bx { w: area.w - b.w - gap, ..area },
                LegendPos::Top => Bx { y: area.y + b.h + gap, h: area.h - b.h - gap, ..area },
                _ => Bx { h: area.h - b.h - gap, ..area },
            };
            (b, rest)
        }
    };
    draw_box(ctx, b, &look.legend.area, None, None);
    let rows = ((b.h / line + 0.15) as usize).clamp(1, n);
    let columns = n.div_ceil(rows);
    let rows = n.div_ceil(columns);
    let (pitch, high) = (b.w / columns as f32, b.h / rows as f32);
    let mut x = b.x + (b.w - total).max(0.0) / 2.0;
    for (i, ((text, k), own)) in entries.iter().zip(&widths).enumerate() {
        // A single row takes what each one needs; the rest go in columns.
        let single = rows == 1 && total <= b.w + 1.0;
        let left = if single { x } else { b.x + (i % columns) as f32 * pitch };
        x += own;
        let y = b.y + ((i / columns) as f32 + 0.5) * high;
        k.draw(ctx, left + pad * 0.7 + keys / 2.0, y, t.size);
        let from = left + pad * 1.4 + keys;
        let room = if single { *own } else { pitch - keys - pad * 1.4 };
        let lines = if width(ctx, text, &t) <= room { vec![text.clone()] } else { wrap(ctx, text, &t, room, ((high / line + 0.2) as usize).max(1)) };
        put(ctx, [from, y], &lines, &t, (HAlign::Left, VAlign::Middle), 0.0);
    }
    inside(rest)
}
