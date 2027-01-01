//! Draws a chart as its file says: with its colors, letters, places, axes and labels.

use gridcraft_model::chart_look::{BoxLook, ChartLook, GroupKind, LineLook, Paint, Place, TextLook, TitleLook};

use super::frame::{Bx, chart_title};
use super::{ChartData, Ctx, HAlign, Measure, Prim, Rgba, VAlign, WHITE, finalize, sanitized};
use crate::{Chart, LookData};

mod axes;
mod bars;
mod cats;
mod labels;
mod legend;
mod pie;
mod plot;
mod points;
mod radar;
mod scale;

/// The grey Excel gives to lines without a color of their own.
const GREY: Rgba = [0x86, 0x86, 0x86, 0xFF];
/// Height of a line of text, in parts of its size.
const LINE: f32 = 1.2;
/// A line with more dashes than this is drawn with those of the painter.
const MOST_DASHES: f32 = 3000.0;

/// Lays out and draws a chart as `look`, read from its file, says.
pub fn render_look(chart: &Chart, data: &ChartData, look: &ChartLook, more: &LookData, size: (f32, f32), m: &dyn Measure) -> Vec<Prim> {
    let (w, h) = size;
    if !(w.is_finite() && h.is_finite()) || w < 1.0 || h < 1.0 || w > 1e7 || h > 1e7 {
        return vec![];
    }
    let data = &*sanitized(data);
    let mut ctx = Ctx { out: Vec::new(), m };
    let whole = Bx { x: 0.0, y: 0.0, w, h };
    draw_box(&mut ctx, whole, &look.area, Some(WHITE), Some(GREY));
    let pad = (w.min(h) * 0.03).clamp(1.0, 8.0);
    let mut area = Bx { x: pad, y: pad, w: w - 2.0 * pad, h: h - 2.0 * pad };
    let mut head = Vec::new();
    // A series that has no name gives none to the chart.
    let named = chart.title.is_some() || chart.series.first().is_some_and(|s| s.name.is_some());
    if let Some(t) = chart_title(chart, data).filter(|_| named) {
        let used = title(&mut ctx, &t, &look.title, whole, pad);
        if !look.title.overlay {
            area.y += used;
            area.h -= used;
        }
        head = std::mem::take(&mut ctx.out);
        // What was drawn before the title stays under the plot.
        ctx.out = head.drain(..head.len().min(under(&look.area))).collect();
    }
    if area.ok() {
        let mark = ctx.out.len();
        area = legend::draw(&mut ctx, chart, data, look, whole, area);
        // Over the plot too.
        let own = ctx.out.split_off(mark);
        head.extend(own);
    }
    if area.ok() && !data.series.is_empty() {
        let round = |k: GroupKind| matches!(k, GroupKind::Pie | GroupKind::Doughnut);
        if look.groups.iter().any(|g| round(g.kind)) {
            pie::draw(&mut ctx, chart, data, look, whole, area);
        } else if look.groups.iter().any(|g| matches!(g.kind, GroupKind::Radar | GroupKind::RadarFilled)) {
            radar::draw(&mut ctx, data, look, whole, area);
        } else {
            plot::draw(&mut ctx, chart, data, (look, more), whole, area);
        }
    }
    ctx.out.append(&mut head);
    finalize(ctx.out, w, h)
}

/// How many marks [`draw_box`] makes for the chart's own box.
fn under(area: &BoxLook) -> usize {
    usize::from(area.fill.or(WHITE).is_some() || area.line.paint.or(GREY).is_some())
}

fn colored(p: Paint, auto: Option<Rgba>) -> Option<Rgba> {
    match p {
        Paint::Auto => auto,
        Paint::None => None,
        Paint::Color(c) => Some(c),
    }
}

/// The color and width of a line.
fn stroke(l: &LineLook, auto: Option<Rgba>, width: f32) -> Option<(Rgba, f32)> {
    colored(l.paint, auto).map(|c| (c, l.width.unwrap_or(width).max(0.33)))
}

fn draw_box(ctx: &mut Ctx, b: Bx, look: &BoxLook, fill: Option<Rgba>, line: Option<Rgba>) {
    let (fill, stroke) = (colored(look.fill, fill), stroke(&look.line, line, 1.0));
    if fill.is_none() && stroke.is_none() {
        return;
    }
    let half = stroke.map_or(0.0, |s| s.1 / 2.0);
    ctx.out.push(Prim::Rect { x: b.x + half, y: b.y + half, w: b.w - 2.0 * half, h: b.h - 2.0 * half, fill, stroke, radius: 0.0 });
}

fn segment(ctx: &mut Ctx, pts: Vec<[f32; 2]>, (color, width): (Rgba, f32), dash: &[f32]) {
    if pts.len() < 2 {
        return;
    }
    // A thin line has dashes that can be seen.
    let unit = width.max(1.0);
    let far = |a: [f32; 2], b: [f32; 2]| (b[0] - a[0]).hypot(b[1] - a[1]);
    let long: f32 = pts.windows(2).map(|w| if let [a, b] = w { far(*a, *b) } else { 0.0 }).sum();
    let period = dash.iter().sum::<f32>() * unit;
    let dashes = if period > 0.0 { long / period * dash.len() as f32 } else { 0.0 };
    if dash.is_empty() || !dashes.is_finite() || dashes > MOST_DASHES {
        ctx.out.push(Prim::Line { pts, color, width, dash: !dash.is_empty() });
        return;
    }
    let mut lengths = dash.iter().map(|d| (d * unit).max(0.05)).cycle();
    let mut left = lengths.next().unwrap_or(f32::INFINITY);
    let mut on = true;
    let mut piece: Vec<[f32; 2]> = pts.first().copied().into_iter().collect();
    for w in pts.windows(2) {
        let &[mut a, b] = w else { continue };
        loop {
            let d = far(a, b);
            if d <= left {
                left -= d;
                piece.push(b);
                break;
            }
            let t = left / d;
            a = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
            piece.push(a);
            let done = std::mem::replace(&mut piece, vec![a]);
            if on {
                ctx.out.push(Prim::Line { pts: done, color, width, dash: false });
            }
            (on, left) = (!on, lengths.next().unwrap_or(f32::INFINITY));
        }
    }
    if on && piece.len() >= 2 {
        ctx.out.push(Prim::Line { pts: piece, color, width, dash: false });
    }
}

fn width(ctx: &Ctx, s: &str, t: &TextLook) -> f32 {
    let w = ctx.m.text_width(s, t.size, t.bold);
    if w.is_finite() { w.max(0.0) } else { 0.0 }
}

/// `s` in lines no wider than `room`, broken between words; no more than `most`.
fn wrap(ctx: &Ctx, s: &str, t: &TextLook, room: f32, most: usize) -> Vec<String> {
    let mut lines: Vec<String> = vec![];
    for paragraph in s.lines() {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            let longer = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if line.is_empty() || width(ctx, &longer, t) <= room {
                line = longer;
            } else {
                lines.push(std::mem::replace(&mut line, word.to_string()));
            }
        }
        lines.push(line);
        if lines.len() > most {
            break;
        }
    }
    if lines.len() > most {
        lines.truncate(most);
        if let Some(last) = lines.last_mut() {
            last.push('…');
        }
    }
    for l in &mut lines {
        *l = clip(ctx, l, t, room);
    }
    lines
}

/// `s` cut to `room`.
fn clip(ctx: &Ctx, s: &str, t: &TextLook, room: f32) -> String {
    let w = width(ctx, s, t);
    if w <= room + 0.5 {
        return s.to_string();
    }
    // `fit` measures the normal letter.
    let share = (ctx.tw(s, t.size) / w.max(0.01)).min(1.0);
    ctx.fit(s, t.size, room * share)
}

/// Writes `lines` at a point, turned `turn` degrees about it.
fn put(ctx: &mut Ctx, at: [f32; 2], lines: &[String], t: &TextLook, (align, valign): (HAlign, VAlign), turn: f32) {
    let step = t.size * LINE;
    let height = step * lines.len() as f32;
    let top = match valign {
        VAlign::Top => 0.0,
        VAlign::Middle => -height / 2.0,
        VAlign::Bottom => -height,
    };
    let (sin, cos) = turn.to_radians().sin_cos();
    for (i, l) in lines.iter().enumerate().filter(|(_, l)| !l.is_empty()) {
        let down = top + (i as f32 + 0.5) * step;
        ctx.out.push(Prim::Text {
            x: at[0] - sin * down,
            y: at[1] + cos * down,
            text: l.clone(),
            size: t.size,
            color: t.color,
            bold: t.bold,
            align,
            valign: VAlign::Middle,
            rotation: turn.to_radians(),
        });
    }
}

/// The box a manual place gives inside the chart.
fn placed(p: &Place, whole: Bx) -> Bx {
    Bx { x: whole.x + p.x * whole.w, y: whole.y + p.y * whole.h, w: p.w.unwrap_or(0.0) * whole.w, h: p.h.unwrap_or(0.0) * whole.h }
}

/// Draws the title and gives the height it takes.
fn title(ctx: &mut Ctx, text: &str, look: &TitleLook, whole: Bx, pad: f32) -> f32 {
    let t = &look.text;
    let lines = wrap(ctx, text, t, whole.w * 0.9, 8);
    let wide = lines.iter().map(|l| width(ctx, l, t)).fold(0.0, f32::max);
    let high = lines.len() as f32 * t.size * LINE;
    let inset = t.size * 0.2;
    let at = look.place.map_or(Bx { x: whole.cx() - wide / 2.0 - inset, y: pad, w: 0.0, h: 0.0 }, |p| placed(&p, whole));
    let b = Bx { w: wide + 2.0 * inset, h: high + 2.0 * inset, ..at };
    // A place of its own can leave it partly outside.
    let b = Bx { x: b.x.min(whole.w - b.w).max(0.0), y: b.y.min(whole.h - b.h).max(0.0), ..b };
    draw_box(ctx, b, &look.area, None, None);
    put(ctx, [b.cx(), b.y + inset], &lines, t, (HAlign::Center, VAlign::Top), 0.0);
    if look.place.is_some() { (b.bottom() + inset - pad).clamp(0.0, whole.h * 0.4) } else { (b.h + inset).min(whole.h * 0.5) }
}

#[cfg(test)]
mod tests;
