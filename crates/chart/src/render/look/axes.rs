//! Axes: their labels, titles, marks and gridlines, and the room they need.

use gridcraft_model::chart_look::{AxisLook, ChartLook, Crossing, LabelSide, TextLook};

use super::super::frame::Bx;
use super::cats::Cats;
use super::legend::{key, key_width};
use super::plot::{Across, Pair};
use super::scale::{Span, ValueScale};
use super::{Chart, ChartData, Ctx, GREY, HAlign, LINE, VAlign, clip, draw_box, placed, put, segment, stroke, width, wrap};
use crate::render::Fmt;

/// Length of a mark, and space between the axis and its labels.
const TICK: f32 = 5.0;
/// Most columns and rows of a data table.
const TABLE: (usize, usize) = (128, 32);

/// An axis as it goes on the chart.
pub(super) struct Axis {
    vertical: bool,
    deleted: bool,
    look: AxisLook,
    /// Where it stands on the other axis: from the left, or from the bottom.
    at: f64,
    /// Its labels go right of it, or above.
    far: bool,
    labels_at: f64,
    labels: Vec<(f64, Vec<String>)>,
    turn: f32,
    ticks: Vec<f64>,
    grid: Vec<f64>,
    /// How far the labels go.
    depth: f32,
    levels: Vec<Vec<(f64, f64, String)>>,
    /// Room for a data table in place of labels, and for its names at the left.
    table: Option<(f32, f32)>,
}

/// Width and height of some lines once turned.
fn turned(ctx: &Ctx, lines: &[String], t: &TextLook, turn: f32) -> (f32, f32) {
    let w = lines.iter().map(|l| width(ctx, l, t)).fold(0.0, f32::max);
    let h = lines.len() as f32 * t.size * LINE;
    let (sin, cos) = turn.to_radians().sin_cos();
    (w * cos.abs() + h * sin.abs(), w * sin.abs() + h * cos.abs())
}

/// The scale of a value axis `length` long, with as many steps as its labels let.
pub(super) fn fitted(ctx: &Ctx, look: &AxisLook, span: Span, format: &str, length: f32, across: bool) -> ValueScale {
    let most = f64::from(length / (look.text.size * if across { 3.0 } else { 1.7 })).clamp(1.0, 10.0);
    let scale = ValueScale::new(look, span, format, most);
    if !across || look.major.is_some() {
        return scale;
    }
    let widest = scale.ticks().into_iter().map(|v| width(ctx, &scale.text(v), &look.text)).fold(0.0, f32::max);
    let room = f64::from(length / (widest + look.text.size).max(1.0));
    if room < most { ValueScale::new(look, span, format, room.max(1.0)) } else { scale }
}

/// Where the labels go: the place, and whether they are beyond it.
fn side(look: &AxisLook, at: f64, reversed: bool) -> (f64, bool) {
    let (start, end) = if reversed { (1.0, 0.0) } else { (0.0, 1.0) };
    match look.labels {
        LabelSide::Low => (start, reversed),
        LabelSide::High => (end, !reversed),
        _ => (at, (look.crosses == Crossing::Max) != reversed),
    }
}

pub(super) fn axis_values(ctx: &Ctx, p: &Pair, plot: Bx) -> Axis {
    let look = &p.look.val;
    value_axis(ctx, &p.val, look, (p.across.crossing(look.crosses), p.across.reversed()), !p.flip, plot)
}

fn value_axis(ctx: &Ctx, scale: &ValueScale, look: &AxisLook, (at, reversed): (f64, bool), vertical: bool, plot: Bx) -> Axis {
    let ticks: Vec<f64> = scale.ticks();
    let at_of: Vec<f64> = ticks.iter().map(|v| scale.at(*v)).collect();
    let (labels_at, far) = side(look, at, reversed);
    let shown = !look.deleted && look.labels != LabelSide::None;
    let labels: Vec<(f64, Vec<String>)> = if shown { ticks.iter().zip(&at_of).map(|(v, t)| (*t, vec![scale.text(*v)])).collect() } else { vec![] };
    let mut turn = look.text.turn.unwrap_or(0.0);
    let widest = labels.iter().map(|(_, l)| turned(ctx, l, &look.text, 0.0).0).fold(0.0, f32::max);
    if !vertical && look.text.turn.is_none() && widest * labels.len() as f32 > plot.w * 1.1 {
        turn = if look.text.size * LINE * 1.5 * labels.len() as f32 > plot.w { -90.0 } else { -45.0 };
    }
    let depth = depth(ctx, &labels, look, turn, vertical);
    Axis {
        vertical,
        deleted: look.deleted,
        look: look.clone(),
        at,
        far,
        labels_at,
        labels,
        turn,
        ticks: at_of.clone(),
        grid: at_of,
        depth,
        levels: vec![],
        table: None,
    }
}

fn depth(ctx: &Ctx, labels: &[(f64, Vec<String>)], look: &AxisLook, turn: f32, vertical: bool) -> f32 {
    let size = |l: &[String]| turned(ctx, l, &look.text, turn);
    let deep = labels.iter().map(|(_, l)| if vertical { size(l).0 } else { size(l).1 }).fold(0.0, f32::max);
    if labels.is_empty() { 0.0 } else { deep + TICK + 2.0 }
}

pub(super) fn axis_across(ctx: &Ctx, p: &Pair, (plot, fixed): (Bx, bool), table: Option<(f32, f32)>) -> Axis {
    let look = &p.look.cat;
    let place = (p.val.at(p.base()), p.val.reversed);
    let cats = match &p.across {
        Across::Values(s) => return value_axis(ctx, s, look, place, p.flip, plot),
        Across::Cats(c) => c,
    };
    let (labels_at, far) = side(look, place.0, place.1);
    let shown = !look.deleted && look.labels != LabelSide::None && table.is_none();
    let (labels, turn) = if shown {
        {
            // What there is at the left of a plot that doesn't move for its labels.
            let beside = if fixed && !far { plot.x + labels_at as f32 * plot.w - TICK - 1.0 } else { plot.w * 0.35 };
            category_labels(ctx, cats, look, p.flip.then_some(beside), plot)
        }
    } else {
        (vec![], 0.0)
    };
    let step = look.tick_skip.unwrap_or(1).max(cats.slots / 400 + 1);
    let ticks: Vec<f64> = (0..=cats.slots).step_by(step).map(|s| cats.border(s as f64)).collect();
    let levels = if shown { cats.levels.clone() } else { vec![] };
    let mut depth = depth(ctx, &labels, look, turn, p.flip);
    depth += levels.len() as f32 * look.text.size * LINE * 1.3;
    if let Some((height, _)) = table {
        depth = height;
    }
    Axis {
        vertical: p.flip,
        deleted: look.deleted,
        look: look.clone(),
        at: place.0,
        far,
        labels_at,
        labels,
        turn,
        grid: ticks.clone(),
        ticks,
        depth,
        levels: levels.iter().map(|l| l.iter().map(|(a, b, t)| (cats.border(*a), cats.border(*b), t.clone())).collect()).collect(),
        table,
    }
}

/// The labels of the categories, and how they turn: across in several lines if they fit, and else
/// slanted, upright or only some of them.
fn category_labels(ctx: &Ctx, cats: &Cats, look: &AxisLook, beside: Option<f32>, plot: Bx) -> (Vec<(f64, Vec<String>)>, f32) {
    let t = &look.text;
    let line = t.size * LINE;
    let length = if beside.is_some() { plot.h } else { plot.w };
    let apart = match cats.marks.as_slice() {
        [a, b, ..] => (cats.at(b.0) - cats.at(a.0)).abs() as f32 * length,
        _ => length,
    };
    let skip_for = |room: f32| if cats.spaced { 1 } else { (room / apart.max(1e-6)).ceil().clamp(1.0, 1e6) as usize };
    let pick = |skip: usize| cats.marks.iter().step_by(skip.max(1));
    if let Some(beside) = beside {
        let skip = look.label_skip.unwrap_or_else(|| skip_for(line * 0.95));
        let turn = look.text.turn.unwrap_or(0.0);
        let most = ((apart * skip as f32 / line) as usize).clamp(2, 4);
        let room = if turn.abs() > 60.0 { apart * skip as f32 } else { beside.max(t.size) };
        let lines = |s: &str| wrap(ctx, s, t, room, most);
        return (pick(skip).map(|(at, s)| (cats.at(*at), lines(s))).collect(), turn);
    }
    let sample = || pick((cats.marks.len() / 500).max(1)).map(|(_, s)| s.as_str());
    let widest = sample().map(|s| width(ctx, s, t)).fold(0.0, f32::max);
    let word = sample().flat_map(str::split_whitespace).map(|s| width(ctx, s, t)).fold(0.0, f32::max);
    let fixed = look.label_skip;
    let room = |skip: usize| apart * skip as f32;
    let space = line * 0.3;
    // Turned as the file says, or across if the words fit in what each label has.
    let turn = match t.turn {
        Some(turn) => turn,
        None if widest + space <= room(fixed.unwrap_or(1)) || (word <= room(fixed.unwrap_or(1)) && line * 3.0 < plot.h * 0.4) => 0.0,
        None if line * 1.4 <= room(fixed.unwrap_or(1)) => -45.0,
        None => -90.0,
    };
    let skip = fixed.unwrap_or_else(|| {
        if turn != 0.0 {
            skip_for(line * 0.95 / turn.to_radians().sin().abs().max(0.3))
        } else if word <= apart {
            1
        } else {
            skip_for(word + space)
        }
    });
    let long = plot.h * 0.6;
    let lines = |s: &str| {
        if turn == 0.0 { wrap(ctx, s, t, room(skip).max(t.size), 5) } else { vec![clip(ctx, s, t, long)] }
    };
    (pick(skip).map(|(at, s)| (cats.at(*at), lines(s))).collect(), turn)
}

/// Room the axes need outside of the plot: left, top, right and bottom.
pub(super) fn margins<'a>(ctx: &Ctx, axes: impl Iterator<Item = &'a Axis>, plot: Bx, whole: Bx) -> [f32; 4] {
    let mut out = [0.0f32; 4];
    let mut titles = [0.0f32; 4];
    for a in axes {
        let near = if a.vertical { 0 } else { 3 };
        let far = if a.vertical { 2 } else { 1 };
        let at = if a.far { far } else { near };
        // Labels beside an axis that is inside of the plot can fit there.
        let inside = if a.far { 1.0 - a.labels_at } else { a.labels_at } as f32 * if a.vertical { plot.w } else { plot.h };
        if let Some(m) = out.get_mut(at) {
            *m = m.max(a.depth - inside).max(0.0);
        }
        if let Some((_, stub)) = a.table {
            out[0] = out[0].max(stub);
        }
        let half = |l: Option<&(f64, Vec<String>)>| l.map_or((0.0, 0.0), |l| turned(ctx, &l.1, &a.look.text, a.turn));
        if a.vertical && !a.labels.is_empty() {
            out[1] = out[1].max(a.look.text.size * LINE * 0.5);
            out[3] = out[3].max(a.look.text.size * LINE * 0.5);
        } else if a.labels.last().is_some_and(|l| l.0 > 0.99) && a.turn == 0.0 {
            out[2] = out[2].max(half(a.labels.last()).0 / 2.0);
        }
        if let Some((_, h)) = title_size(ctx, a, whole)
            && let Some(m) = titles.get_mut(at)
        {
            *m += h;
        }
    }
    for (m, t) in out.iter_mut().zip(titles) {
        *m += t;
    }
    out
}

fn title_turn(a: &Axis) -> Option<f32> {
    let (_, look) = a.look.title.as_ref()?;
    Some(look.text.turn.unwrap_or(if a.vertical { -90.0 } else { 0.0 }))
}

fn title_lines(ctx: &Ctx, a: &Axis, whole: Bx) -> Option<Vec<String>> {
    let (text, look) = a.look.title.as_ref()?;
    let long = if title_turn(a)?.abs() > 45.0 { whole.h } else { whole.w * if a.vertical { 0.3 } else { 0.9 } };
    Some(wrap(ctx, text, &look.text, long * 0.9, 6))
}

/// The title's length along its axis and the room it takes from the plot.
fn title_size(ctx: &Ctx, a: &Axis, whole: Bx) -> Option<(f32, f32)> {
    if a.deleted {
        return None;
    }
    let (w, h) = turned(ctx, &title_lines(ctx, a, whole)?, &a.look.title.as_ref()?.1.text, title_turn(a)?);
    let gap = a.look.text.size * 0.4;
    Some(if a.vertical { (h, w + gap) } else { (w, h + gap) })
}

pub(super) fn draw_grid(ctx: &mut Ctx, p: &Pair, axes: &[Axis; 2], plot: Bx) {
    for (a, look) in axes.iter().zip([&p.look.cat, &p.look.val]) {
        let Some((line, s)) = look.grid.and_then(|g| Some((g, stroke(&g, Some(GREY), 1.0)?))) else { continue };
        for t in a.grid.iter().map(|t| *t as f32) {
            let pts = if a.vertical {
                let y = plot.bottom() - t * plot.h;
                vec![[plot.x, y], [plot.right(), y]]
            } else {
                let x = plot.x + t * plot.w;
                vec![[x, plot.y], [x, plot.bottom()]]
            };
            segment(ctx, pts, s, line.dash);
        }
    }
}

pub(super) fn draw_axis(ctx: &mut Ctx, a: &Axis, plot: Bx, whole: Bx, outside: [f32; 4]) {
    if a.deleted {
        return;
    }
    // From along and across the axis to the chart.
    let point = |t: f64, off: f64, more: f32| {
        if a.vertical {
            [plot.x + off as f32 * plot.w + more, plot.bottom() - t as f32 * plot.h]
        } else {
            [plot.x + t as f32 * plot.w, plot.bottom() - off as f32 * plot.h - more]
        }
    };
    if let Some(s) = stroke(&a.look.line, Some(GREY), 1.0) {
        segment(ctx, vec![point(0.0, a.at, 0.0), point(1.0, a.at, 0.0)], s, a.look.line.dash);
        let out = if a.far { TICK } else { -TICK };
        let from = if a.look.ticks.inside { -out } else { 0.0 };
        let to = if a.look.ticks.outside { out } else { 0.0 };
        if from != to {
            for t in &a.ticks {
                segment(ctx, vec![point(*t, a.at, from), point(*t, a.at, to)], s, false);
            }
        }
    }
    let t = a.look.text;
    let sign = if a.far { 1.0 } else { -1.0 };
    let gap = (TICK + 1.0) * sign;
    for (along, lines) in &a.labels {
        let at = point(*along, a.labels_at, gap);
        if a.vertical && a.turn == 0.0 {
            put(ctx, at, lines, &t, (if a.far { HAlign::Left } else { HAlign::Right }, VAlign::Middle), 0.0);
        } else if a.vertical {
            let half = turned(ctx, lines, &t, a.turn).0 / 2.0;
            put(ctx, [at[0] + half * sign, at[1]], lines, &t, (HAlign::Center, VAlign::Middle), a.turn);
        } else if a.turn == 0.0 {
            put(ctx, at, lines, &t, (HAlign::Center, if a.far { VAlign::Bottom } else { VAlign::Top }), 0.0);
        } else {
            let align = if (a.turn < 0.0) != a.far { HAlign::Right } else { HAlign::Left };
            put(ctx, at, lines, &t, (align, VAlign::Middle), a.turn);
        }
    }
    levels(ctx, a, &point);
    title(ctx, a, plot, whole, outside);
}

/// The outer levels of the categories, with a line between their groups.
fn levels(ctx: &mut Ctx, a: &Axis, point: &dyn Fn(f64, f64, f32) -> [f32; 2]) {
    let t = a.look.text;
    let row = t.size * LINE * 1.3;
    let sign = if a.far { 1.0 } else { -1.0 };
    let inner = a.depth - row * a.levels.len() as f32;
    for (k, level) in a.levels.iter().enumerate() {
        let near = inner + k as f32 * row;
        for (from, to, text) in level {
            let (p, q) = (point(*from, a.labels_at, 0.0), point(*to, a.labels_at, 0.0));
            let room = (p[0] - q[0]).abs().max((p[1] - q[1]).abs());
            let text = clip(ctx, text, &t, room);
            let at = point((from + to) / 2.0, a.labels_at, (near + row / 2.0) * sign);
            put(ctx, at, &[text], &t, (HAlign::Center, VAlign::Middle), if a.vertical { -90.0 } else { 0.0 });
            if let Some(s) = stroke(&a.look.line, Some(GREY), 1.0) {
                for end in [*from, *to] {
                    segment(ctx, vec![point(end, a.labels_at, 0.0), point(end, a.labels_at, (near + row) * sign)], s, false);
                }
            }
        }
    }
}

fn title(ctx: &mut Ctx, a: &Axis, plot: Bx, whole: Bx, outside: [f32; 4]) {
    let (Some((_, look)), Some(lines), Some(turn), Some((_, room))) =
        (a.look.title.as_ref(), title_lines(ctx, a, whole), title_turn(a), title_size(ctx, a, whole))
    else {
        return;
    };
    let (w, h) = turned(ctx, &lines, &look.text, turn);
    let [l, t, r, b] = outside;
    let centre = match (&look.place, a.vertical, a.far) {
        (Some(p), _, _) => {
            let at = placed(p, whole);
            [at.x + w / 2.0 + look.text.size * 0.2, at.y + h / 2.0 + look.text.size * 0.2]
        }
        (None, true, false) => [plot.x - l + w / 2.0, plot.cy()],
        (None, true, true) => [plot.right() + r - w / 2.0, plot.cy()],
        (None, false, false) => [plot.cx(), plot.bottom() + b - room + (room + h) / 2.0],
        (None, false, true) => [plot.cx(), plot.y - t + h / 2.0],
    };
    let centre = [centre[0].clamp(w / 2.0, (whole.w - w / 2.0).max(w / 2.0)), centre[1].clamp(h / 2.0, (whole.h - h / 2.0).max(h / 2.0))];
    draw_box(ctx, Bx { x: centre[0] - w / 2.0, y: centre[1] - h / 2.0, w, h }, &look.area, None, None);
    put(ctx, centre, &lines, &look.text, (HAlign::Center, VAlign::Middle), turn);
}

/// The height of the data table under the plot, and the width of its names.
pub(super) fn table_height(ctx: &Ctx, chart: &Chart, data: &ChartData, p: &Pair) -> Option<(f32, f32)> {
    let settings = chart.data_table.as_ref()?;
    let Across::Cats(c) = &p.across else { return None };
    if p.flip || c.slots > TABLE.0 || data.series.len() > TABLE.1 {
        return None;
    }
    let t = &p.look.cat.text;
    let names = data.series.iter().map(|s| width(ctx, &s.name, t)).fold(0.0, f32::max);
    let keys = if settings.show_keys { t.size * 2.5 } else { 0.0 };
    Some(((data.series.len() + 1) as f32 * t.size * 1.4, names + keys + 8.0))
}

pub(super) fn table(ctx: &mut Ctx, chart: &Chart, data: &ChartData, look: &ChartLook, p: &Pair, plot: Bx) {
    let (Some(settings), Some((height, stub)), Across::Cats(c)) = (&chart.data_table, table_height(ctx, chart, data, p), &p.across) else { return };
    let t = p.look.cat.text;
    let row = t.size * 1.4;
    let (x0, top) = (plot.x - stub, plot.bottom());
    let slot = plot.w / c.slots as f32;
    let centre = |j: usize| plot.x + (j as f32 + 0.5) * slot;
    let cell = |ctx: &mut Ctx, j: usize, r: usize, text: &str| {
        let text = clip(ctx, text, &t, slot - 2.0);
        put(ctx, [centre(j), top + (r as f32 + 0.5) * row], &[text], &t, (HAlign::Center, VAlign::Middle), 0.0);
    };
    for (j, (_, label)) in c.marks.iter().enumerate().take(c.slots) {
        cell(ctx, j, 0, label);
    }
    for (i, s) in data.series.iter().enumerate() {
        let format = Fmt::new(&s.number_format);
        for (j, v) in s.values.iter().enumerate().take(c.slots) {
            if let Some(v) = v {
                cell(ctx, j, i + 1, &format.format(*v, None));
            }
        }
        let y = top + (i as f32 + 1.5) * row;
        if settings.show_keys
            && let Some(k) = key(data, look, i, None)
        {
            k.draw(ctx, x0 + 3.0 + key_width(&k, t.size) / 2.0, y, t.size);
        }
        put(ctx, [plot.x - 4.0, y], &[s.name.clone()], &t, (HAlign::Right, VAlign::Middle), 0.0);
    }
    let s = stroke(&p.look.cat.line, Some(GREY), 1.0).unwrap_or((GREY, 1.0));
    let rows = data.series.len() + 1;
    let across = |r: usize| vec![[if r == 0 { plot.x } else { x0 }, top + r as f32 * row], [plot.right(), top + r as f32 * row]];
    let down = |x: f32, from: f32| vec![[x, top + from], [x, top + height]];
    let mut lines = vec![];
    if settings.horizontal_border {
        lines.extend((1..rows).map(across));
    }
    if settings.vertical_border {
        lines.extend((0..c.slots).map(|j| down(plot.x + j as f32 * slot, 0.0)));
    }
    if settings.outline {
        lines.extend([across(rows), across(1), down(x0, row), down(plot.right(), 0.0)]);
    }
    for l in lines {
        segment(ctx, l, s, false);
    }
}
